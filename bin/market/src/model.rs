use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

pub const SOURCE_INTERVAL: &str = "1m";
pub const SOURCE_INTERVAL_MS: i64 = 60_000;
pub const SUPPORTED_TIMEFRAMES: [&str; 15] = [
    "1m", "3m", "5m", "15m", "30m", "1h", "2h", "4h", "6h", "8h", "12h", "1d", "3d", "1w", "1M",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Candle {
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
    #[serde(default = "one")]
    pub source_candles: u64,
    pub is_closed: bool,
    #[allow(dead_code)]
    #[serde(skip)]
    pub storage_source: String,
}

fn one() -> u64 {
    1
}

pub fn validate_timeframe(value: &str) -> Result<&'static str, String> {
    SUPPORTED_TIMEFRAMES
        .iter()
        .copied()
        .find(|timeframe| *timeframe == value)
        .ok_or_else(|| {
            format!(
                "unsupported timeframe; use one of: {}",
                SUPPORTED_TIMEFRAMES.join(", ")
            )
        })
}

pub fn bucket_start(open_time_ms: i64, timeframe: &str) -> Result<i64, String> {
    validate_timeframe(timeframe)?;
    if timeframe == "1M" {
        let current = chrono::DateTime::from_timestamp_millis(open_time_ms)
            .ok_or_else(|| "timestamp is outside the supported range".to_string())?;
        let month_start = current
            .date_naive()
            .with_day(1)
            .and_then(|date| date.and_hms_opt(0, 0, 0))
            .ok_or_else(|| "invalid calendar month".to_string())?;
        return Ok(month_start.and_utc().timestamp_millis());
    }

    let duration = timeframe_millis(timeframe)?;
    let anchor = match timeframe {
        "1w" => 4 * 86_400_000_i64,
        "3d" => 1_483_228_800_000_i64,
        _ => 0,
    };
    Ok((open_time_ms - anchor).div_euclid(duration) * duration + anchor)
}

pub fn bucket_end(start_time_ms: i64, timeframe: &str) -> Result<i64, String> {
    validate_timeframe(timeframe)?;
    if timeframe != "1M" {
        return start_time_ms
            .checked_add(timeframe_millis(timeframe)?)
            .ok_or_else(|| "timeframe end timestamp overflows".to_string());
    }

    let current = chrono::DateTime::from_timestamp_millis(start_time_ms)
        .ok_or_else(|| "timestamp is outside the supported range".to_string())?;
    let year = current.year() + i32::from(current.month() == 12);
    let month = if current.month() == 12 {
        1
    } else {
        current.month() + 1
    };
    chrono::NaiveDate::from_ymd_opt(year, month, 1)
        .and_then(|date| date.and_hms_opt(0, 0, 0))
        .map(|date| date.and_utc().timestamp_millis())
        .ok_or_else(|| "calendar month end is outside the supported range".to_string())
}

pub fn timeframe_millis(timeframe: &str) -> Result<i64, String> {
    validate_timeframe(timeframe)?;
    let amount = timeframe[..timeframe.len() - 1]
        .parse::<i64>()
        .map_err(|_| "invalid timeframe".to_string())?;
    let unit_ms = match timeframe.as_bytes()[timeframe.len() - 1] {
        b'm' => 60_000,
        b'h' => 3_600_000,
        b'd' => 86_400_000,
        b'w' => 604_800_000,
        _ => return Err("calendar timeframe has no fixed duration".to_string()),
    };
    amount
        .checked_mul(unit_ms)
        .ok_or_else(|| "timeframe duration overflows".to_string())
}

