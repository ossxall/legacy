use crate::model::Candle;
use anyhow::{Result, ensure};
use rust_decimal::Decimal;

/// Source-neutral representation of an OHLCV bar before common validation
/// and normalization.
#[derive(Debug, Clone)]
pub struct RawCandle {
    pub open_time: i64,
    pub close_time: i64,
    pub open: Decimal,
    pub high: Decimal,
    pub low: Decimal,
    pub close: Decimal,
    pub volume: Decimal,
    pub quote_volume: Decimal,
    pub trades: u64,
    pub taker_buy_base: Decimal,
    pub taker_buy_quote: Decimal,
    pub is_closed: bool,
}

pub fn normalize_candle(raw: RawCandle, storage_source: &str) -> Result<Candle> {
    let candle = Candle {
        open_time: raw.open_time,
        close_time: raw.close_time,
        open: raw.open,
        high: raw.high,
        low: raw.low,
        close: raw.close,
        volume: raw.volume,
        quote_volume: raw.quote_volume,
        trades: raw.trades,
        taker_buy_base: raw.taker_buy_base,
        taker_buy_quote: raw.taker_buy_quote,
        source_candles: 1,
        is_closed: raw.is_closed,
        storage_source: storage_source.to_string(),
    };
    validate_normalized_candle(&candle)?;
    Ok(candle)
}

pub fn validate_normalized_candle(candle: &Candle) -> Result<()> {
    ensure!(candle.open_time >= 0, "open_time cannot be negative");
    ensure!(
        candle.close_time >= candle.open_time,
        "close_time precedes open_time"
    );
    ensure!(
        candle.high >= candle.open.max(candle.low).max(candle.close)
            && candle.low <= candle.open.min(candle.high).min(candle.close),
        "candle OHLC values are inconsistent"
    );
    ensure!(
        candle.volume >= Decimal::ZERO,
        "candle volume cannot be negative"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw() -> RawCandle {
        RawCandle {
            open_time: 60_000,
            close_time: 119_999,
            open: "100.0".parse().unwrap(),
            high: "105.0".parse().unwrap(),
            low: "98.0".parse().unwrap(),
            close: "103.0".parse().unwrap(),
            volume: "12.5".parse().unwrap(),
            quote_volume: "1250.0".parse().unwrap(),
            trades: 42,
            taker_buy_base: "6.0".parse().unwrap(),
            taker_buy_quote: "600.0".parse().unwrap(),
            is_closed: true,
        }
    }

    #[test]
    fn normalizes_source_bars_into_the_shared_candle_format() {
        let candle = normalize_candle(raw(), "rest").unwrap();
        assert_eq!(candle.open_time, 60_000);
        assert_eq!(candle.source_candles, 1);
        assert_eq!(candle.storage_source, "rest");
        assert!(candle.is_closed);
    }

    #[test]
    fn rejects_invalid_source_values_in_the_shared_normalizer() {
        let mut invalid = raw();
        invalid.low = "104.0".parse().unwrap();
        assert!(normalize_candle(invalid, "websocket").is_err());
    }
}
