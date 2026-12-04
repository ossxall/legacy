use crate::{
    config::Config,
    model::Candle,
    normalization::{RawCandle, normalize_candle},
    sources::CandleSource,
};
use anyhow::{Context, Result, bail};
use futures_util::{
    SinkExt, StreamExt,
    future::BoxFuture,
    stream::{self, BoxStream},
};
use reqwest::{Client, StatusCode};
use rust_decimal::Decimal;
use serde_json::Value;
use std::time::Duration;
use tokio::time::{sleep, timeout};
use tokio_tungstenite::{connect_async, tungstenite::Message};
use tracing::warn;

const BINANCE_FUTURES_REST_URL: &str = "https://fapi.binance.com/fapi/v1/klines";
const BINANCE_FUTURES_WS_URL: &str = "wss://fstream.binance.com/market/ws";
const BINANCE_SPOT_REST_URL: &str = "https://api.binance.com/api/v3/klines";
const BINANCE_SPOT_WS_URL: &str = "wss://stream.binance.com:9443/ws";
const BINANCE_FUTURES_PAGE_LIMIT: usize = 1500;
const BINANCE_SPOT_PAGE_LIMIT: usize = 1000;
const MAX_BACKOFF_SECS: u64 = 60;

pub struct BinanceSource {
    client: Client,
    ws_connect_timeout: Duration,
    rest_url: &'static str,
    ws_url: &'static str,
    rest_page_limit: usize,
}

impl BinanceSource {
    pub fn new(config: &Config) -> Result<Self> {
        Self::new_with_endpoints(
            config,
            BINANCE_FUTURES_REST_URL,
            BINANCE_FUTURES_WS_URL,
            BINANCE_FUTURES_PAGE_LIMIT,
        )
    }

    pub fn new_spot(config: &Config) -> Result<Self> {
        Self::new_with_endpoints(
            config,
            BINANCE_SPOT_REST_URL,
            BINANCE_SPOT_WS_URL,
            BINANCE_SPOT_PAGE_LIMIT,
        )
    }

    fn new_with_endpoints(
        config: &Config,
        rest_url: &'static str,
        ws_url: &'static str,
        rest_page_limit: usize,
    ) -> Result<Self> {
        let client = Client::builder()
            .timeout(config.rest_timeout)
            .user_agent("OHLCVCollector-Rust/1.0")
            .build()
            .context("could not initialize Binance REST client")?;
        Ok(Self {
            client,
            ws_connect_timeout: config.ws_connect_timeout,
            rest_url,
            ws_url,
            rest_page_limit,
        })
    }

    async fn fetch_klines_page(
        &self,
        symbol: &str,
        timeframe: &str,
        start_ms: i64,
        end_ms: i64,
    ) -> Result<Vec<Vec<Value>>> {
        let mut backoff = 1_u64;
        loop {
            let response = self
                .client
                .get(self.rest_url)
                .query(&[("symbol", symbol), ("interval", timeframe)])
                .query(&[
                    ("startTime", start_ms.to_string()),
                    ("endTime", end_ms.to_string()),
                    ("limit", self.rest_page_limit.to_string()),
                ])
                .send()
                .await
                .context("Binance REST request failed")?;

            if response.status() == StatusCode::TOO_MANY_REQUESTS
                || response.status() == StatusCode::IM_A_TEAPOT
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
                    "Binance REST asked market to retry"
                );
                sleep(Duration::from_secs(delay)).await;
                backoff = (backoff * 2).min(MAX_BACKOFF_SECS);
                continue;
            }

            let status = response.status();
            if !status.is_success() {
                let message = response.text().await.unwrap_or_default();
                bail!(
                    "Binance REST returned HTTP {status}: {}",
                    message.chars().take(256).collect::<String>()
                );
            }
            return response
                .json::<Vec<Vec<Value>>>()
                .await
                .context("Binance REST returned invalid JSON");
        }
    }
}