pub fn shift_buckets(start_ms: i64, timeframe: &str, count: u64) -> Result<i64, String> {
    if timeframe != "1M" {
        let shift = timeframe_millis(timeframe)?
            .checked_mul(i64::try_from(count).map_err(|_| "bucket count overflows")?)
            .ok_or_else(|| "timeframe shift overflows".to_string())?;
        return start_ms
            .checked_sub(shift)
            .ok_or_else(|| "timeframe shift overflows".to_string());
    }

    let current = chrono::DateTime::from_timestamp_millis(start_ms)
        .ok_or_else(|| "timestamp is outside the supported range".to_string())?;
    let current_index = i64::from(current.year()) * 12 + i64::from(current.month()) - 1;
    let index = current_index
        .checked_sub(i64::try_from(count).map_err(|_| "bucket count overflows")?)
        .ok_or_else(|| "calendar shift overflows".to_string())?;
    let year = i32::try_from(index.div_euclid(12)).map_err(|_| "calendar shift overflows")?;
    let month = u32::try_from(index.rem_euclid(12) + 1).map_err(|_| "calendar shift overflows")?;
    chrono::NaiveDate::from_ymd_opt(year, month, 1)
        .and_then(|date| date.and_hms_opt(0, 0, 0))
        .map(|date| date.and_utc().timestamp_millis())
        .ok_or_else(|| "calendar shift is outside the supported range".to_string())
}

pub fn aggregate(
    candles: &[Candle],
    timeframe: &str,
    now_ms: i64,
) -> std::result::Result<Candle, String> {
    let first = candles
        .first()
        .ok_or_else(|| "cannot aggregate an empty set of source candles".to_string())?;
    let start = bucket_start(first.open_time, timeframe)?;
    let end = bucket_end(start, timeframe)?;
    let mut result = Candle {
        open_time: start,
        close_time: end - 1,
        open: first.open,
        high: first.high,
        low: first.low,
        close: first.close,
        volume: Decimal::ZERO,
        quote_volume: Decimal::ZERO,
        trades: 0,
        taker_buy_base: Decimal::ZERO,
        taker_buy_quote: Decimal::ZERO,
        source_candles: 0,
        is_closed: false,
        storage_source: "resampled".to_string(),
    };
    let mut all_closed = true;
    for candle in candles {
        if bucket_start(candle.open_time, timeframe)? != start {
            return Err("source candle crosses an aggregation bucket".to_string());
        }
        if result.source_candles == 0 {
            result.open = candle.open;
        }
        result.high = result.high.max(candle.high);
        result.low = result.low.min(candle.low);
        result.close = candle.close;
        result.volume = result
            .volume
            .checked_add(candle.volume)
            .ok_or_else(|| "aggregated volume exceeds decimal precision".to_string())?;
        result.quote_volume = result
            .quote_volume
            .checked_add(candle.quote_volume)
            .ok_or_else(|| "aggregated quote volume exceeds decimal precision".to_string())?;
        result.trades = result
            .trades
            .checked_add(candle.trades)
            .ok_or_else(|| "aggregated trade count overflows".to_string())?;
        result.taker_buy_base = result
            .taker_buy_base
            .checked_add(candle.taker_buy_base)
            .ok_or_else(|| {
                "aggregated taker-buy base volume exceeds decimal precision".to_string()
            })?;
        result.taker_buy_quote = result
            .taker_buy_quote
            .checked_add(candle.taker_buy_quote)
            .ok_or_else(|| {
                "aggregated taker-buy quote volume exceeds decimal precision".to_string()
            })?;
        result.source_candles = result
            .source_candles
            .checked_add(candle.source_candles)
            .ok_or_else(|| "aggregated source candle count overflows".to_string())?;
        all_closed &= candle.is_closed;
    }
    let expected = u64::try_from((end - start) / SOURCE_INTERVAL_MS)
        .map_err(|_| "invalid timeframe source count".to_string())?;
    result.is_closed = end <= now_ms && result.source_candles == expected && all_closed;
    Ok(result)
}

