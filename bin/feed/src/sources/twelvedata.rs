use crate::{
    config::Config,
    model::{Candle, SOURCE_INTERVAL_MS},
    normalization::{RawCandle, normalize_candle},
    sources::CandleSource,
};
use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, NaiveDateTime, Utc};
use futures_util::{
    future::BoxFuture,
    stream::{self, BoxStream},
};
use reqwest::{Client, StatusCode};
use serde_json::Value;
use std::{collections::VecDeque, time::Duration};
use tokio::time::sleep;
use tracing::warn;

const TWELVE_DATA_URL: &str = "https://api.twelvedata.com/time_series";
const TWELVE_DATA_INTERVAL: &str = "1min";
const REST_PAGE_SIZE: usize = 5_000;
const MAX_BACKOFF_SECS: u64 = 60;

pub struct TwelveDataSource {
    client: Client,
    api_key: String,
    poll_interval: Duration,
}

impl TwelveDataSource {
    pub fn new(config: &Config) -> Result<Self> {
        let api_key = config
            .twelve_data_api_key
            .as_deref()
            .context("FEED_TWELVEDATA_API_KEY is required when FEED_SOURCE=twelvedata")?
            .trim();
        if api_key.is_empty() {
            bail!("FEED_TWELVEDATA_API_KEY cannot be empty");
        }

        let client = Client::builder()
            .timeout(Duration::from_secs(config.rest_timeout_secs))
            .user_agent("microstructure-twelve-data/1.0")
            .build()
            .context("could not initialize Twelve Data REST client")?;
        Ok(Self {
            client,
            api_key: api_key.to_string(),
            poll_interval: Duration::from_secs(config.rest_repair_interval_secs),
        })
    }

    async fn fetch_page(
        &self,
        symbol: &str,
        start_ms: i64,
        end_ms: i64,
        storage_source: &str,
    ) -> Result<Vec<Candle>> {
        let start_date = format_datetime(start_ms)?;
        let end_date = format_datetime(end_ms)?;
        let output_size = REST_PAGE_SIZE.to_string();
        let mut backoff = 1_u64;
        loop {
            let response = self
                .client
                .get(TWELVE_DATA_URL)
                .query(&[
                    ("symbol", symbol),
                    ("interval", TWELVE_DATA_INTERVAL),
                    ("outputsize", output_size.as_str()),
                    ("start_date", start_date.as_str()),
                    ("end_date", end_date.as_str()),
                    ("timezone", "UTC"),
                    ("order", "ASC"),
                    ("apikey", self.api_key.as_str()),
                ])
                .send()
                .await
                .map_err(|error| anyhow!("Twelve Data request failed: {}", error.without_url()))?;

            if response.status() == StatusCode::TOO_MANY_REQUESTS
                || response.status().is_server_error()
            {
                let retry_after = response
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| value.parse::<u64>().ok());
                let delay = retry_after.unwrap_or(backoff).clamp(1, MAX_BACKOFF_SECS);
                warn!(
                    status = %response.status(),
                    delay_secs = delay,
                    "Twelve Data REST asked the feed to retry"
                );
                sleep(Duration::from_secs(delay)).await;
                backoff = (backoff * 2).min(MAX_BACKOFF_SECS);
                continue;
            }

            let status = response.status();
            if !status.is_success() {
                let message = response.text().await.unwrap_or_default();
                bail!(
                    "Twelve Data REST returned HTTP {status}: {}",
                    message.chars().take(256).collect::<String>()
                );
            }
            let payload = response
                .json::<Value>()
                .await
                .map_err(|_| anyhow!("Twelve Data returned invalid JSON"))?;
            return parse_response(payload, storage_source);
        }
    }

    async fn fetch_range(
        &self,
        symbol: &str,
        start_ms: i64,
        end_ms: i64,
        storage_source: &str,
    ) -> Result<Vec<Candle>> {
        if start_ms > end_ms {
            return Ok(Vec::new());
        }

        let mut cursor = start_ms.max(0);
        let mut candles = Vec::new();
        while cursor <= end_ms {
            let page = self
                .fetch_page(symbol, cursor, end_ms, storage_source)
                .await?;
            if page.is_empty() {
                break;
            }

            let last_open_time = page
                .iter()
                .map(|candle| candle.open_time)
                .max()
                .context("Twelve Data returned an empty candle page")?;
            candles.extend(
                page.into_iter()
                    .filter(|candle| candle.open_time >= start_ms && candle.open_time <= end_ms),
            );

            let next_cursor = last_open_time
                .checked_add(SOURCE_INTERVAL_MS)
                .context("Twelve Data REST cursor overflowed")?;
            if next_cursor <= cursor {
                bail!("Twelve Data REST cursor did not advance");
            }
            if last_open_time >= end_ms {
                break;
            }
            cursor = next_cursor;
        }
        Ok(candles)
    }
}