impl CandleSource for BinanceSource {
    fn fetch_candles<'a>(
        &'a self,
        symbol: &'a str,
        timeframe: &'a str,
        start_ms: i64,
        end_ms: i64,
    ) -> BoxFuture<'a, Result<Vec<Candle>>> {
        Box::pin(async move {
            let mut cursor = start_ms.max(0);
            let mut candles = Vec::new();
            while cursor <= end_ms {
                let rows = self
                    .fetch_klines_page(symbol, timeframe, cursor, end_ms)
                    .await?;
                if rows.is_empty() {
                    break;
                }

                let mut last_close_time = None;
                for row in &rows {
                    let candle = rest_row_to_candle(row)?;
                    last_close_time = Some(
                        last_close_time
                            .map_or(candle.close_time, |last: i64| last.max(candle.close_time)),
                    );
                    candles.push(candle);
                }

                let Some(last_close_time) = last_close_time else {
                    break;
                };
                let next_cursor = last_close_time
                    .checked_add(1)
                    .context("Binance REST cursor overflowed")?;
                if next_cursor <= cursor {
                    bail!("Binance REST cursor did not advance");
                }
                cursor = next_cursor;
                if rows.len() < self.rest_page_limit {
                    break;
                }
            }
            Ok(candles)
        })
    }

    fn subscribe<'a>(
        &'a self,
        symbol: &'a str,
        timeframe: &'a str,
    ) -> BoxFuture<'a, Result<BoxStream<'a, Result<Candle>>>> {
        Box::pin(async move {
            let url = format!(
                "{}/{}@kline_{timeframe}",
                self.ws_url,
                symbol.to_ascii_lowercase()
            );
            let (socket, _) = timeout(self.ws_connect_timeout, connect_async(url))
                .await
                .context("Binance WebSocket connection timed out")?
                .context("Binance WebSocket connection failed")?;
            let expected_symbol = symbol.to_string();

            let stream = stream::unfold(socket, move |mut socket| {
                let expected_symbol = expected_symbol.clone();
                async move {
                    loop {
                        match socket.next().await {
                            Some(Ok(Message::Text(text))) => {
                                match parse_binance_kline(
                                    text.as_str(),
                                    &expected_symbol,
                                    timeframe,
                                ) {
                                    Ok(Some(candle)) => return Some((Ok(candle), socket)),
                                    Ok(None) => continue,
                                    Err(error) => return Some((Err(error), socket)),
                                }
                            }
                            Some(Ok(Message::Ping(payload))) => {
                                if let Err(error) = socket.send(Message::Pong(payload)).await {
                                    return Some((Err(error.into()), socket));
                                }
                            }
                            Some(Ok(Message::Close(_))) | None => return None,
                            Some(Ok(_)) => {}
                            Some(Err(error)) => return Some((Err(error.into()), socket)),
                        }
                    }
                }
            });
            Ok(Box::pin(stream) as BoxStream<'a, Result<Candle>>)
        })
    }
}

fn rest_row_to_candle(row: &[Value]) -> Result<Candle> {
    if row.len() < 11 {
        bail!("Binance REST candle has fewer than 11 fields");
    }
    let close_time = integer_value(&row[6])?;
    normalize_candle(
        RawCandle {
            open_time: integer_value(&row[0])?,
            close_time,
            open: decimal_value(&row[1])?,
            high: decimal_value(&row[2])?,
            low: decimal_value(&row[3])?,
            close: decimal_value(&row[4])?,
            volume: decimal_value(&row[5])?,
            quote_volume: decimal_value(&row[7])?,
            trades: u64::try_from(integer_value(&row[8])?)?,
            taker_buy_base: decimal_value(&row[9])?,
            taker_buy_quote: decimal_value(&row[10])?,
            is_closed: close_time < chrono::Utc::now().timestamp_millis(),
        },
        "rest",
    )
}

