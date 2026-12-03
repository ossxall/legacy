use crate::{
    config::{CoinGeckoApiPlan, Config},
    model::{Candle, SOURCE_INTERVAL_MS},
    normalization::{RawCandle, normalize_candle},
    sources::CandleSource,
};
use anyhow::{Context, Result, anyhow, bail};
use chrono::Utc;
use futures_util::{
    future::BoxFuture,
    stream::{self, BoxStream},
};
use reqwest::{Client, StatusCode};
use rust_decimal::Decimal;
use serde_json::Value;
use std::time::Duration;
use tokio::{
    sync::Mutex,
    time::{Instant, sleep, sleep_until},
};
use tracing::warn;

const DEMO_API_ROOT: &str = "https://api.coingecko.com/api/v3/onchain";
const PRO_API_ROOT: &str = "https://pro-api.coingecko.com/api/v3/onchain";
const REST_PAGE_LIMIT: usize = 1_000;
const LIVE_POLL_PAGE_LIMIT: usize = 100;
const MIN_REQUEST_INTERVAL: Duration = Duration::from_secs(1);
const MAX_BACKOFF_SECS: u64 = 60;
const LIVE_POLL_LOOKBACK_MS: i64 = 30 * 60 * 1_000;

pub struct CoinGeckoSource {
    client: Client,
    api_plan: CoinGeckoApiPlan,
    api_key: String,
    endpoint: String,
    poll_interval: Duration,
    last_request_at: Mutex<Option<Instant>>,
}

impl CoinGeckoSource {
    pub fn new(config: &Config) -> Result<Self> {
        let source_config = config
            .coingecko
            .as_ref()
            .context("CoinGecko configuration is missing")?;
        let api_root = match source_config.api_plan {
            CoinGeckoApiPlan::Demo => DEMO_API_ROOT,
            CoinGeckoApiPlan::Pro => PRO_API_ROOT,
        };
        let endpoint = format!(
            "{api_root}/networks/{}/pools/{}/ohlcv/minute",
            source_config.network, source_config.pool_address
        );
        let client = Client::builder()
            .timeout(Duration::from_secs(config.rest_timeout_secs))
            .user_agent("microstructure-coingecko-feed/1.0")
            .build()
            .context("could not initialize CoinGecko REST client")?;

        Ok(Self {
            client,
            api_plan: source_config.api_plan,
            api_key: source_config.api_key.clone(),
            endpoint,
            poll_interval: Duration::from_secs(source_config.poll_interval_secs),
            last_request_at: Mutex::new(None),
        })
    }

    async fn fetch_page(
        &self,
        before_timestamp: i64,
        limit: usize,
        storage_source: &str,
    ) -> Result<Vec<Candle>> {
        let before_timestamp = before_timestamp.to_string();
        let limit = limit.to_string();
        let mut backoff = 1_u64;

        loop {
            let response = {
                let mut last_request_at = self.last_request_at.lock().await;
                if let Some(last_request) = *last_request_at {
                    let next_request = last_request + MIN_REQUEST_INTERVAL;
                    if next_request > Instant::now() {
                        sleep_until(next_request).await;
                    }
                }

                let request = self.client.get(&self.endpoint).query(&[
                    ("aggregate", "1"),
                    ("before_timestamp", before_timestamp.as_str()),
                    ("limit", limit.as_str()),
                    ("currency", "usd"),
                    ("token", "base"),
                    ("include_empty_intervals", "true"),
                ]);
                let request = match self.api_plan {
                    CoinGeckoApiPlan::Demo => {
                        request.header("x-cg-demo-api-key", self.api_key.as_str())
                    }
                    CoinGeckoApiPlan::Pro => {
                        request.header("x-cg-pro-api-key", self.api_key.as_str())
                    }
                };
                let response = request.send().await;
                *last_request_at = Some(Instant::now());
                response
            }
            .map_err(|error| anyhow!("CoinGecko REST request failed: {}", error.without_url()))?;

            let status = response.status();
            if status == StatusCode::TOO_MANY_REQUESTS
                || status == StatusCode::REQUEST_TIMEOUT
                || status.is_server_error()
            {
                let retry_after = response
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| value.parse::<u64>().ok());
                let delay = retry_after.unwrap_or(backoff).clamp(1, MAX_BACKOFF_SECS);
                warn!(
                    status = %status,
                    delay_secs = delay,
                    "CoinGecko REST asked the feed to retry"
                );
                sleep(Duration::from_secs(delay)).await;
                backoff = (backoff * 2).min(MAX_BACKOFF_SECS);
                continue;
            }

            if !status.is_success() {
                let body = response.text().await.unwrap_or_default();
                bail!(
                    "CoinGecko REST returned HTTP {status}: {}",
                    response_error_message(&body)
                );
            }

            let payload = response
                .json::<Value>()
                .await
                .context("CoinGecko REST returned invalid JSON")?;
            return parse_response(payload, storage_source);
        }
    }

    async fn fetch_range(
        &self,
        start_ms: i64,
        end_ms: i64,
        page_limit: usize,
        storage_source: &str,
    ) -> Result<Vec<Candle>> {
        if start_ms > end_ms {
            return Ok(Vec::new());
        }

        let mut before_timestamp = end_ms.div_euclid(1_000);
        let mut candles = Vec::new();
        loop {
            let page = self
                .fetch_page(before_timestamp, page_limit, storage_source)
                .await?;
            if page.is_empty() {
                break;
            }

            let oldest_open_time = page
                .iter()
                .map(|candle| candle.open_time)
                .min()
                .context("CoinGecko returned an empty OHLCV page")?;
            let page_len = page.len();
            candles.extend(
                page.into_iter()
                    .filter(|candle| candle.open_time >= start_ms && candle.open_time <= end_ms),
            );

            if oldest_open_time <= start_ms || page_len < page_limit {
                break;
            }
            let next_before_timestamp = oldest_open_time
                .div_euclid(1_000)
                .checked_sub(1)
                .context("CoinGecko OHLCV pagination timestamp overflowed")?;
            if next_before_timestamp >= before_timestamp {
                bail!("CoinGecko OHLCV pagination did not advance");
            }
            before_timestamp = next_before_timestamp;
        }

        candles.sort_by_key(|candle| candle.open_time);
        candles.dedup_by_key(|candle| candle.open_time);
        Ok(candles)
    }
}