impl CandleSource for TwelveDataSource {
    fn name(&self) -> &'static str {
        "twelvedata"
    }

    fn fetch_candles<'a>(
        &'a self,
        symbol: &'a str,
        start_ms: i64,
        end_ms: i64,
    ) -> BoxFuture<'a, Result<Vec<Candle>>> {
        Box::pin(async move { self.fetch_range(symbol, start_ms, end_ms, "rest").await })
    }

    fn subscribe<'a>(
        &'a self,
        symbol: &'a str,
    ) -> BoxFuture<'a, Result<BoxStream<'a, Result<Candle>>>> {
        Box::pin(async move {
            let stream = stream::unfold(
                (
                    self,
                    symbol.to_string(),
                    false,
                    None::<(i64, bool)>,
                    VecDeque::<Candle>::new(),
                ),
                |(source, symbol, should_wait, last_emitted, mut pending)| async move {
                    let mut should_wait = should_wait;
                    loop {
                        if let Some(candle) = pending.pop_front() {
                            let last_emitted = Some((candle.open_time, candle.is_closed));
                            return Some((
                                Ok(candle),
                                (source, symbol, should_wait, last_emitted, pending),
                            ));
                        }

                        if should_wait {
                            sleep(source.poll_interval).await;
                        }
                        should_wait = true;

                        let end_ms = Utc::now().timestamp_millis();
                        let start_ms = end_ms.saturating_sub(5 * SOURCE_INTERVAL_MS);
                        match source
                            .fetch_range(&symbol, start_ms, end_ms, "polling")
                            .await
                        {
                            Ok(mut candles) => {
                                candles.sort_by_key(|candle| candle.open_time);
                                pending.extend(candles.into_iter().filter(|candle| {
                                    match last_emitted {
                                        None => true,
                                        Some((last_open_time, last_was_closed)) => {
                                            candle.open_time > last_open_time
                                                || (candle.open_time == last_open_time
                                                    && (!candle.is_closed || !last_was_closed))
                                        }
                                    }
                                }));
                            }
                            Err(error) => {
                                return Some((
                                    Err(error),
                                    (source, symbol, should_wait, last_emitted, pending),
                                ));
                            }
                        }
                    }
                },
            );
            Ok(Box::pin(stream) as BoxStream<'a, Result<Candle>>)
        })
    }
}

fn format_datetime(timestamp_ms: i64) -> Result<String> {
    let datetime = DateTime::<Utc>::from_timestamp_millis(timestamp_ms)
        .context("Twelve Data timestamp is outside the supported range")?;
    Ok(datetime.format("%Y-%m-%d %H:%M:%S").to_string())
}

fn parse_response(payload: Value, storage_source: &str) -> Result<Vec<Candle>> {
    if payload.get("status").and_then(Value::as_str) == Some("error") {
        let message = payload
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("unknown Twelve Data API error");
        bail!("Twelve Data API error: {message}");
    }

    let values = payload
        .get("values")
        .and_then(Value::as_array)
        .context("Twelve Data response does not contain a candle list")?;
    values
        .iter()
        .map(|value| parse_candle(value, storage_source))
        .collect()
}