use chrono::Datelike;

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::dec;

    fn candle(open_time: i64, close: i64) -> Candle {
        Candle {
            open_time,
            close_time: open_time + SOURCE_INTERVAL_MS - 1,
            open: Decimal::from(close - 1),
            high: Decimal::from(close + 1),
            low: Decimal::from(close - 2),
            close: Decimal::from(close),
            volume: dec!(2.0),
            quote_volume: dec!(10.0),
            trades: 3,
            taker_buy_base: dec!(1.0),
            taker_buy_quote: dec!(5.0),
            source_candles: 1,
            is_closed: true,
            storage_source: "rest".to_string(),
        }
    }

    #[test]
    fn aggregates_ohlcv_and_requires_complete_closed_source_bars() {
        let candles = (0..5)
            .map(|minute| candle(minute * SOURCE_INTERVAL_MS, minute + 10))
            .collect::<Vec<_>>();
        let resampled = aggregate(&candles, "5m", 5 * SOURCE_INTERVAL_MS).unwrap();
        assert_eq!(resampled.open_time, 0);
        assert_eq!(resampled.close_time, 5 * SOURCE_INTERVAL_MS - 1);
        assert_eq!(resampled.open, dec!(9.0));
        assert_eq!(resampled.close, dec!(14.0));
        assert_eq!(resampled.high, dec!(15.0));
        assert_eq!(resampled.low, dec!(8.0));
        assert_eq!(resampled.volume, dec!(10.0));
        assert_eq!(resampled.trades, 15);
        assert_eq!(resampled.source_candles, 5);
        assert!(resampled.is_closed);

        let partial = aggregate(&candles[..4], "5m", 5 * SOURCE_INTERVAL_MS).unwrap();
        assert!(!partial.is_closed);
    }

    #[test]
    fn sums_decimal_volumes_without_binary_float_rounding() {
        let candles = (0..5)
            .map(|minute| {
                let mut candle = candle(minute * SOURCE_INTERVAL_MS, 10 + minute);
                candle.open = "0.0000026200".parse().unwrap();
                candle.high = "0.0000026400".parse().unwrap();
                candle.low = "0.0000026100".parse().unwrap();
                candle.close = "0.0000026300".parse().unwrap();
                candle.volume = "0.1".parse().unwrap();
                candle.quote_volume = "0.01".parse().unwrap();
                candle.taker_buy_base = "0.02".parse().unwrap();
                candle.taker_buy_quote = "0.003".parse().unwrap();
                candle
            })
            .collect::<Vec<_>>();

        let aggregate = aggregate(&candles, "5m", 5 * SOURCE_INTERVAL_MS).unwrap();

        assert_eq!(aggregate.close.to_string(), "0.0000026300");
        assert_eq!(aggregate.volume.to_string(), "0.5");
        assert_eq!(aggregate.quote_volume.to_string(), "0.05");
        assert_eq!(aggregate.taker_buy_base.to_string(), "0.10");
        assert_eq!(aggregate.taker_buy_quote.to_string(), "0.015");
    }

    #[test]
    fn aggregates_provider_candles_using_their_source_minute_counts() {
        let half_hour_ms = 30 * 60 * 1_000;
        let candles = (0..8)
            .map(|index| {
                let open_time = index * half_hour_ms;
                Candle {
                    open_time,
                    close_time: open_time + half_hour_ms - 1,
                    open: dec!(100.0),
                    high: dec!(110.0),
                    low: dec!(90.0),
                    close: dec!(105.0),
                    volume: Decimal::ZERO,
                    quote_volume: Decimal::ZERO,
                    trades: 0,
                    taker_buy_base: Decimal::ZERO,
                    taker_buy_quote: Decimal::ZERO,
                    source_candles: 30,
                    is_closed: true,
                    storage_source: "rest".to_string(),
                }
            })
            .collect::<Vec<_>>();

        let four_hour = aggregate(&candles, "4h", 4 * 60 * 60 * 1_000).unwrap();

        assert_eq!(four_hour.source_candles, 240);
        assert!(four_hour.is_closed);
    }

    #[test]
    fn calendar_buckets_follow_utc_months_and_mondays() {
        let february = chrono::NaiveDate::from_ymd_opt(2024, 2, 15)
            .unwrap()
            .and_hms_opt(12, 0, 0)
            .unwrap()
            .and_utc()
            .timestamp_millis();
        let month_start = chrono::NaiveDate::from_ymd_opt(2024, 2, 1)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap()
            .and_utc()
            .timestamp_millis();
        assert_eq!(bucket_start(february, "1M").unwrap(), month_start);
        assert_eq!(
            bucket_end(month_start, "1M").unwrap(),
            chrono::NaiveDate::from_ymd_opt(2024, 3, 1)
                .unwrap()
                .and_hms_opt(0, 0, 0)
                .unwrap()
                .and_utc()
                .timestamp_millis()
        );
        assert_eq!(bucket_start(0, "1w").unwrap(), -3 * 86_400_000);
    }
}