fn parse_binance_kline(
    text: &str,
    expected_symbol: &str,
    expected_timeframe: &str,
) -> Result<Option<Candle>> {
    let value: Value = serde_json::from_str(text).context("invalid JSON")?;
    let data = value.get("data").unwrap_or(&value);
    if data.get("e").and_then(Value::as_str) != Some("kline") {
        return Ok(None);
    }
    let Some(kline) = data.get("k") else {
        return Ok(None);
    };
    if kline.get("i").and_then(Value::as_str) != Some(expected_timeframe) {
        return Ok(None);
    }
    if kline
        .get("s")
        .and_then(Value::as_str)
        .is_some_and(|symbol| !symbol.eq_ignore_ascii_case(expected_symbol))
    {
        return Ok(None);
    }

    let raw = RawCandle {
        open_time: integer_field(kline, "t")?,
        close_time: integer_field(kline, "T")?,
        open: decimal_field(kline, "o")?,
        high: decimal_field(kline, "h")?,
        low: decimal_field(kline, "l")?,
        close: decimal_field(kline, "c")?,
        volume: decimal_field(kline, "v")?,
        quote_volume: decimal_field(kline, "q")?,
        trades: u64::try_from(integer_field(kline, "n")?)?,
        taker_buy_base: decimal_field(kline, "V")?,
        taker_buy_quote: decimal_field(kline, "Q")?,
        is_closed: kline.get("x").and_then(Value::as_bool).unwrap_or(false),
    };
    normalize_candle(raw, "websocket").map(Some)
}

fn integer_field(value: &Value, key: &str) -> Result<i64> {
    integer_value(
        value
            .get(key)
            .with_context(|| format!("missing Binance kline field {key}"))?,
    )
}