fn parse_candle(value: &Value, storage_source: &str) -> Result<Candle> {
    let open_time = value
        .get("datetime")
        .and_then(Value::as_str)
        .context("Twelve Data candle is missing datetime")
        .and_then(parse_datetime)?;
    let close_time = open_time
        .checked_add(SOURCE_INTERVAL_MS - 1)
        .context("Twelve Data candle close time overflowed")?;
    let volume = match value.get("volume") {
        None | Some(Value::Null) => 0.0,
        Some(value) => decimal_value(value).context("invalid Twelve Data candle volume")?,
    };

    normalize_candle(
        RawCandle {
            open_time,
            close_time,
            open: decimal_field(value, "open")?,
            high: decimal_field(value, "high")?,
            low: decimal_field(value, "low")?,
            close: decimal_field(value, "close")?,
            volume,
            // Twelve Data's time_series endpoint does not expose these fields.
            quote_volume: 0.0,
            trades: 0,
            taker_buy_base: 0.0,
            taker_buy_quote: 0.0,
            is_closed: close_time < Utc::now().timestamp_millis(),
        },
        storage_source,
    )
}

fn decimal_field(value: &Value, key: &str) -> Result<f64> {
    decimal_value(
        value
            .get(key)
            .with_context(|| format!("Twelve Data candle is missing {key}"))?,
    )
}

fn decimal_value(value: &Value) -> Result<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str().and_then(|number| number.parse().ok()))
        .context("expected decimal value")
}

fn parse_datetime(value: &str) -> Result<i64> {
    if let Ok(datetime) = DateTime::parse_from_rfc3339(value) {
        return Ok(datetime.timestamp_millis());
    }
    NaiveDateTime::parse_from_str(value, "%Y-%m-%d %H:%M:%S%.f")
        .map(|datetime| datetime.and_utc().timestamp_millis())
        .with_context(|| format!("invalid Twelve Data datetime {value:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_twelve_data_ohlcv_into_the_normalized_candle() {
        let response: Value = serde_json::from_str(
            r#"{"meta":{"symbol":"AAPL","interval":"1min"},"values":[{"datetime":"2024-01-02 14:30:00","open":"100.1","high":"102.0","low":"99.5","close":"101.4","volume":"250"}]}"#,
        )
        .unwrap();
        let candle = parse_response(response, "rest").unwrap().remove(0);

        assert_eq!(candle.open_time, 1_704_205_800_000);
        assert_eq!(candle.close_time, candle.open_time + SOURCE_INTERVAL_MS - 1);
        assert_eq!(candle.open, 100.1);
        assert_eq!(candle.high, 102.0);
        assert_eq!(candle.low, 99.5);
        assert_eq!(candle.close, 101.4);
        assert_eq!(candle.volume, 250.0);
        assert_eq!(candle.quote_volume, 0.0);
        assert_eq!(candle.trades, 0);
        assert_eq!(candle.storage_source, "rest");
        assert!(candle.is_closed);
    }

    #[test]
    fn accepts_missing_volume_and_rfc3339_datetimes() {
        let candle: Value = serde_json::from_str(
            r#"{"datetime":"2024-01-02T14:30:00Z","open":"1","high":"2","low":"1","close":"2"}"#,
        )
        .unwrap();
        let candle = parse_candle(&candle, "polling").unwrap();
        assert_eq!(candle.volume, 0.0);
        assert_eq!(candle.storage_source, "polling");
        assert_eq!(
            candle.open_time,
            parse_datetime("2024-01-02 14:30:00").unwrap()
        );
    }

    #[test]
    fn reports_provider_errors_and_invalid_candle_values() {
        let error: Value =
            serde_json::from_str(r#"{"status":"error","message":"invalid API key"}"#).unwrap();
        assert!(
            parse_response(error, "rest")
                .unwrap_err()
                .to_string()
                .contains("invalid API key")
        );

        let invalid: Value = serde_json::from_str(
            r#"{"datetime":"2024-01-02 14:30:00","open":"1","high":"1","low":"2","close":"1","volume":"1"}"#,
        )
        .unwrap();
        assert!(parse_candle(&invalid, "rest").is_err());
    }
}
