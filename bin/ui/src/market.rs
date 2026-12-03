use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc::{Receiver, Sender, SyncSender},
    },
    thread,
};

use bytes::Bytes;
use eframe::egui;
use serde_json::Value;
use tokio::sync::{mpsc::UnboundedSender, watch};

use crate::app_log::AppLogger;
use crate::network::NetworkCommand;

pub const DEFAULT_HISTORY_LIMIT: u64 = 50;
pub const MAX_HISTORY_LIMIT: u64 = 1_500;

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct FeedKey {
    pub source: String,
    pub symbol: String,
    pub timeframe: String,
    pub provider_id: Option<String>,
    pub network: Option<String>,
    pub pool_address: Option<String>,
    pub symbol_metadata: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Candle {
    pub timestamp_ms: u64,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExactOhlcv {
    pub open: String,
    pub high: String,
    pub low: String,
    pub close: String,
    pub volume: String,
}

impl ExactOhlcv {
    #[cfg(test)]
    pub(crate) fn from_candle(candle: Candle) -> Self {
        Self {
            open: candle.open.to_string(),
            high: candle.high.to_string(),
            low: candle.low.to_string(),
            close: candle.close.to_string(),
            volume: candle.volume.to_string(),
        }
    }
}

impl Candle {
    pub fn is_bullish(self) -> bool {
        self.close >= self.open
    }
}

#[derive(Clone, Debug)]
pub enum FeedStatus {
    Loading,
    Connecting,
    Live,
    Disconnected,
    Error(String),
}

#[derive(Clone, Debug)]
pub struct ChartSnapshot {
    /// Increments whenever a new market snapshot is published.
    pub generation: u64,
    pub status: FeedStatus,
    pub history_error: Option<String>,
    /// Ordered, reconciled OHLCV candles shared by every Chart in this feed.
    pub bars: Arc<[BarSnapshot]>,
}

/// Immutable OHLCV candle and its feed lifecycle metadata.
#[derive(Clone, Debug)]
pub struct BarSnapshot {
    pub timestamp_ms: u64,
    pub candle: Candle,
    pub exact: ExactOhlcv,
    pub is_final: bool,
}

impl Default for ChartSnapshot {
    fn default() -> Self {
        Self {
            generation: 0,
            status: FeedStatus::Loading,
            history_error: None,
            bars: Arc::from([]),
        }
    }
}

#[derive(Clone, Debug)]
pub struct ChartDataRequest {
    pub history_limit: u64,
    pub live: bool,
}

pub enum CalculationInput {
    Live(String),
    History(Result<Bytes, String>),
    Status(FeedStatus),
    ChartRequests(Vec<ChartDataRequest>),
}

pub struct CalculationWorkerConfig {
    pub feed_id: u64,
    pub requests: Vec<ChartDataRequest>,
    pub receiver: Receiver<CalculationInput>,
    pub snapshot_tx: watch::Sender<Arc<ChartSnapshot>>,
    pub indicator_update_tx: SyncSender<()>,
    pub network_tx: UnboundedSender<NetworkCommand>,
    pub egui_ctx: egui::Context,
    pub active_feed_id: Arc<AtomicU64>,
    pub feed_key: FeedKey,
    pub logger: AppLogger,
    pub bar_close_tx: Sender<u64>,
}

#[derive(Clone, Debug)]
struct StoredBar {
    candle: Candle,
    exact: ExactOhlcv,
    is_final: bool,
    is_live: bool,
}

pub fn spawn_calculation_worker(config: CalculationWorkerConfig) -> thread::JoinHandle<()> {
    let CalculationWorkerConfig {
        feed_id,
        requests,
        receiver,
        snapshot_tx,
        indicator_update_tx,
        network_tx,
        egui_ctx,
        active_feed_id,
        feed_key,
        logger,
        bar_close_tx,
    } = config;
    thread::Builder::new()
        .name(format!("chart-calc-{feed_id}"))
        .spawn(move || {
            let mut requests = requests;
            let mut history_limit = requested_history_limit(&requests);
            let _ = network_tx.send(NetworkCommand::FetchHistory {
                feed_id,
                history_limit,
            });

            let mut bars = BTreeMap::<u64, StoredBar>::new();
            let mut status = FeedStatus::Loading;
            let mut history_error = None;
            let mut generation = 0_u64;

            while let Ok(first) = receiver.recv() {
                let previous_history_limit = history_limit;
                let previous_live_request = requests.iter().any(|request| request.live);
                let mut batch = vec![first];
                batch.extend(receiver.try_iter());
                let batch = coalesce_live_snapshots(batch);
                let mut dirty = false;

                for input in batch {
                    let closed_timestamp = newly_finalized_live_bar(&input, &bars);
                    let input_dirty = apply_input(
                        input,
                        &mut bars,
                        &mut status,
                        &mut history_error,
                        &mut requests,
                        &feed_key,
                        &logger,
                    );
                    if input_dirty && let Some(timestamp) = closed_timestamp {
                        let _ = bar_close_tx.send(timestamp);
                    }
                    dirty |= input_dirty;
                }

                history_limit = requested_history_limit(&requests);
                let current_count = u64::try_from(bars.len()).unwrap_or(u64::MAX);
                if history_limit > previous_history_limit && current_count < history_limit {
                    let _ = network_tx.send(NetworkCommand::FetchHistory {
                        feed_id,
                        history_limit,
                    });
                }
                let live_requested = requests.iter().any(|request| request.live);
                if live_requested != previous_live_request {
                    let _ = network_tx.send(NetworkCommand::SetLiveSubscription {
                        feed_id,
                        enabled: live_requested,
                    });
                }

                if dirty {
                    generation = generation.wrapping_add(1);
                    let snapshot = Arc::new(ChartSnapshot {
                        generation,
                        status: status.clone(),
                        history_error: history_error.clone(),
                        bars: bars
                            .values()
                            .map(|bar| snapshot_bar(&bar.candle, &bar.exact, bar.is_final))
                            .collect::<Vec<_>>()
                            .into(),
                    });
                    snapshot_tx.send_replace(snapshot);
                    let _ = indicator_update_tx.try_send(());
                    if active_feed_id.load(Ordering::Relaxed) == feed_id {
                        egui_ctx.request_repaint();
                    }
                }
            }
        })
        .expect("failed to start chart calculation worker")
}

fn newly_finalized_live_bar(
    input: &CalculationInput,
    bars: &BTreeMap<u64, StoredBar>,
) -> Option<u64> {
    let CalculationInput::Live(payload) = input else {
        return None;
    };
    let event: Value = serde_json::from_str(payload).ok()?;
    if event.get("type").and_then(Value::as_str) != Some("candle") {
        return None;
    }
    let data = event.get("data")?;
    let (candle, _) = parse_candle(data)?;
    if candle_is_closed(data)
        && bars
            .get(&candle.timestamp_ms)
            .is_none_or(|bar| !bar.is_final)
    {
        Some(candle.timestamp_ms)
    } else {
        None
    }
}

fn coalesce_live_snapshots(inputs: Vec<CalculationInput>) -> Vec<CalculationInput> {
    let mut passthrough = Vec::new();
    let mut latest_by_timestamp = BTreeMap::<u64, (bool, String)>::new();

    for input in inputs {
        let CalculationInput::Live(payload) = input else {
            passthrough.push(input);
            continue;
        };
        let Some((timestamp, is_final)) = live_candle_index(&payload) else {
            passthrough.push(CalculationInput::Live(payload));
            continue;
        };
        let replace = latest_by_timestamp
            .get(&timestamp)
            .is_none_or(|(current_final, _)| !*current_final || is_final);
        if replace {
            latest_by_timestamp.insert(timestamp, (is_final, payload));
        }
    }

    passthrough.extend(
        latest_by_timestamp
            .into_values()
            .map(|(_, payload)| CalculationInput::Live(payload)),
    );
    passthrough
}

fn live_candle_index(payload: &str) -> Option<(u64, bool)> {
    let event: Value = serde_json::from_str(payload).ok()?;
    let event_type = event.get("type").and_then(Value::as_str)?;
    if !matches!(event_type, "snapshot" | "candle") {
        return None;
    }
    let data = event.get("data")?;
    let (candle, _) = parse_candle(data)?;
    Some((candle.timestamp_ms, candle_is_closed(data)))
}

fn apply_input(
    input: CalculationInput,
    bars: &mut BTreeMap<u64, StoredBar>,
    status: &mut FeedStatus,
    history_error: &mut Option<String>,
    requests: &mut Vec<ChartDataRequest>,
    feed_key: &FeedKey,
    logger: &AppLogger,
) -> bool {
    match input {
        CalculationInput::Status(next_status) => {
            *status = next_status;
            true
        }
        CalculationInput::History(Err(error)) => {
            *history_error = Some(error);
            true
        }
        CalculationInput::History(Ok(bytes)) => {
            let response: Value = match serde_json::from_slice(&bytes) {
                Ok(response) => response,
                Err(error) => {
                    let message = format!("JSON de history inválido: {error}");
                    logger.error(Some(feed_label(feed_key)), message.clone());
                    *history_error = Some(message);
                    return true;
                }
            };
            if let Some(message) = response.get("error").and_then(Value::as_str) {
                logger.error(Some(feed_label(feed_key)), message);
                *history_error = Some(message.to_owned());
                return true;
            }
            let Some(candles) = response.get("candles").and_then(Value::as_array) else {
                let message = "La respuesta de history no contiene candles".to_owned();
                logger.error(Some(feed_label(feed_key)), message.clone());
                *history_error = Some(message);
                return true;
            };

            *history_error = None;
            let received = candles.len();
            let mut parsed = 0;
            for payload in candles {
                if let Some((candle, exact)) = parse_candle(payload) {
                    upsert_bar(bars, candle, exact, candle_is_closed(payload), false);
                    parsed += 1;
                }
            }
            logger.info(
                Some(feed_label(feed_key)),
                format!(
                    "History OHLCV procesado: {parsed}/{received} velas válidas ({} almacenadas)",
                    bars.len()
                ),
            );
            true
        }
        CalculationInput::ChartRequests(updated_requests) => {
            *requests = updated_requests;
            true
        }
        CalculationInput::Live(payload) => {
            let event: Value = match serde_json::from_str(&payload) {
                Ok(event) => event,
                Err(error) => {
                    *status = FeedStatus::Error(format!("Mensaje live inválido: {error}"));
                    return true;
                }
            };
            let event_type = event
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if event_type == "error" {
                *status = FeedStatus::Error(
                    event
                        .get("error")
                        .or_else(|| event.get("message"))
                        .and_then(Value::as_str)
                        .unwrap_or("Error en el WebSocket del feed")
                        .to_owned(),
                );
                return true;
            }
            if !matches!(event_type, "snapshot" | "candle") {
                return false;
            }
            let Some((candle, exact)) = event.get("data").and_then(parse_candle) else {
                return false;
            };
            upsert_bar(bars, candle, exact, candle_is_closed(&event["data"]), true)
        }
    }
}

fn feed_label(key: &FeedKey) -> String {
    format!("{}/{}/{}", key.source, key.symbol, key.timeframe)
}

fn requested_history_limit(requests: &[ChartDataRequest]) -> u64 {
    requests
        .iter()
        .map(|request| request.history_limit)
        .max()
        .unwrap_or(DEFAULT_HISTORY_LIMIT)
        .clamp(1, MAX_HISTORY_LIMIT)
}

fn parse_candle(value: &Value) -> Option<(Candle, ExactOhlcv)> {
    let timestamp_ms = value_as_u64(value.get("open_time")?)?;
    let candle = Candle {
        timestamp_ms,
        open: value_as_f64(value.get("open")?)?,
        high: value_as_f64(value.get("high")?)?,
        low: value_as_f64(value.get("low")?)?,
        close: value_as_f64(value.get("close")?)?,
        volume: value_as_f64(value.get("volume")?)?,
    };
    if ![
        candle.open,
        candle.high,
        candle.low,
        candle.close,
        candle.volume,
    ]
    .iter()
    .all(|number| number.is_finite() && *number >= 0.0)
        || candle.high < candle.low
        || candle.high < candle.open.max(candle.close)
        || candle.low > candle.open.min(candle.close)
    {
        return None;
    }
    let exact = ExactOhlcv {
        open: value_as_exact_decimal(value.get("open")?)?,
        high: value_as_exact_decimal(value.get("high")?)?,
        low: value_as_exact_decimal(value.get("low")?)?,
        close: value_as_exact_decimal(value.get("close")?)?,
        volume: value_as_exact_decimal(value.get("volume")?)?,
    };
    Some((candle, exact))
}

fn candle_is_closed(value: &Value) -> bool {
    value
        .get("is_closed")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn snapshot_bar(candle: &Candle, exact: &ExactOhlcv, is_final: bool) -> BarSnapshot {
    BarSnapshot {
        timestamp_ms: candle.timestamp_ms,
        candle: *candle,
        exact: exact.clone(),
        is_final,
    }
}

fn upsert_bar(
    bars: &mut BTreeMap<u64, StoredBar>,
    candle: Candle,
    exact: ExactOhlcv,
    is_final: bool,
    is_live: bool,
) -> bool {
    let timestamp = candle.timestamp_ms;
    if let Some(current) = bars.get(&timestamp) {
        if current.is_final && !is_final {
            return false;
        }
        if current.is_live && !is_live && !is_final {
            return false;
        }
        if current.candle == candle
            && current.exact == exact
            && current.is_final == is_final
            && current.is_live == is_live
        {
            return false;
        }
    }
    bars.insert(
        timestamp,
        StoredBar {
            candle,
            exact,
            is_final,
            is_live,
        },
    );
    true
}

fn value_as_exact_decimal(value: &Value) -> Option<String> {
    let raw = match value {
        Value::Number(number) => number.to_string(),
        Value::String(number) => number.clone(),
        _ => return None,
    };
    expand_decimal_notation(&raw)
}

fn expand_decimal_notation(value: &str) -> Option<String> {
    let (mantissa, exponent) = match value.find(['e', 'E']) {
        Some(index) => (&value[..index], value[index + 1..].parse::<i32>().ok()?),
        None => (value, 0),
    };
    let (sign, mantissa) = match mantissa.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", mantissa.strip_prefix('+').unwrap_or(mantissa)),
    };
    let (integer, fraction) = match mantissa.split_once('.') {
        Some((integer, fraction)) => (integer, fraction),
        None => (mantissa, ""),
    };
    if integer.is_empty()
        || !integer.bytes().all(|byte| byte.is_ascii_digit())
        || !fraction.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let digits = format!("{integer}{fraction}");
    let point = i32::try_from(integer.len()).ok()?.checked_add(exponent)?;
    let expanded = if point <= 0 {
        format!("0.{}{digits}", "0".repeat(usize::try_from(-point).ok()?))
    } else if usize::try_from(point).ok()? >= digits.len() {
        format!(
            "{digits}{}",
            "0".repeat(usize::try_from(point).ok()?.saturating_sub(digits.len()))
        )
    } else {
        let point = usize::try_from(point).ok()?;
        format!("{}.{}", &digits[..point], &digits[point..])
    };
    Some(format!("{sign}{expanded}"))
}

pub fn format_exact_decimal(value: &str) -> String {
    expand_decimal_notation(value).unwrap_or_else(|| value.to_owned())
}

pub fn format_numeric_price(value: f64) -> String {
    let mut formatted = format_exact_decimal(&value.to_string());
    if let Some(decimal_point) = formatted.find('.') {
        while formatted.ends_with('0') {
            formatted.pop();
        }
        if formatted.len() == decimal_point + 1 {
            formatted.pop();
        }
    }
    formatted
}

fn value_as_u64(value: &Value) -> Option<u64> {
    match value {
        Value::Number(number) => number.as_u64(),
        Value::String(string) => string.parse().ok(),
        _ => None,
    }
}

fn value_as_f64(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        Value::String(string) => string.parse().ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use bytes::Bytes;
    use eframe::egui;
    use serde_json::json;

    use crate::app_log::AppLogger;

    use super::{
        BarSnapshot, CalculationInput, Candle, ChartDataRequest, ExactOhlcv, FeedKey, FeedStatus,
        apply_input, coalesce_live_snapshots, parse_candle, upsert_bar,
    };

    fn candle(open_time: u64, close: f64, is_closed: bool) -> serde_json::Value {
        json!({
            "open_time": open_time,
            "close_time": open_time + 59_999,
            "open": close - 1.0,
            "high": close + 1.0,
            "low": close - 2.0,
            "close": close,
            "volume": 12.5,
            "is_closed": is_closed,
        })
    }

    fn exact(candle: Candle) -> ExactOhlcv {
        ExactOhlcv::from_candle(candle)
    }

    #[test]
    fn parses_feed_ohlcv_numbers_and_numeric_strings() {
        let payload = json!({
            "open_time": "60000",
            "open": "100.5",
            "high": 103.0,
            "low": "99.5",
            "close": 102.0,
            "volume": "12.75",
        });
        let (parsed, exact) = parse_candle(&payload).unwrap();
        assert_eq!(parsed.timestamp_ms, 60_000);
        assert_eq!(
            (
                parsed.open,
                parsed.high,
                parsed.low,
                parsed.close,
                parsed.volume
            ),
            (100.5, 103.0, 99.5, 102.0, 12.75)
        );
        assert_eq!(exact.open, "100.5");
        assert_eq!(exact.close, "102.0");
        assert_eq!(exact.volume, "12.75");
    }

    #[test]
    fn preserves_every_decimal_digit_and_trailing_zero_from_the_api() {
        let payload = json!({
            "open_time": 60_000,
            "open": "0.0000026200",
            "high": "0.0000026400",
            "low": "0.0000026100",
            "close": "0.0000026300",
            "volume": "12.3400",
        });
        let (candle, exact) = parse_candle(&payload).unwrap();

        assert_eq!(candle.close, 0.00000263);
        assert_eq!(exact.close, "0.0000026300");
        assert_eq!(exact.volume, "12.3400");
    }

    #[test]
    fn accepts_flat_low_price_ohlcv_from_adabtc() {
        let payload = json!({
            "open_time": 1_796_322_660_000_u64,
            "open": "0.00000243",
            "high": "0.00000243",
            "low": "0.00000243",
            "close": "0.00000243",
            "volume": "0.00000000",
            "is_closed": true,
        });

        let (candle, exact) = parse_candle(&payload).unwrap();

        assert_eq!(candle.close, 0.00000243);
        assert_eq!(candle.volume, 0.0);
        assert_eq!(exact.close, "0.00000243");
        assert_eq!(exact.volume, "0.00000000");
    }

    #[test]
    fn preserves_lexical_precision_of_json_numbers() {
        let payload: serde_json::Value = serde_json::from_str(
            r#"{"open_time":60000,"open":0.0000026200,"high":0.0000026400,"low":0.0000026100,"close":0.0000026300,"volume":12.3400}"#,
        )
        .unwrap();
        let (_, exact) = parse_candle(&payload).unwrap();

        assert_eq!(exact.close, "0.0000026300");
        assert_eq!(exact.volume, "12.3400");
    }

    #[test]
    fn expands_scientific_notation_without_rounding_or_dropping_zeros() {
        assert_eq!(
            super::expand_decimal_notation("2.6300e-6").as_deref(),
            Some("0.0000026300")
        );
        assert_eq!(
            super::expand_decimal_notation("1.2300e+3").as_deref(),
            Some("1230.0")
        );
    }

    #[test]
    fn rejects_invalid_ohlcv_ranges_and_non_finite_values() {
        let mut payload = candle(0, 100.0, true);
        payload["high"] = json!(99.0);
        assert!(parse_candle(&payload).is_none());
        payload["high"] = json!(f64::INFINITY);
        assert!(parse_candle(&payload).is_none());
    }

    #[test]
    fn live_updates_replace_open_candles_but_closed_candles_are_not_reopened() {
        let mut bars = BTreeMap::new();
        let open = Candle {
            timestamp_ms: 60_000,
            open: 100.0,
            high: 102.0,
            low: 99.0,
            close: 101.0,
            volume: 5.0,
        };
        let update = Candle {
            close: 101.5,
            volume: 7.0,
            ..open
        };
        assert!(upsert_bar(&mut bars, open, exact(open), false, true));
        assert!(upsert_bar(&mut bars, update, exact(update), false, true));
        assert!(upsert_bar(&mut bars, update, exact(update), true, true));
        assert!(!upsert_bar(&mut bars, open, exact(open), false, true));
        let stored = bars.get(&60_000).unwrap();
        assert_eq!(stored.candle.close, 101.5);
        assert!(stored.is_final);
    }

    #[test]
    fn finalized_history_reconciles_an_open_live_candle() {
        let mut bars = BTreeMap::new();
        let open = Candle {
            timestamp_ms: 60_000,
            open: 100.0,
            high: 102.0,
            low: 99.0,
            close: 101.0,
            volume: 5.0,
        };
        let final_candle = Candle {
            close: 101.5,
            volume: 7.0,
            ..open
        };
        assert!(upsert_bar(&mut bars, open, exact(open), false, true));
        assert!(upsert_bar(
            &mut bars,
            final_candle,
            exact(final_candle),
            true,
            false
        ));
        assert!(bars[&60_000].is_final);
        assert!(!bars[&60_000].is_live);
    }

    #[test]
    fn feed_live_envelope_is_reconciled_with_ohlcv_history() {
        let event = json!({
            "type": "candle",
            "symbol": "BTCUSDT",
            "source": "binance",
            "timeframe": "1m",
            "data": candle(60_000, 101.0, false),
        });
        let coalesced =
            coalesce_live_snapshots(vec![super::CalculationInput::Live(event.to_string())]);
        assert_eq!(coalesced.len(), 1);
        let super::CalculationInput::Live(payload) = &coalesced[0] else {
            panic!("expected a live update");
        };
        let event: serde_json::Value = serde_json::from_str(payload).unwrap();
        let (parsed, exact) = parse_candle(&event["data"]).unwrap();
        assert_eq!(parsed.timestamp_ms, 60_000);
        assert_eq!(parsed.volume, 12.5);
        assert_eq!(exact.close, "101.0");
    }

    #[test]
    fn consumes_the_feed_history_and_live_response_shapes() {
        let feed_key = FeedKey {
            source: "binance".to_owned(),
            symbol: "BTCUSDT".to_owned(),
            timeframe: "1m".to_owned(),
            provider_id: None,
            network: None,
            pool_address: None,
            symbol_metadata: None,
        };
        let logger = AppLogger::new(egui::Context::default());
        let mut bars = BTreeMap::new();
        let mut status = FeedStatus::Loading;
        let mut history_error = None;
        let mut requests = vec![ChartDataRequest {
            history_limit: 10,
            live: true,
        }];
        let history = json!({
            "symbol": "BTCUSDT",
            "source": "binance",
            "timeframe": "1m",
            "count": 1,
            "candles": [candle(60_000, 101.0, false)],
        });

        assert!(apply_input(
            CalculationInput::History(Ok(Bytes::from(history.to_string()))),
            &mut bars,
            &mut status,
            &mut history_error,
            &mut requests,
            &feed_key,
            &logger,
        ));
        let update = json!({
            "type": "candle",
            "symbol": "BTCUSDT",
            "source": "binance",
            "timeframe": "1m",
            "data": candle(60_000, 102.0, true),
        });
        assert!(apply_input(
            CalculationInput::Live(update.to_string()),
            &mut bars,
            &mut status,
            &mut history_error,
            &mut requests,
            &feed_key,
            &logger,
        ));

        assert_eq!(bars.len(), 1);
        assert_eq!(bars[&60_000].candle.close, 102.0);
        assert!(bars[&60_000].is_final);
        assert!(bars[&60_000].is_live);
        assert!(history_error.is_none());
    }

    #[test]
    fn snapshots_publish_ordered_ohlcv_and_finality_only() {
        let candle = Candle {
            timestamp_ms: 1,
            open: 1.0,
            high: 2.0,
            low: 0.5,
            close: 1.5,
            volume: 10.0,
        };
        let bar = BarSnapshot {
            timestamp_ms: candle.timestamp_ms,
            candle,
            exact: ExactOhlcv {
                open: "1.0".to_owned(),
                high: "2.0".to_owned(),
                low: "0.5".to_owned(),
                close: "1.5".to_owned(),
                volume: "10.0".to_owned(),
            },
            is_final: false,
        };
        assert_eq!(bar.candle.volume, 10.0);
        assert!(!bar.is_final);
    }
}
