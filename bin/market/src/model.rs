use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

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

use chrono::Datelike;

#[cfg(test)]
mod tests {
    use super::*;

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