impl CandleSource for CoinGeckoSource {
    fn name(&self) -> &'static str {
        "coingecko"
    }

    fn live_poll_covers_repairs(&self) -> bool {
        true
    }

    fn fetch_candles<'a>(
        &'a self,
        _symbol: &'a str,
        start_ms: i64,
        end_ms: i64,
    ) -> BoxFuture<'a, Result<Vec<Candle>>> {
        Box::pin(async move {
            self.fetch_range(start_ms, end_ms, REST_PAGE_LIMIT, "rest")
                .await
        })
    }

    fn subscribe<'a>(
        &'a self,
        _symbol: &'a str,
    ) -> BoxFuture<'a, Result<BoxStream<'a, Result<Candle>>>> {
        Box::pin(async move {
            let stream = stream::unfold(
                (
                    self,
                    false,
                    None::<(i64, bool)>,
                    Vec::<Candle>::new().into_iter(),
                ),
                |(source, should_wait, last_emitted, mut pending)| async move {
                    let mut should_wait = should_wait;
                    loop {
                        if let Some(candle) = pending.next() {
                            let last_emitted = Some((candle.open_time, candle.is_closed));
                            return Some((
                                Ok(candle),
                                (source, should_wait, last_emitted, pending),
                            ));
                        }

                        if should_wait {
                            sleep(source.poll_interval).await;
                        }
                        should_wait = true;

                        let end_ms = Utc::now().timestamp_millis();
                        let start_ms = end_ms.saturating_sub(LIVE_POLL_LOOKBACK_MS);
                        match source
                            .fetch_range(start_ms, end_ms, LIVE_POLL_PAGE_LIMIT, "polling")
                            .await
                        {
                            Ok(candles) => {
                                pending = candles
                                    .into_iter()
                                    .filter(|candle| match last_emitted {
                                        None => true,
                                        Some((last_open_time, last_was_closed)) => {
                                            candle.open_time > last_open_time
                                                || (candle.open_time == last_open_time
                                                    && (!candle.is_closed || !last_was_closed))
                                        }
                                    })
                                    .collect::<Vec<_>>()
                                    .into_iter();
                            }
                            Err(error) => {
                                return Some((
                                    Err(error),
                                    (source, should_wait, last_emitted, pending),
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

fn parse_response(payload: Value, storage_source: &str) -> Result<Vec<Candle>> {
    let rows = payload
        .get("data")
        .and_then(|data| data.get("attributes"))
        .and_then(|attributes| attributes.get("ohlcv_list"))
        .and_then(Value::as_array)
        .context("CoinGecko response does not contain an OHLCV list")?;
    rows.iter()
        .map(|row| parse_candle(row, storage_source))
        .collect()
}

fn parse_candle(row: &Value, storage_source: &str) -> Result<Candle> {
    let values = row
        .as_array()
        .context("CoinGecko OHLCV candle is not an array")?;
    if values.len() < 6 {
        bail!("CoinGecko OHLCV candle has fewer than 6 values");
    }

    let open_time = integer_value(&values[0])?
        .checked_mul(1_000)
        .context("CoinGecko candle timestamp overflowed")?;
    let close_time = open_time
        .checked_add(SOURCE_INTERVAL_MS - 1)
        .context("CoinGecko candle close time overflowed")?;

    normalize_candle(
        RawCandle {
            open_time,
            close_time,
            open: decimal_value(&values[1])?,
            high: decimal_value(&values[2])?,
            low: decimal_value(&values[3])?,
            close: decimal_value(&values[4])?,
            volume: decimal_value(&values[5])?,
            // CoinGecko's OHLCV endpoint does not expose these values.
            quote_volume: Decimal::ZERO,
            trades: 0,
            taker_buy_base: Decimal::ZERO,
            taker_buy_quote: Decimal::ZERO,
            is_closed: close_time < Utc::now().timestamp_millis(),
        },
        storage_source,
    )
}

fn integer_value(value: &Value) -> Result<i64> {
    value
        .as_i64()
        .or_else(|| value.as_u64().and_then(|number| i64::try_from(number).ok()))
        .or_else(|| value.as_str().and_then(|number| number.parse().ok()))
        .context("expected integer value")
}

fn decimal_value(value: &Value) -> Result<Decimal> {
    let raw = match value {
        Value::Number(number) => number.to_string(),
        Value::String(number) => number.clone(),
        _ => anyhow::bail!("expected decimal value"),
    };
    Decimal::from_str_exact(&raw)
        .or_else(|_| Decimal::from_scientific(&raw))
        .context("expected exact decimal value")
}

fn response_error_message(body: &str) -> String {
    let message = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|payload| {
            payload
                .get("status")
                .and_then(|status| status.get("error_message"))
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| {
                    payload
                        .get("errors")
                        .and_then(Value::as_array)
                        .and_then(|errors| errors.first())
                        .and_then(|error| {
                            error
                                .get("detail")
                                .or_else(|| error.get("title"))
                                .and_then(Value::as_str)
                        })
                        .map(str::to_string)
                })
        })
        .unwrap_or_else(|| body.to_string());
    if message.is_empty() {
        "empty response body".to_string()
    } else {
        message.chars().take(256).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::dec;

    #[test]
    fn parses_coingecko_ohlcv_rows_to_normalized_candles() {
        let payload: Value = serde_json::from_str(
            r#"{"data":{"attributes":{"ohlcv_list":[[1704205800,100.1,102.0,99.5,101.4,250.0]]}}}"#,
        )
        .unwrap();
        let candle = parse_response(payload, "rest").unwrap().remove(0);

        assert_eq!(candle.open_time, 1_704_205_800_000);
        assert_eq!(candle.close_time, candle.open_time + SOURCE_INTERVAL_MS - 1);
        assert_eq!(candle.open, dec!(100.1));
        assert_eq!(candle.high, dec!(102.0));
        assert_eq!(candle.low, dec!(99.5));
        assert_eq!(candle.close, dec!(101.4));
        assert_eq!(candle.volume, dec!(250.0));
        assert_eq!(candle.quote_volume, dec!(0.0));
        assert_eq!(candle.trades, 0);
        assert_eq!(candle.storage_source, "rest");
        assert!(candle.is_closed);
    }

    #[test]
    fn parses_current_minute_as_live() {
        let open_time_secs = Utc::now().timestamp().div_euclid(60) * 60;
        let row = serde_json::json!([open_time_secs, 10.0, 12.0, 9.0, 11.0, 5.0]);
        let candle = parse_candle(&row, "polling").unwrap();

        assert!(!candle.is_closed);
        assert_eq!(candle.storage_source, "polling");
    }

    #[test]
    fn reports_invalid_ohlcv_rows_and_coingecko_api_errors() {
        let short_row = serde_json::json!([1, 10.0, 12.0]);
        assert!(parse_candle(&short_row, "rest").is_err());

        let message = response_error_message(
            r#"{"status":{"error_code":10002,"error_message":"API key missing"}}"#,
        );
        assert_eq!(message, "API key missing");
    }
}
