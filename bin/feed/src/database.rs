use crate::{
    model::{Candle, SOURCE_INTERVAL},
    normalization::validate_normalized_candle,
};
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use rust_decimal::{Decimal, prelude::ToPrimitive};
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};

pub struct Database {
    connection: Mutex<Connection>,
    symbol: String,
    path: PathBuf,
}

impl Database {
    pub fn open(path: &Path, symbol: &str) -> Result<Self> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).with_context(|| {
                format!("could not create database directory {}", parent.display())
            })?;
        }

        let connection = Connection::open(path)
            .with_context(|| format!("could not open SQLite database {}", path.display()))?;
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.pragma_update(None, "journal_mode", "WAL")?;
        connection.pragma_update(None, "synchronous", "NORMAL")?;
        connection.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS candles (
                symbol TEXT NOT NULL,
                interval TEXT NOT NULL,
                open_time INTEGER NOT NULL,
                close_time INTEGER NOT NULL,
                open REAL NOT NULL,
                high REAL NOT NULL,
                low REAL NOT NULL,
                close REAL NOT NULL,
                volume REAL NOT NULL,
                quote_volume REAL NOT NULL DEFAULT 0,
                trades INTEGER NOT NULL DEFAULT 0,
                taker_buy_base REAL NOT NULL DEFAULT 0,
                taker_buy_quote REAL NOT NULL DEFAULT 0,
                is_closed INTEGER NOT NULL DEFAULT 0,
                source TEXT NOT NULL DEFAULT 'rest',
                updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
                open_exact TEXT,
                high_exact TEXT,
                low_exact TEXT,
                close_exact TEXT,
                volume_exact TEXT,
                quote_volume_exact TEXT,
                taker_buy_base_exact TEXT,
                taker_buy_quote_exact TEXT,
                PRIMARY KEY (symbol, interval, open_time)
            );
            CREATE INDEX IF NOT EXISTS idx_candles_time
                ON candles(symbol, interval, open_time);
            ",
        )?;
        ensure_exact_decimal_columns(&connection)?;

        Ok(Self {
            connection: Mutex::new(connection),
            symbol: symbol.to_string(),
            path: path.to_path_buf(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn save_candle(&self, candle: &Candle) -> Result<bool> {
        validate_normalized_candle(candle)?;
        let connection = self
            .connection
            .lock()
            .map_err(|_| anyhow::anyhow!("SQLite connection mutex was poisoned"))?;
        let changed = connection.execute(
            "
            INSERT INTO candles (
                symbol, interval, open_time, close_time, open, high, low, close,
                volume, quote_volume, trades, taker_buy_base, taker_buy_quote,
                is_closed, source, updated_at, open_exact, high_exact, low_exact,
                close_exact, volume_exact, quote_volume_exact, taker_buy_base_exact,
                taker_buy_quote_exact
            )
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, CURRENT_TIMESTAMP, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23)
            ON CONFLICT(symbol, interval, open_time) DO UPDATE SET
                close_time=excluded.close_time,
                open=excluded.open,
                high=excluded.high,
                low=excluded.low,
                close=excluded.close,
                volume=excluded.volume,
                quote_volume=excluded.quote_volume,
                trades=excluded.trades,
                taker_buy_base=excluded.taker_buy_base,
                taker_buy_quote=excluded.taker_buy_quote,
                is_closed=MAX(candles.is_closed, excluded.is_closed),
                source=excluded.source,
                open_exact=excluded.open_exact,
                high_exact=excluded.high_exact,
                low_exact=excluded.low_exact,
                close_exact=excluded.close_exact,
                volume_exact=excluded.volume_exact,
                quote_volume_exact=excluded.quote_volume_exact,
                taker_buy_base_exact=excluded.taker_buy_base_exact,
                taker_buy_quote_exact=excluded.taker_buy_quote_exact,
                updated_at=CURRENT_TIMESTAMP
            WHERE candles.is_closed=0 OR excluded.is_closed=1
            ",
            params![
                self.symbol,
                SOURCE_INTERVAL,
                candle.open_time,
                candle.close_time,
                legacy_float(candle.open, "open")?,
                legacy_float(candle.high, "high")?,
                legacy_float(candle.low, "low")?,
                legacy_float(candle.close, "close")?,
                legacy_float(candle.volume, "volume")?,
                legacy_float(candle.quote_volume, "quote_volume")?,
                i64::try_from(candle.trades).context("trade count exceeds SQLite integer range")?,
                legacy_float(candle.taker_buy_base, "taker_buy_base")?,
                legacy_float(candle.taker_buy_quote, "taker_buy_quote")?,
                i64::from(candle.is_closed),
                candle.storage_source,
                candle.open.to_string(),
                candle.high.to_string(),
                candle.low.to_string(),
                candle.close.to_string(),
                candle.volume.to_string(),
                candle.quote_volume.to_string(),
                candle.taker_buy_base.to_string(),
                candle.taker_buy_quote.to_string(),
            ],
        )?;
        Ok(changed != 0)
    }

    pub fn source_candles(&self, start_ms: i64, end_ms: i64) -> Result<Vec<Candle>> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| anyhow::anyhow!("SQLite connection mutex was poisoned"))?;
        let mut statement = connection.prepare(
            "
            SELECT open_time, close_time, open_exact, high_exact, low_exact, close_exact,
                   volume_exact, quote_volume_exact, trades, taker_buy_base_exact,
                   taker_buy_quote_exact, is_closed, source
            FROM candles
            WHERE symbol=?1 AND interval=?2 AND open_time>=?3 AND open_time<?4
            ORDER BY open_time
            ",
        )?;
        let rows = statement.query_map(
            params![self.symbol, SOURCE_INTERVAL, start_ms, end_ms],
            |row| {
                Ok(Candle {
                    open_time: row.get(0)?,
                    close_time: row.get(1)?,
                    open: decimal_from_row(row, 2)?,
                    high: decimal_from_row(row, 3)?,
                    low: decimal_from_row(row, 4)?,
                    close: decimal_from_row(row, 5)?,
                    volume: decimal_from_row(row, 6)?,
                    quote_volume: decimal_from_row(row, 7)?,
                    trades: u64::try_from(row.get::<_, i64>(8)?).map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            8,
                            rusqlite::types::Type::Integer,
                            Box::new(error),
                        )
                    })?,
                    taker_buy_base: decimal_from_row(row, 9)?,
                    taker_buy_quote: decimal_from_row(row, 10)?,
                    source_candles: 1,
                    is_closed: row.get::<_, i64>(11)? != 0,
                    storage_source: row.get(12)?,
                })
            },
        )?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("could not read source candles from SQLite")
    }

    pub fn latest_candle(&self) -> Result<Option<Candle>> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| anyhow::anyhow!("SQLite connection mutex was poisoned"))?;
        connection
            .query_row(
                "
                SELECT open_time, close_time, open_exact, high_exact, low_exact, close_exact,
                       volume_exact, quote_volume_exact, trades, taker_buy_base_exact,
                       taker_buy_quote_exact, is_closed, source
                FROM candles
                WHERE symbol=?1 AND interval=?2
                ORDER BY open_time DESC LIMIT 1
                ",
                params![self.symbol, SOURCE_INTERVAL],
                |row| {
                    Ok(Candle {
                        open_time: row.get(0)?,
                        close_time: row.get(1)?,
                        open: decimal_from_row(row, 2)?,
                        high: decimal_from_row(row, 3)?,
                        low: decimal_from_row(row, 4)?,
                        close: decimal_from_row(row, 5)?,
                        volume: decimal_from_row(row, 6)?,
                        quote_volume: decimal_from_row(row, 7)?,
                        trades: u64::try_from(row.get::<_, i64>(8)?).map_err(|error| {
                            rusqlite::Error::FromSqlConversionFailure(
                                8,
                                rusqlite::types::Type::Integer,
                                Box::new(error),
                            )
                        })?,
                        taker_buy_base: decimal_from_row(row, 9)?,
                        taker_buy_quote: decimal_from_row(row, 10)?,
                        source_candles: 1,
                        is_closed: row.get::<_, i64>(11)? != 0,
                        storage_source: row.get(12)?,
                    })
                },
            )
            .optional()
            .context("could not read latest source candle from SQLite")
    }

    pub fn candle_count(&self) -> Result<u64> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| anyhow::anyhow!("SQLite connection mutex was poisoned"))?;
        let count = connection.query_row(
            "SELECT COUNT(*) FROM candles WHERE symbol=?1 AND interval=?2",
            params![self.symbol, SOURCE_INTERVAL],
            |row| row.get::<_, i64>(0),
        )?;
        u64::try_from(count).context("negative candle count in SQLite")
    }
}

