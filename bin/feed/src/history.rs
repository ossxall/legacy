use crate::{
    database::Database,
    model::{Candle, aggregate, bucket_end, bucket_start, shift_buckets, validate_timeframe},
};
use anyhow::Result;

pub const DEFAULT_HISTORY_LIMIT: usize = 500;
pub const MAX_HISTORY_LIMIT: usize = 1500;

pub fn validate_symbol(requested: &str, configured: &str) -> Result<(), String> {
    let requested = requested.trim().to_ascii_uppercase();
    if requested != configured {
        return Err(format!(
            "this feed serves {configured}; set FEED_SYMBOL to serve another symbol"
        ));
    }
    Ok(())
}

pub fn validate_source(requested: Option<&str>, configured: &str) -> Result<(), String> {
    let requested = requested.unwrap_or("binance").trim();
    let configured = configured.trim();
    let matches_configured = requested.eq_ignore_ascii_case(configured)
        || matches!(
            (
                requested.to_ascii_lowercase().as_str(),
                configured.to_ascii_lowercase().as_str()
            ),
            ("binance", "binance-futures") | ("binance-futures", "binance")
        );
    if matches_configured {
        Ok(())
    } else {
        Err(format!("this feed serves source={configured}"))
    }
}

pub fn validate_limit(value: Option<&str>) -> Result<usize, String> {
    let limit = match value {
        Some(value) => value
            .parse::<usize>()
            .map_err(|_| "limit must be an integer".to_string())?,
        None => DEFAULT_HISTORY_LIMIT,
    };
    if !(1..=MAX_HISTORY_LIMIT).contains(&limit) {
        return Err(format!("limit must be between 1 and {MAX_HISTORY_LIMIT}"));
    }
    Ok(limit)
}

pub fn load_history(
    database: &Database,
    timeframe: &str,
    limit: usize,
    now_ms: i64,
) -> Result<Vec<Candle>> {
    validate_timeframe(timeframe).map_err(anyhow::Error::msg)?;
    let latest_bucket = bucket_start(now_ms, timeframe).map_err(anyhow::Error::msg)?;
    let first_bucket =
        shift_buckets(latest_bucket, timeframe, limit as u64).map_err(anyhow::Error::msg)?;
    let end_ms = now_ms
        .checked_add(1)
        .ok_or_else(|| anyhow::anyhow!("current timestamp overflows"))?;
    let rows = database.source_candles(first_bucket, end_ms)?;

    let mut candles = Vec::new();
    let mut current = Vec::new();
    let mut current_start = None;
    for row in rows {
        let start = bucket_start(row.open_time, timeframe).map_err(anyhow::Error::msg)?;
        if current_start.is_some_and(|existing| existing != start) {
            candles.push(aggregate(&current, timeframe, now_ms).map_err(anyhow::Error::msg)?);
            current.clear();
        }
        current_start = Some(start);
        current.push(row);
    }
    if !current.is_empty() {
        candles.push(aggregate(&current, timeframe, now_ms).map_err(anyhow::Error::msg)?);
    }
    if candles.len() > limit {
        candles.drain(..candles.len() - limit);
    }
    Ok(candles)
}

pub fn load_bucket(
    database: &Database,
    timeframe: &str,
    source_open_time: i64,
    now_ms: i64,
) -> Result<Option<Candle>> {
    let start = bucket_start(source_open_time, timeframe).map_err(anyhow::Error::msg)?;
    let end = bucket_end(start, timeframe).map_err(anyhow::Error::msg)?;
    let rows = database.source_candles(start, end)?;
    if rows.is_empty() {
        Ok(None)
    } else {
        aggregate(&rows, timeframe, now_ms)
            .map(Some)
            .map_err(anyhow::Error::msg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{database::Database, model::SOURCE_INTERVAL_MS};
    use rust_decimal::dec;
    use std::path::Path;

    #[test]
    fn validates_process_symbol_and_limits() {
        assert!(validate_symbol("btcusdt", "BTCUSDT").is_ok());
        assert!(validate_symbol("ETHUSDT", "BTCUSDT").is_err());
        assert!(validate_source(None, "binance").is_ok());
        assert!(validate_source(Some("binance"), "binance").is_ok());
        assert!(validate_source(Some("binance-futures"), "binance").is_ok());
        assert!(validate_source(Some("binance"), "binance-futures").is_ok());
        assert!(validate_source(Some("binance-spot"), "binance-spot").is_ok());
        assert!(validate_source(Some("binance"), "binance-spot").is_err());
        assert!(validate_source(Some("TWELVEDATA"), "twelvedata").is_ok());
        assert!(validate_source(None, "twelvedata").is_err());
        assert!(validate_source(Some("other"), "binance").is_err());
        assert_eq!(validate_limit(None).unwrap(), DEFAULT_HISTORY_LIMIT);
        assert_eq!(validate_limit(Some("1500")).unwrap(), 1500);
        assert!(validate_limit(Some("0")).is_err());
        assert!(validate_limit(Some("1501")).is_err());
    }

    #[test]
    fn loads_only_resampled_history_from_stored_one_minute_bars() {
        let database = Database::open(Path::new(":memory:"), "BTCUSDT").unwrap();
        for minute in 0..10 {
            let open_time = minute * SOURCE_INTERVAL_MS;
            database
                .save_candle(&Candle {
                    open_time,
                    close_time: open_time + SOURCE_INTERVAL_MS - 1,
                    open: dec!(100.0),
                    high: dec!(103.0) + rust_decimal::Decimal::from(minute),
                    low: dec!(99.0),
                    close: dec!(101.0) + rust_decimal::Decimal::from(minute),
                    volume: dec!(1.0),
                    quote_volume: dec!(100.0),
                    trades: 2,
                    taker_buy_base: dec!(0.5),
                    taker_buy_quote: dec!(50.0),
                    source_candles: 1,
                    is_closed: true,
                    storage_source: "rest".to_string(),
                })
                .unwrap();
        }
        let candles = load_history(&database, "5m", 2, 10 * SOURCE_INTERVAL_MS).unwrap();
        assert_eq!(candles.len(), 2);
        assert_eq!(candles[0].source_candles, 5);
        assert_eq!(candles[0].open_time, 0);
        assert_eq!(candles[1].open_time, 5 * SOURCE_INTERVAL_MS);
        assert_eq!(candles[1].volume, dec!(5.0));
        assert!(candles[0].is_closed);
        assert!(candles[1].is_closed);
    }
}
