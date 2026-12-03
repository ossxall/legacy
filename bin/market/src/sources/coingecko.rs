use crate::{
    config::{CoinGeckoApiPlan, CoinGeckoTarget, Config},
    model::{Candle, SOURCE_INTERVAL_MS, validate_timeframe},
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
use std::{sync::Arc, time::Duration};
use tokio::{
    sync::Mutex,
    time::{Instant, sleep, sleep_until},
};
use tracing::warn;

const DEMO_API_ROOT: &str = "https://api.coingecko.com/api/v3/onchain";
const PRO_API_ROOT: &str = "https://pro-api.coingecko.com/api/v3/onchain";
const DEMO_MARKET_API_ROOT: &str = "https://api.coingecko.com/api/v3";
const PRO_MARKET_API_ROOT: &str = "https://pro-api.coingecko.com/api/v3";
const REST_PAGE_LIMIT: usize = 1_000;
const LIVE_POLL_PAGE_LIMIT: usize = 100;
const MIN_REQUEST_INTERVAL: Duration = Duration::from_secs(1);
const MAX_BACKOFF_SECS: u64 = 60;
const LIVE_POLL_LOOKBACK_MS: i64 = 30 * 60 * 1_000;

pub struct CoinGeckoSource {
    client: Client,
    api_plan: CoinGeckoApiPlan,
    api_key: String,
    mode: CoinGeckoMode,
    poll_interval: Duration,
    last_request_at: Arc<Mutex<Option<Instant>>>,
}

enum CoinGeckoMode {
    Onchain {
        minute_endpoint: String,
        hourly_endpoint: String,
    },
    Coin {
        ohlc_endpoint: String,
    },
}

impl CoinGeckoSource {
    pub fn new(config: &Config, symbol: &str) -> Result<Self> {
        Self::new_with_target(config, symbol, None)
    }

    pub fn new_with_target(
        config: &Config,
        symbol: &str,
        target_override: Option<&CoinGeckoTarget>,
    ) -> Result<Self> {
        let source_config = config
            .coingecko
            .as_ref()
            .context("CoinGecko configuration is missing")?;
        let target = target_override.cloned().or_else(|| {
            source_config
                .pools
                .get(symbol.trim())
                .cloned()
                .map(CoinGeckoTarget::Pool)
        });
        let target = target.with_context(|| {
            format!("no CoinGecko pool is configured for symbol {symbol:?} and no provider ID was supplied")
        })?;
        let onchain_api_root = match source_config.api_plan {
            CoinGeckoApiPlan::Demo => DEMO_API_ROOT,
            CoinGeckoApiPlan::Pro => PRO_API_ROOT,
        };
        let market_api_root = match source_config.api_plan {
            CoinGeckoApiPlan::Demo => DEMO_MARKET_API_ROOT,
            CoinGeckoApiPlan::Pro => PRO_MARKET_API_ROOT,
        };
        let mode = match target {
            CoinGeckoTarget::Pool(pool) => CoinGeckoMode::Onchain {
                minute_endpoint: format!(
                    "{onchain_api_root}/networks/{}/pools/{}/ohlcv/minute",
                    pool.network, pool.pool_address
                ),
                hourly_endpoint: format!(
                    "{onchain_api_root}/networks/{}/pools/{}/ohlcv/hour",
                    pool.network, pool.pool_address
                ),
            },
            CoinGeckoTarget::CoinId(provider_id) => {
                let mut endpoint =
                    reqwest::Url::parse(market_api_root).context("invalid CoinGecko API root")?;
                endpoint
                    .path_segments_mut()
                    .map_err(|_| anyhow!("invalid CoinGecko API root"))?
                    .push("coins")
                    .push(&provider_id)
                    .push("ohlc");
                CoinGeckoMode::Coin {
                    ohlc_endpoint: endpoint.to_string(),
                }
            }
        };
        let client = Client::builder()
            .timeout(config.rest_timeout)
            .user_agent("microstructure-coingecko-market/1.0")
            .build()
            .context("could not initialize CoinGecko REST client")?;

        Ok(Self {
            client,
            api_plan: source_config.api_plan,
            api_key: source_config.api_key.clone(),
            mode,
            poll_interval: source_config.poll_interval,
            last_request_at: source_config.request_gate.clone(),
        })
    }

    async fn fetch_page_with_interval(
        &self,
        endpoint: &str,
        aggregate: u32,
        interval_ms: i64,
        before_timestamp: i64,
        limit: usize,
        storage_source: &str,
    ) -> Result<Vec<Candle>> {
        let before_timestamp = before_timestamp.to_string();
        let aggregate = aggregate.to_string();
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

                let request = self.client.get(endpoint).query(&[
                    ("aggregate", aggregate.as_str()),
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
                    "CoinGecko REST asked market to retry"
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
            return parse_response_with_interval(payload, storage_source, interval_ms);
        }
    }

    fn validate_symbol_timeframe(&self, symbol: &str, timeframe: &str) -> Result<()> {
        validate_timeframe(timeframe).map_err(anyhow::Error::msg)?;
        if matches!(&self.mode, CoinGeckoMode::Coin { .. }) && timeframe != "4h" {
            bail!(
                "timeframe '{timeframe}' is not supported for CoinGecko symbol '{symbol}'; this symbol supports only 4h because it has no Onchain pool"
            );
        }
        Ok(())
    }

    async fn fetch_range(
        &self,
        symbol: &str,
        timeframe: &str,
        start_ms: i64,
        end_ms: i64,
        page_limit: usize,
        storage_source: &str,
    ) -> Result<Vec<Candle>> {
        self.validate_symbol_timeframe(symbol, timeframe)?;
        match &self.mode {
            CoinGeckoMode::Onchain {
                minute_endpoint,
                hourly_endpoint,
            } if timeframe == "4h" => {
                self.fetch_range_with_interval(
                    hourly_endpoint,
                    4,
                    4 * 60 * 60 * 1_000,
                    start_ms,
                    end_ms,
                    page_limit,
                    storage_source,
                )
                .await
            }
            CoinGeckoMode::Onchain {
                minute_endpoint, ..
            } => {
                self.fetch_range_with_interval(
                    minute_endpoint,
                    1,
                    SOURCE_INTERVAL_MS,
                    start_ms,
                    end_ms,
                    page_limit,
                    storage_source,
                )
                .await
            }
            CoinGeckoMode::Coin { .. } => {
                self.fetch_coin_ohlc(30, 4 * 60 * 60 * 1_000, start_ms, end_ms, storage_source)
                    .await
            }
        }
    }

    async fn fetch_range_with_interval(
        &self,
        endpoint: &str,
        aggregate: u32,
        interval_ms: i64,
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
                .fetch_page_with_interval(
                    endpoint,
                    aggregate,
                    interval_ms,
                    before_timestamp,
                    page_limit,
                    storage_source,
                )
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

    async fn fetch_coin_ohlc(
        &self,
        days: u8,
        interval_ms: i64,
        start_ms: i64,
        end_ms: i64,
        storage_source: &str,
    ) -> Result<Vec<Candle>> {
        let CoinGeckoMode::Coin { ohlc_endpoint } = &self.mode else {
            bail!("CoinGecko coin OHLC is only available for provider-ID sources");
        };
        if start_ms > end_ms {
            return Ok(Vec::new());
        }

        let days = days.to_string();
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

                let request = self.client.get(ohlc_endpoint).query(&[
                    ("vs_currency", "usd"),
                    ("days", days.as_str()),
                    ("precision", "full"),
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
                    "CoinGecko REST asked market to retry"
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
            let mut candles = parse_coin_ohlc(
                payload,
                storage_source,
                interval_ms,
                Utc::now().timestamp_millis(),
            )?;
            candles.retain(|candle| candle.open_time >= start_ms && candle.open_time <= end_ms);
            candles.sort_by_key(|candle| candle.open_time);
            candles.dedup_by_key(|candle| candle.open_time);
            return Ok(candles);
        }
    }
}

impl CandleSource for CoinGeckoSource {
    fn fetch_native_timeframe_candles<'a>(
        &'a self,
        symbol: &'a str,
        timeframe: &'a str,
        start_ms: i64,
        end_ms: i64,
    ) -> Option<BoxFuture<'a, Result<Vec<Candle>>>> {
        match (&self.mode, timeframe) {
            (CoinGeckoMode::Onchain { .. }, "4h") | (CoinGeckoMode::Coin { .. }, _) => {
                Some(Box::pin(async move {
                    self.fetch_range(symbol, timeframe, start_ms, end_ms, REST_PAGE_LIMIT, "rest")
                        .await
                }))
            }
            _ => None,
        }
    }

    fn fetch_candles<'a>(
        &'a self,
        symbol: &'a str,
        timeframe: &'a str,
        start_ms: i64,
        end_ms: i64,
    ) -> BoxFuture<'a, Result<Vec<Candle>>> {
        Box::pin(async move {
            self.fetch_range(symbol, timeframe, start_ms, end_ms, REST_PAGE_LIMIT, "rest")
                .await
        })
    }

    fn subscribe<'a>(
        &'a self,
        symbol: &'a str,
        timeframe: &'a str,
    ) -> BoxFuture<'a, Result<BoxStream<'a, Result<Candle>>>> {
        Box::pin(async move {
            self.validate_symbol_timeframe(symbol, timeframe)?;
            let stream = stream::unfold(
                (
                    self,
                    symbol.to_owned(),
                    timeframe.to_owned(),
                    false,
                    None::<(i64, bool)>,
                    Vec::<Candle>::new().into_iter(),
                ),
                |(source, symbol, timeframe, should_wait, last_emitted, mut pending)| async move {
                    let mut should_wait = should_wait;
                    loop {
                        if let Some(candle) = pending.next() {
                            let last_emitted = Some((candle.open_time, candle.is_closed));
                            return Some((
                                Ok(candle),
                                (
                                    source,
                                    symbol,
                                    timeframe,
                                    should_wait,
                                    last_emitted,
                                    pending,
                                ),
                            ));
                        }

                        if should_wait {
                            sleep(source.poll_interval).await;
                        }
                        should_wait = true;

                        let end_ms = Utc::now().timestamp_millis();
                        let lookback_ms = if timeframe == "4h" {
                            8 * 60 * 60 * 1_000
                        } else {
                            LIVE_POLL_LOOKBACK_MS
                        };
                        let start_ms = end_ms.saturating_sub(lookback_ms);
                        match source
                            .fetch_range(
                                &symbol,
                                &timeframe,
                                start_ms,
                                end_ms,
                                LIVE_POLL_PAGE_LIMIT,
                                "polling",
                            )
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
                                    (
                                        source,
                                        symbol,
                                        timeframe,
                                        should_wait,
                                        last_emitted,
                                        pending,
                                    ),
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

#[cfg(test)]
fn parse_response(payload: Value, storage_source: &str) -> Result<Vec<Candle>> {
    parse_response_with_interval(payload, storage_source, SOURCE_INTERVAL_MS)
}

fn parse_response_with_interval(
    payload: Value,
    storage_source: &str,
    interval_ms: i64,
) -> Result<Vec<Candle>> {
    let rows = payload
        .get("data")
        .and_then(|data| data.get("attributes"))
        .and_then(|attributes| attributes.get("ohlcv_list"))
        .and_then(Value::as_array)
        .context("CoinGecko response does not contain an OHLCV list")?;
    rows.iter()
        .map(|row| parse_candle_with_interval(row, storage_source, interval_ms))
        .collect()
}

fn parse_coin_ohlc(
    payload: Value,
    storage_source: &str,
    interval_ms: i64,
    now_ms: i64,
) -> Result<Vec<Candle>> {
    let rows = payload
        .as_array()
        .context("CoinGecko coin OHLC response is not an array")?;
    rows.iter()
        .map(|row| {
            let values = row
                .as_array()
                .context("CoinGecko coin OHLC candle is not an array")?;
            if values.len() < 5 {
                bail!("CoinGecko coin OHLC candle has fewer than 5 values");
            }

            // CoinGecko timestamps OHLC rows at candle close. Normalize the
            // end to an exclusive boundary so candle opens align to UTC buckets.
            let close_timestamp = integer_value(&values[0])?;
            let close_boundary = close_timestamp
                .checked_add(1)
                .context("CoinGecko coin OHLC timestamp overflowed")?;
            let bucket_end = close_boundary.div_euclid(interval_ms) * interval_ms;
            let open_time = bucket_end
                .checked_sub(interval_ms)
                .context("CoinGecko coin OHLC timestamp overflowed")?;
            let close_time = bucket_end - 1;
            let candle = normalize_candle(
                RawCandle {
                    open_time,
                    close_time,
                    open: decimal_value(&values[1])?,
                    high: decimal_value(&values[2])?,
                    low: decimal_value(&values[3])?,
                    close: decimal_value(&values[4])?,
                    volume: Decimal::ZERO,
                    quote_volume: Decimal::ZERO,
                    trades: 0,
                    taker_buy_base: Decimal::ZERO,
                    taker_buy_quote: Decimal::ZERO,
                    is_closed: close_time < now_ms,
                },
                storage_source,
            )?;
            Ok(Candle {
                source_candles: u64::try_from(interval_ms / SOURCE_INTERVAL_MS)
                    .context("CoinGecko OHLC interval is smaller than one minute")?,
                ..candle
            })
        })
        .collect()
}

#[cfg(test)]
fn parse_candle(row: &Value, storage_source: &str) -> Result<Candle> {
    parse_candle_with_interval(row, storage_source, SOURCE_INTERVAL_MS)
}

fn parse_candle_with_interval(
    row: &Value,
    storage_source: &str,
    interval_ms: i64,
) -> Result<Candle> {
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
        .checked_add(interval_ms - 1)
        .context("CoinGecko candle close time overflowed")?;

    let mut candle = normalize_candle(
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
    )?;
    candle.source_candles = u64::try_from(interval_ms / SOURCE_INTERVAL_MS)
        .context("CoinGecko interval is smaller than the source candle interval")?;
    Ok(candle)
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
    use crate::config::{CoinGeckoConfig, CoinGeckoPool};
    use rust_decimal::dec;
    use std::{collections::HashMap, net::SocketAddr, sync::Arc};

    #[test]
    fn resolves_the_configured_pool_for_the_requested_symbol() {
        let config = Config {
            address: "127.0.0.1:8789".parse::<SocketAddr>().unwrap(),
            rest_timeout: Duration::from_secs(20),
            ws_connect_timeout: Duration::from_secs(10),
            rest_poll_interval: Duration::from_secs(60),
            log_level: "info".to_string(),
            twelve_data_api_key: None,
            coingecko: Some(CoinGeckoConfig {
                api_key: "test-key".to_string(),
                api_plan: CoinGeckoApiPlan::Demo,
                pools: HashMap::from([(
                    "wethusdc".to_string(),
                    CoinGeckoPool {
                        network: "eth".to_string(),
                        pool_address: "0x1234".to_string(),
                        provider_id: Some("ethereum".to_string()),
                    },
                )]),
                poll_interval: Duration::from_secs(10),
                request_gate: Arc::new(Mutex::new(None)),
            }),
        };
        let source = CoinGeckoSource::new(&config, "wethusdc").unwrap();
        assert!(source.validate_symbol_timeframe("WETHUSDC", "1m").is_ok());
        assert!(source.validate_symbol_timeframe("WETHUSDC", "1M").is_ok());
        let CoinGeckoMode::Onchain {
            minute_endpoint, ..
        } = &source.mode
        else {
            panic!("expected an on-chain CoinGecko source");
        };
        assert!(minute_endpoint.ends_with("/networks/eth/pools/0x1234/ohlcv/minute"));
        assert!(
            source
                .fetch_native_timeframe_candles("WETHUSDC", "4h", 0, 20_000_000)
                .is_some()
        );
        assert!(
            source
                .fetch_native_timeframe_candles("WETHUSDC", "1m", 0, 60_000)
                .is_none()
        );
        assert!(CoinGeckoSource::new(&config, "WETHUSDC").is_err());

        let dynamic_pool = CoinGeckoPool {
            network: "base".to_string(),
            pool_address: "0xabcd".to_string(),
            provider_id: Some("wrapped-ether".to_string()),
        };
        let dynamic_source = CoinGeckoSource::new_with_target(
            &config,
            "WETHUSDC",
            Some(&CoinGeckoTarget::Pool(dynamic_pool)),
        )
        .unwrap();
        let CoinGeckoMode::Onchain {
            minute_endpoint, ..
        } = &dynamic_source.mode
        else {
            panic!("expected an on-chain CoinGecko source");
        };
        assert!(minute_endpoint.ends_with("/networks/base/pools/0xabcd/ohlcv/minute"));

        let market_source = CoinGeckoSource::new_with_target(
            &config,
            "FIGR_HELOC",
            Some(&CoinGeckoTarget::CoinId("figure-heloc".to_string())),
        )
        .unwrap();
        assert!(
            market_source
                .validate_symbol_timeframe("FIGR_HELOC", "4h")
                .is_ok()
        );
        let timeframe_error = market_source
            .validate_symbol_timeframe("FIGR_HELOC", "1h")
            .unwrap_err()
            .to_string();
        assert!(timeframe_error.contains("FIGR_HELOC"));
        assert!(timeframe_error.contains("only 4h"));
        let CoinGeckoMode::Coin { ohlc_endpoint } = &market_source.mode else {
            panic!("expected a CoinGecko market-data source");
        };
        assert!(ohlc_endpoint.ends_with("/coins/figure-heloc/ohlc"));
    }

    #[test]
    fn parses_native_four_hour_ohlcv_with_source_minute_count() {
        let payload = serde_json::json!({
            "data": {
                "attributes": {
                    "ohlcv_list": [[0, 100, 110, 90, 105, 20]]
                }
            }
        });
        let candle = parse_response_with_interval(payload, "rest", 4 * 60 * 60 * 1_000)
            .unwrap()
            .remove(0);

        assert_eq!(candle.close_time, 4 * 60 * 60 * 1_000 - 1);
        assert_eq!(candle.source_candles, 240);
        assert_eq!(candle.volume, dec!(20.0));
        assert!(candle.is_closed);
    }

    #[test]
    fn parses_coin_market_ohlc_as_aligned_four_hour_candles() {
        let interval_ms = 4 * 60 * 60 * 1_000;
        let payload = serde_json::json!([[interval_ms, 100, 110, 90, 105]]);
        let candle = parse_coin_ohlc(payload, "rest", interval_ms, 2 * interval_ms)
            .unwrap()
            .remove(0);

        assert_eq!(candle.open_time, 0);
        assert_eq!(candle.close_time, interval_ms - 1);
        assert_eq!(candle.open, dec!(100.0));
        assert_eq!(candle.high, dec!(110.0));
        assert_eq!(candle.low, dec!(90.0));
        assert_eq!(candle.close, dec!(105.0));
        assert_eq!(candle.source_candles, 240);
        assert_eq!(candle.volume, dec!(0.0));
        assert!(candle.is_closed);
    }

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