fn decimal_field(value: &Value, key: &str) -> Result<Decimal> {
    decimal_value(
        value
            .get(key)
            .with_context(|| format!("missing Binance kline field {key}"))?,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use rust_decimal::dec;

    fn test_config() -> Config {
        Config {
            address: "127.0.0.1:8789".parse().unwrap(),
            rest_timeout: Duration::from_secs(20),
            ws_connect_timeout: Duration::from_secs(10),
            rest_poll_interval: Duration::from_secs(60),
            log_level: "info".to_owned(),
            twelve_data_api_key: None,
        }
    }

    #[test]
    fn spot_source_uses_spot_rest_and_websocket_endpoints() {
        let spot = BinanceSource::new_spot(&test_config()).unwrap();

        assert_eq!(spot.rest_url, BINANCE_SPOT_REST_URL);
        assert_eq!(spot.ws_url, BINANCE_SPOT_WS_URL);
        assert_eq!(spot.rest_page_limit, BINANCE_SPOT_PAGE_LIMIT);
    }

    #[test]
    fn default_binance_source_keeps_futures_endpoints() {
        let futures = BinanceSource::new(&test_config()).unwrap();

        assert_eq!(futures.rest_url, BINANCE_FUTURES_REST_URL);
        assert_eq!(futures.ws_url, BINANCE_FUTURES_WS_URL);
        assert_eq!(futures.rest_page_limit, BINANCE_FUTURES_PAGE_LIMIT);
    }

    #[test]
    fn parses_binance_kline_to_the_common_normalized_candle() {
        let payload = r#"{"e":"kline","k":{"t":60000,"T":119999,"s":"BTCUSDT","i":"1m","o":"100","c":"101","h":"102","l":"99","v":"5","n":10,"x":true,"q":"500","V":"2","Q":"200"}}"#;
        let candle = parse_binance_kline(payload, "BTCUSDT", "1m")
            .unwrap()
            .unwrap();
        assert_eq!(candle.open_time, 60_000);
        assert_eq!(candle.close_time, 119_999);
        assert_eq!(candle.open, dec!(100.0));
        assert_eq!(candle.volume, dec!(5.0));
        assert_eq!(candle.trades, 10);
        assert_eq!(candle.storage_source, "websocket");
        assert!(candle.is_closed);
        assert!(
            parse_binance_kline(r#"{"result":null,"id":1}"#, "BTCUSDT", "1m")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn preserves_small_spot_prices_and_their_decimal_scale() {
        let payload = r#"{"e":"kline","k":{"t":60000,"T":119999,"s":"ADABTC","i":"1m","o":"0.0000026200","c":"0.0000026300","h":"0.0000026400","l":"0.0000026100","v":"12.3400","n":10,"x":true,"q":"0.0000324","V":"2.0000","Q":"0.0000052"}}"#;
        let candle = parse_binance_kline(payload, "ADABTC", "1m")
            .unwrap()
            .unwrap();

        assert_eq!(candle.close.to_string(), "0.0000026300");
        assert_eq!(candle.volume.to_string(), "12.3400");
        let encoded = serde_json::to_string(&candle).unwrap();
        assert!(encoded.contains(r#""close":0.0000026300"#), "{encoded}");
        assert!(encoded.contains(r#""volume":12.3400"#));
        let response = serde_json::json!({ "candles": [candle] });
        assert_eq!(response["candles"][0]["close"].to_string(), "0.0000026300");
        assert!(response.to_string().contains(r#""volume":12.3400"#));
    }

    #[test]
    fn rejects_values_beyond_supported_decimal_scale_instead_of_rounding() {
        for raw in [
            "0.00000000000000000000000000001",
            "123456789012345678901234567890",
        ] {
            assert!(decimal_value(&serde_json::json!(raw)).is_err(), "{raw}");
        }
    }

    #[test]
    fn normalizes_binance_rest_rows_to_the_same_candle_type() {
        let row: Vec<Value> = serde_json::from_str(
            r#"[60000,"100.0","102.0","99.0","101.0","5.0",119999,"500.0",10,"2.0","200.0","0"]"#,
        )
        .unwrap();
        let candle = rest_row_to_candle(&row).unwrap();
        assert_eq!(candle.open_time, 60_000);
        assert_eq!(candle.close_time, 119_999);
        assert_eq!(candle.open, dec!(100.0));
        assert_eq!(candle.quote_volume, dec!(500.0));
        assert_eq!(candle.trades, 10);
        assert_eq!(candle.storage_source, "rest");
        assert!(candle.is_closed);
    }

    #[test]
    fn rest_and_stream_inputs_produce_the_same_normalized_market_values() {
        let row: Vec<Value> = serde_json::from_str(
            r#"[60000,"100.0","102.0","99.0","101.0","5.0",119999,"500.0",10,"2.0","200.0","0"]"#,
        )
        .unwrap();
        let rest = rest_row_to_candle(&row).unwrap();
        let payload = r#"{"e":"kline","k":{"t":60000,"T":119999,"s":"BTCUSDT","i":"1m","o":"100","c":"101","h":"102","l":"99","v":"5","n":10,"x":true,"q":"500","V":"2","Q":"200"}}"#;
        let stream = parse_binance_kline(payload, "BTCUSDT", "1m")
            .unwrap()
            .unwrap();

        assert_eq!(rest.open_time, stream.open_time);
        assert_eq!(rest.close_time, stream.close_time);
        assert_eq!(rest.open, stream.open);
        assert_eq!(rest.high, stream.high);
        assert_eq!(rest.low, stream.low);
        assert_eq!(rest.close, stream.close);
        assert_eq!(rest.volume, stream.volume);
        assert_eq!(rest.quote_volume, stream.quote_volume);
        assert_eq!(rest.trades, stream.trades);
        assert_eq!(rest.taker_buy_base, stream.taker_buy_base);
        assert_eq!(rest.taker_buy_quote, stream.taker_buy_quote);
        assert_eq!(rest.is_closed, stream.is_closed);
    }

    #[test]
    fn ignores_wrong_timeframe_or_other_symbol_stream_events() {
        let five_minute = r#"{"e":"kline","k":{"t":60000,"T":299999,"s":"BTCUSDT","i":"5m","o":"100","c":"101","h":"102","l":"99","v":"5","n":10,"x":true,"q":"500","V":"2","Q":"200"}}"#;
        let other_symbol = r#"{"e":"kline","k":{"t":60000,"T":119999,"s":"ETHUSDT","i":"1m","o":"100","c":"101","h":"102","l":"99","v":"5","n":10,"x":true,"q":"500","V":"2","Q":"200"}}"#;
        assert!(
            parse_binance_kline(five_minute, "BTCUSDT", "1m")
                .unwrap()
                .is_none()
        );
        assert!(
            parse_binance_kline(other_symbol, "BTCUSDT", "1m")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn accepts_requested_non_minute_stream_timeframes() {
        let four_hour = r#"{"e":"kline","k":{"t":0,"T":14399999,"s":"BTCUSDT","i":"4h","o":"100","c":"101","h":"102","l":"99","v":"5","n":10,"x":true,"q":"500","V":"2","Q":"200"}}"#;
        let candle = parse_binance_kline(four_hour, "BTCUSDT", "4h")
            .unwrap()
            .unwrap();
        assert_eq!(candle.close_time, 14_399_999);
    }
}