fn legacy_float(value: Decimal, field: &str) -> Result<f64> {
    value
        .to_f64()
        .with_context(|| format!("{field} cannot be represented in the legacy SQLite REAL column"))
}

fn decimal_from_row(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<Decimal> {
    let value = row.get::<_, String>(index)?;
    Decimal::from_str_exact(&value)
        .or_else(|_| Decimal::from_scientific(&value))
        .map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                index,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })
}

fn ensure_exact_decimal_columns(connection: &Connection) -> Result<()> {
    let existing = {
        let mut statement = connection.prepare("PRAGMA table_info(candles)")?;
        let rows = statement.query_map([], |row| row.get::<_, String>(1))?;
        rows.collect::<rusqlite::Result<std::collections::HashSet<_>>>()?
    };
    for (exact, legacy) in [
        ("open_exact", "open"),
        ("high_exact", "high"),
        ("low_exact", "low"),
        ("close_exact", "close"),
        ("volume_exact", "volume"),
        ("quote_volume_exact", "quote_volume"),
        ("taker_buy_base_exact", "taker_buy_base"),
        ("taker_buy_quote_exact", "taker_buy_quote"),
    ] {
        if !existing.contains(exact) {
            connection.execute_batch(&format!("ALTER TABLE candles ADD COLUMN {exact} TEXT"))?;
        }
        connection.execute_batch(&format!(
            "UPDATE candles SET {exact}=CAST({legacy} AS TEXT) WHERE {exact} IS NULL"
        ))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::SOURCE_INTERVAL_MS;
    use rust_decimal::dec;

    #[test]
    fn persists_source_candles_and_does_not_replace_closed_with_live() {
        let database = Database::open(Path::new(":memory:"), "BTCUSDT").unwrap();
        let mut candle = Candle {
            open_time: 0,
            close_time: SOURCE_INTERVAL_MS - 1,
            open: dec!(100.0),
            high: dec!(102.0),
            low: dec!(99.0),
            close: dec!(101.0),
            volume: dec!(5.0),
            quote_volume: dec!(500.0),
            trades: 10,
            taker_buy_base: dec!(2.0),
            taker_buy_quote: dec!(200.0),
            source_candles: 1,
            is_closed: true,
            storage_source: "rest".to_string(),
        };
        assert!(database.save_candle(&candle).unwrap());

        candle.close = dec!(99.0);
        candle.is_closed = false;
        candle.storage_source = "websocket".to_string();
        assert!(!database.save_candle(&candle).unwrap());

        let latest = database.latest_candle().unwrap().unwrap();
        assert_eq!(latest.close, dec!(101.0));
        assert!(latest.is_closed);
        assert_eq!(database.candle_count().unwrap(), 1);
        assert_eq!(
            database
                .source_candles(0, SOURCE_INTERVAL_MS)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn persists_exact_decimal_values_without_float_rounding() {
        let database = Database::open(Path::new(":memory:"), "ADABTC").unwrap();
        let candle = Candle {
            open_time: 0,
            close_time: SOURCE_INTERVAL_MS - 1,
            open: "0.0000026200".parse().unwrap(),
            high: "0.0000026400".parse().unwrap(),
            low: "0.0000026100".parse().unwrap(),
            close: "0.0000026300".parse().unwrap(),
            volume: "12.3400".parse().unwrap(),
            quote_volume: "0.0000324".parse().unwrap(),
            trades: 10,
            taker_buy_base: "2.0000".parse().unwrap(),
            taker_buy_quote: "0.0000052".parse().unwrap(),
            source_candles: 1,
            is_closed: true,
            storage_source: "rest".to_string(),
        };
        database.save_candle(&candle).unwrap();

        let loaded = database.latest_candle().unwrap().unwrap();
        assert_eq!(loaded.close.to_string(), "0.0000026300");
        assert_eq!(loaded.volume.to_string(), "12.3400");
    }
}
