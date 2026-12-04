use crate::{
    config::Config,
    model::{
        Candle, SUPPORTED_TIMEFRAMES, aggregate, bucket_start, shift_buckets, validate_timeframe,
    },
    sources::{self, CandleSource},
};
use axum::{
    Json, Router,
    extract::{
        Query, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};
use tokio::sync::Mutex;
use tracing::{error, info, warn};

static NEXT_REQUEST_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone)]
pub struct AppState {
    pub config: Config,
    started_at: Instant,
    sources: Arc<Mutex<BTreeMap<String, Arc<dyn CandleSource>>>>,
}

impl AppState {
    fn new(config: Config) -> Self {
        Self {
            config,
            started_at: Instant::now(),
            sources: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }

    async fn source(&self, source_name: &str) -> anyhow::Result<Arc<dyn CandleSource>> {
        let cache_key = source_name.to_string();
        let mut sources = self.sources.lock().await;
        if let Some(source) = sources.get(&cache_key) {
            return Ok(source.clone());
        }
        let source = sources::create(&self.config, source_name)?;
        sources.insert(cache_key, source.clone());
        Ok(source)
    }
}

#[derive(Debug, Deserialize)]
struct MarketQuery {
    #[serde(default)]
    symbol: String,
    #[serde(default)]
    timeframe: String,
    limit: Option<String>,
    source: Option<String>,
    symbol_metadata: Option<String>,
}

#[derive(Debug)]
struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    fn bad_request(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: message.into(),
        }
    }

    fn unavailable(error: impl std::fmt::Display) -> Self {
        Self {
            status: StatusCode::SERVICE_UNAVAILABLE,
            message: error.to_string(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "error": self.message }))).into_response()
    }
}

fn log_request_received(request_id: u64, route: &str, query: &MarketQuery) {
    let metadata = query
        .symbol_metadata
        .as_deref()
        .and_then(|payload| serde_json::from_str::<Value>(payload).ok());
    let metadata_valid = query.symbol_metadata.is_some() && metadata.is_some();
    let metadata_fields = metadata.as_ref().map(json_field_paths).unwrap_or_default();
    let source_data_present = metadata
        .as_ref()
        .and_then(|payload| payload.get("source_data"))
        .is_some_and(|payload| !payload.is_null());

    info!(
        request_id,
        route,
        source = query.source.as_deref().unwrap_or("binance"),
        source_present = query.source.is_some(),
        symbol = %query.symbol,
        symbol_present = !query.symbol.trim().is_empty(),
        timeframe = %query.timeframe,
        timeframe_present = !query.timeframe.trim().is_empty(),
        limit = query.limit.as_deref().unwrap_or("<default>"),
        symbol_metadata_present = query.symbol_metadata.is_some(),
        symbol_metadata_bytes = query.symbol_metadata.as_ref().map_or(0, String::len),
        symbol_metadata_valid = metadata_valid,
        source_data_present,
        symbol_metadata_fields = ?metadata_fields,
        "market request received"
    );
}

fn json_field_paths(value: &Value) -> Vec<String> {
    fn collect(value: &Value, prefix: &str, fields: &mut BTreeSet<String>) {
        if fields.len() >= 128 {
            return;
        }
        match value {
            Value::Object(object) => {
                for (key, value) in object {
                    if fields.len() >= 128 {
                        break;
                    }
                    let path = if prefix.is_empty() {
                        key.clone()
                    } else {
                        format!("{prefix}.{key}")
                    };
                    fields.insert(path.clone());
                    collect(value, &path, fields);
                }
            }
            Value::Array(values) => {
                for value in values.iter().take(3) {
                    collect(value, prefix, fields);
                }
            }
            _ => {}
        }
    }

    let mut fields = BTreeSet::new();
    collect(value, "", &mut fields);
    fields.into_iter().collect()
}

fn log_request_failure(request_id: u64, route: &str, started_at: Instant, error: &ApiError) {
    let duration_ms = started_at.elapsed().as_millis() as u64;
    if error.status.is_server_error() {
        error!(
            request_id,
            route,
            status = error.status.as_u16(),
            duration_ms,
            error = %error.message,
            "market request failed"
        );
    } else {
        warn!(
            request_id,
            route,
            status = error.status.as_u16(),
            duration_ms,
            error = %error.message,
            "market request rejected"
        );
    }
}

pub fn router(config: Config) -> Router {
    let state = AppState::new(config);
    Router::new()
        .route("/live/market/klines", get(history_handler))
        .route("/live/market/ws", get(websocket_handler))
        .route("/live/market/health", get(health_handler))
        .route("/live/market/status", get(status_handler))
        .route("/health", get(health_handler))
        .route("/status", get(status_handler))
        .route("/livez", get(livez_handler))
        .route("/readyz", get(readyz_handler))
        .with_state(state)
}

async fn history_handler(
    State(state): State<AppState>,
    Query(query): Query<MarketQuery>,
) -> Result<Json<Value>, ApiError> {
    let request_id = NEXT_REQUEST_ID.fetch_add(1, Ordering::Relaxed);
    let started_at = Instant::now();
    const ROUTE: &str = "/live/market/klines";
    log_request_received(request_id, ROUTE, &query);

    let result = async {
        let (source_name, symbol, timeframe, limit) = validate_query(&query, true)?;
        info!(
            request_id,
            source = %source_name,
            symbol = %symbol,
            timeframe = %timeframe,
            limit,
            "market request validated"
        );
        let source = state
            .source(&source_name)
            .await
            .map_err(ApiError::unavailable)?;
        info!(
            request_id,
            source = %source_name,
            symbol = %symbol,
            "market source ready; fetching history"
        );
        let candles = load_history(
            source.as_ref(),
            &symbol,
            &timeframe,
            limit,
            chrono::Utc::now().timestamp_millis(),
        )
        .await
        .map_err(ApiError::unavailable)?;

        Ok::<_, ApiError>(Json(json!({
            "symbol": symbol,
            "source": source_name,
            "timeframe": timeframe,
            "limit": limit,
            "count": candles.len(),
            "candles": candles,
        })))
    }
    .await;

    match result {
        Ok(Json(payload)) => {
            info!(
                request_id,
                route = ROUTE,
                status = StatusCode::OK.as_u16(),
                duration_ms = started_at.elapsed().as_millis() as u64,
                candle_count = payload["count"].as_u64().unwrap_or_default(),
                "market request completed"
            );
            Ok(Json(payload))
        }
        Err(error) => {
            log_request_failure(request_id, ROUTE, started_at, &error);
            Err(error)
        }
    }
}

async fn websocket_handler(
    State(state): State<AppState>,
    Query(query): Query<MarketQuery>,
    upgrade: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let request_id = NEXT_REQUEST_ID.fetch_add(1, Ordering::Relaxed);
    let started_at = Instant::now();
    const ROUTE: &str = "/live/market/ws";
    log_request_received(request_id, ROUTE, &query);

    let (source_name, symbol, timeframe, _) = match validate_query(&query, false) {
        Ok(validated) => validated,
        Err(error) => {
            log_request_failure(request_id, ROUTE, started_at, &error);
            return Err(error);
        }
    };
    info!(
        request_id,
        source = %source_name,
        symbol = %symbol,
        timeframe = %timeframe,
        "market WebSocket request validated"
    );
    let source = match state.source(&source_name).await {
        Ok(source) => source,
        Err(error) => {
            let error = ApiError::unavailable(error);
            log_request_failure(request_id, ROUTE, started_at, &error);
            return Err(error);
        }
    };
    info!(
        request_id,
        route = ROUTE,
        status = StatusCode::SWITCHING_PROTOCOLS.as_u16(),
        source = %source_name,
        symbol = %symbol,
        timeframe = %timeframe,
        "market WebSocket upgrade accepted"
    );
    Ok(upgrade.on_upgrade(move |socket| {
        handle_websocket(
            socket,
            source,
            source_name,
            symbol,
            timeframe,
            request_id,
            started_at,
        )
    }))
}

async fn load_history(
    source: &dyn CandleSource,
    symbol: &str,
    timeframe: &str,
    limit: usize,
    now_ms: i64,
) -> anyhow::Result<Vec<Candle>> {
    let latest_bucket = bucket_start(now_ms, timeframe).map_err(anyhow::Error::msg)?;
    let first_bucket =
        shift_buckets(latest_bucket, timeframe, (limit - 1) as u64).map_err(anyhow::Error::msg)?;
    if let Some(native_candles) =
        source.fetch_native_timeframe_candles(symbol, timeframe, first_bucket, now_ms)
    {
        let mut candles = native_candles.await?;
        candles.retain(|candle| candle.open_time >= first_bucket && candle.open_time <= now_ms);
        candles.sort_by_key(|candle| candle.open_time);
        candles.dedup_by_key(|candle| candle.open_time);
        if candles.len() > limit {
            candles.drain(..candles.len() - limit);
        }
        return Ok(candles);
    }
    let mut source_candles = source
        .fetch_candles(symbol, timeframe, first_bucket, now_ms)
        .await?;
    source_candles.retain(|candle| candle.open_time >= first_bucket && candle.open_time <= now_ms);
    Ok(resample_history(source_candles, timeframe, limit, now_ms)?)
}

fn resample_history(
    mut source_candles: Vec<Candle>,
    timeframe: &str,
    limit: usize,
    now_ms: i64,
) -> anyhow::Result<Vec<Candle>> {
    source_candles.sort_by_key(|candle| candle.open_time);
    source_candles.dedup_by_key(|candle| candle.open_time);
    let mut buckets = BTreeMap::<i64, Vec<Candle>>::new();
    for candle in source_candles {
        let start = bucket_start(candle.open_time, timeframe).map_err(anyhow::Error::msg)?;
        buckets.entry(start).or_default().push(candle);
    }
    let mut candles = buckets
        .values()
        .map(|bucket| aggregate(bucket, timeframe, now_ms).map_err(anyhow::Error::msg))
        .collect::<Result<Vec<_>, _>>()?;
    if candles.len() > limit {
        candles.drain(..candles.len() - limit);
    }
    Ok(candles)
}

async fn handle_websocket(
    mut socket: WebSocket,
    source: Arc<dyn CandleSource>,
    source_name: String,
    symbol: String,
    timeframe: String,
    request_id: u64,
    started_at: Instant,
) {
    info!(
        request_id,
        route = "/live/market/ws",
        source = %source_name,
        symbol = %symbol,
        timeframe = %timeframe,
        phase = "initial_fetch",
        "market WebSocket processing started"
    );
    let now_ms = chrono::Utc::now().timestamp_millis();
    let current_bucket = match bucket_start(now_ms, &timeframe) {
        Ok(bucket) => bucket,
        Err(error) => {
            error!(
                request_id,
                route = "/live/market/ws",
                phase = "timeframe_bucket",
                error = %error,
                duration_ms = started_at.elapsed().as_millis() as u64,
                "market WebSocket request failed"
            );
            let _ = send_json(
                &mut socket,
                &json!({ "type": "error", "source": source_name, "symbol": symbol, "error": error }),
            )
            .await;
            return;
        }
    };
    let mut current_source_candles = match source
        .fetch_candles(&symbol, &timeframe, current_bucket, now_ms)
        .await
    {
        Ok(candles) => {
            let candles = candles
                .into_iter()
                .filter(|candle| bucket_start(candle.open_time, &timeframe) == Ok(current_bucket))
                .collect::<Vec<_>>();
            info!(
                request_id,
                route = "/live/market/ws",
                phase = "initial_fetch",
                status = "completed",
                candle_count = candles.len(),
                "market WebSocket upstream request completed"
            );
            candles
        }
        Err(error) => {
            error!(
                request_id,
                route = "/live/market/ws",
                phase = "initial_fetch",
                status = "failed",
                error = %error,
                duration_ms = started_at.elapsed().as_millis() as u64,
                "market WebSocket upstream request failed"
            );
            let _ = send_json(
                &mut socket,
                &json!({
                    "type": "error",
                    "source": source_name,
                    "symbol": symbol,
                    "error": error.to_string(),
                }),
            )
            .await;
            return;
        }
    };
    current_source_candles.sort_by_key(|candle| candle.open_time);
    let initial = current_source_candles
        .last()
        .and_then(|_| aggregate(&current_source_candles, &timeframe, now_ms).ok());
    if send_json(
        &mut socket,
        &json!({
            "type": "snapshot",
            "symbol": symbol,
            "source": source_name,
            "timeframe": timeframe,
            "data": initial,
        }),
    )
    .await
    .is_err()
    {
        warn!(
            request_id,
            route = "/live/market/ws",
            phase = "initial_snapshot",
            status = "send_failed",
            duration_ms = started_at.elapsed().as_millis() as u64,
            "market WebSocket request ended before sending the initial snapshot"
        );
        return;
    }
    info!(
        request_id,
        route = "/live/market/ws",
        phase = "initial_snapshot",
        status = "sent",
        "market WebSocket initial snapshot sent"
    );

    let mut updates = match source.subscribe(&symbol, &timeframe).await {
        Ok(updates) => {
            info!(
                request_id,
                route = "/live/market/ws",
                phase = "subscribe",
                status = "completed",
                "market WebSocket subscribed to source updates"
            );
            updates
        }
        Err(error) => {
            error!(
                request_id,
                route = "/live/market/ws",
                phase = "subscribe",
                status = "failed",
                error = %error,
                duration_ms = started_at.elapsed().as_millis() as u64,
                "market WebSocket source subscription failed"
            );
            let _ = send_json(
                &mut socket,
                &json!({
                    "type": "error",
                    "source": source_name,
                    "symbol": symbol,
                    "error": error.to_string(),
                }),
            )
            .await;
            return;
        }
    };

    let mut current_bucket = current_bucket;
    let outcome: &str;
    loop {
        tokio::select! {
            update = updates.next() => {
                match update {
                    Some(Ok(candle)) => {
                        let bucket = match bucket_start(candle.open_time, &timeframe) {
                            Ok(bucket) => bucket,
                            Err(error) => {
                                warn!(request_id, %error, "could not calculate market update bucket");
                                continue;
                            }
                        };
                        if bucket < current_bucket {
                            continue;
                        }
                        if bucket > current_bucket {
                            current_bucket = bucket;
                            current_source_candles.clear();
                        }
                        if let Some(existing) = current_source_candles
                            .iter_mut()
                            .find(|existing| existing.open_time == candle.open_time)
                        {
                            *existing = candle;
                        } else {
                            current_source_candles.push(candle);
                            current_source_candles.sort_by_key(|item| item.open_time);
                        }
                        match aggregate(
                            &current_source_candles,
                            &timeframe,
                            chrono::Utc::now().timestamp_millis(),
                        ) {
                            Ok(candle) => {
                                if send_json(
                                    &mut socket,
                                    &json!({
                                        "type": "candle",
                                        "symbol": symbol,
                                        "source": source_name,
                                        "timeframe": timeframe,
                                        "data": candle,
                                    }),
                                )
                                .await
                                .is_err()
                                {
                                    outcome = "websocket_send_failed";
                                    break;
                                }
                            }
                            Err(error) => warn!(request_id, %error, "could not resample direct market update"),
                        }
                    }
                    Some(Err(error)) => {
                        error!(
                            request_id,
                            route = "/live/market/ws",
                            phase = "source_updates",
                            status = "failed",
                            error = %error,
                            "market WebSocket source updates failed"
                        );
                        let _ = send_json(
                            &mut socket,
                            &json!({
                                "type": "error",
                                "source": source_name,
                                "symbol": symbol,
                                "error": error.to_string(),
                            }),
                        )
                        .await;
                        outcome = "source_updates_failed";
                        break;
                    }
                    None => {
                        outcome = "source_updates_ended";
                        break;
                    },
                }
            }
            message = socket.recv() => {
                match message {
                    Some(Ok(Message::Ping(payload))) => {
                        if socket.send(Message::Pong(payload)).await.is_err() {
                            outcome = "websocket_send_failed";
                            break;
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => {
                        outcome = "client_disconnected";
                        break;
                    }
                    Some(Err(error)) => {
                        warn!(
                            request_id,
                            route = "/live/market/ws",
                            phase = "websocket",
                            status = "receive_failed",
                            error = %error,
                            "market WebSocket client connection ended with an error"
                        );
                        outcome = "websocket_receive_failed";
                        break;
                    }
                    Some(Ok(Message::Text(_))) | Some(Ok(Message::Binary(_))) => {
                        // This endpoint is server-push only. Ignore client data.
                    }
                    Some(Ok(Message::Pong(_))) => {}
                }
            }
        }
    }
    let duration_ms = started_at.elapsed().as_millis() as u64;
    if outcome == "client_disconnected" {
        info!(
            request_id,
            route = "/live/market/ws",
            status = "closed",
            outcome,
            duration_ms,
            "market WebSocket request completed"
        );
    } else {
        warn!(
            request_id,
            route = "/live/market/ws",
            status = "ended",
            outcome,
            duration_ms,
            "market WebSocket request ended"
        );
    }
}

async fn send_json(socket: &mut WebSocket, payload: &Value) -> Result<(), axum::Error> {
    socket.send(Message::Text(payload.to_string().into())).await
}

fn validate_query(
    query: &MarketQuery,
    include_limit: bool,
) -> Result<(String, String, String, usize), ApiError> {
    let source = query
        .source
        .as_deref()
        .unwrap_or("binance")
        .trim()
        .to_ascii_lowercase();
    if !matches!(
        source.as_str(),
        "binance" | "binance-futures" | "binance-spot" | "twelvedata"
    ) {
        return Err(ApiError::bad_request(
            "unsupported source; use binance-futures, binance-spot, or twelvedata",
        ));
    }
    let requested_symbol = query.symbol.trim();
    if requested_symbol.is_empty() {
        return Err(ApiError::bad_request(
            "missing required query attribute: symbol",
        ));
    }
    if query.timeframe.trim().is_empty() {
        return Err(ApiError::bad_request(
            "missing required query attribute: timeframe",
        ));
    }
    let symbol = requested_symbol.to_ascii_uppercase();
    if !(2..=30).contains(&symbol.chars().count())
        || !symbol
            .chars()
            .all(|character| character.is_alphanumeric() || matches!(character, '/' | '.' | '-'))
    {
        return Err(ApiError::bad_request(
            "symbol must contain 2-30 letters or digits, '/', '.' or '-'",
        ));
    }
    let timeframe = validate_timeframe(&query.timeframe)
        .map_err(ApiError::bad_request)?
        .to_string();
    let limit = if include_limit {
        validate_limit(query.limit.as_deref())?
    } else {
        1
    };
    Ok((source, symbol, timeframe, limit))
}

fn validate_limit(value: Option<&str>) -> Result<usize, ApiError> {
    const DEFAULT_LIMIT: usize = 500;
    const MAX_LIMIT: usize = 1500;
    let limit = match value {
        Some(value) => value
            .parse::<usize>()
            .map_err(|_| ApiError::bad_request("limit must be an integer"))?,
        None => DEFAULT_LIMIT,
    };
    if !(1..=MAX_LIMIT).contains(&limit) {
        return Err(ApiError::bad_request(format!(
            "limit must be between 1 and {MAX_LIMIT}"
        )));
    }
    Ok(limit)
}

async fn health_handler(State(state): State<AppState>) -> Response {
    status_response(state, true)
}

async fn status_handler(State(state): State<AppState>) -> Response {
    status_response(state, false)
}

fn status_response(state: AppState, concise: bool) -> Response {
    let mut payload = json!({
        "status": "healthy",
        "healthy": true,
        "checked_at": chrono::Utc::now().to_rfc3339(),
        "config": {
            "mode": "direct-source-api",
            "interval": "1m",
            "address": state.config.address,
            "supported_sources": [
                "binance",
                "binance-futures",
                "binance-spot",
                "twelvedata",
            ],
            "supported_timeframes": SUPPORTED_TIMEFRAMES,
        },
        "collector": {
            "status": "on-demand",
            "uptime_seconds": state.started_at.elapsed().as_secs_f64(),
        },
        "websocket": {
            "status": "on-demand",
            "connected": null,
        },
        "database": {
            "available": false,
            "mode": "not-used",
        },
    });
    if concise {
        payload.as_object_mut().map(|object| {
            object.retain(|key, _| {
                matches!(
                    key.as_str(),
                    "status" | "healthy" | "checked_at" | "config" | "websocket" | "database"
                )
            });
        });
    }
    (StatusCode::OK, Json(payload)).into_response()
}

async fn livez_handler() -> Json<Value> {
    Json(json!({ "status": "ok" }))
}

async fn readyz_handler() -> Json<Value> {
    Json(json!({ "status": "ready" }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::dec;

    #[test]
    fn request_payload_diagnostics_include_nested_source_fields() {
        let fields = json_field_paths(&json!({
            "rank": 4,
            "source_data": {
                "nested": {
                    "quote": {"value": "123.5"},
                    "items": [{"label": "BTCUSDT"}]
                }
            }
        }));

        assert!(fields.iter().any(|field| field == "rank"));
        assert!(
            fields
                .iter()
                .any(|field| field == "source_data.nested.quote.value")
        );
        assert!(
            fields
                .iter()
                .any(|field| field == "source_data.nested.items.label")
        );
    }

    fn candle(open_time: i64, open: i64, close: i64) -> Candle {
        Candle {
            open_time,
            close_time: open_time + 59_999,
            open: rust_decimal::Decimal::from(open),
            high: rust_decimal::Decimal::from(close.max(open) + 1),
            low: rust_decimal::Decimal::from(close.min(open) - 1),
            close: rust_decimal::Decimal::from(close),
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
    fn validates_dynamic_source_symbol_timeframe_and_limit() {
        let query = MarketQuery {
            symbol: "eur/usd".to_string(),
            timeframe: "5m".to_string(),
            limit: Some("12".to_string()),
            source: Some("TWELVEDATA".to_string()),
            symbol_metadata: None,
        };
        let (source, symbol, timeframe, limit) = validate_query(&query, true).unwrap();
        assert_eq!(source, "twelvedata");
        assert_eq!(symbol, "EUR/USD");
        assert_eq!(timeframe, "5m");
        assert_eq!(limit, 12);

        for source in ["binance-futures", "binance-spot"] {
            let query = MarketQuery {
                symbol: "btcusdt".to_string(),
                timeframe: "1m".to_string(),
                limit: Some("10".to_string()),
                source: Some(source.to_owned()),
                symbol_metadata: None,
            };
            let (validated_source, symbol, _, _) = validate_query(&query, true).unwrap();
            assert_eq!(validated_source, source);
            assert_eq!(symbol, "BTCUSDT");
        }

        let invalid = MarketQuery {
            source: Some("unknown".to_string()),
            ..query
        };
        assert!(validate_query(&invalid, true).is_err());
        assert!(validate_limit(Some("1501")).is_err());
    }

    #[test]
    fn preserves_official_binance_symbols_with_unicode_letters() {
        let official_symbol = "牛来USDT";
        let query = MarketQuery {
            symbol: official_symbol.to_string(),
            timeframe: "1m".to_string(),
            limit: Some("10".to_string()),
            source: Some("binance-futures".to_string()),
            symbol_metadata: None,
        };

        let (_, symbol, _, _) = validate_query(&query, true).unwrap();

        assert_eq!(symbol, official_symbol);
    }

    #[test]
    fn reports_missing_required_query_attributes() {
        let query = MarketQuery {
            symbol: String::new(),
            timeframe: "1m".to_string(),
            limit: Some("10".to_string()),
            source: Some("binance".to_string()),
            symbol_metadata: None,
        };
        let error = validate_query(&query, true).unwrap_err();
        assert!(error.message.contains("symbol"));

        let query = MarketQuery {
            symbol: "BTCUSDT".to_string(),
            timeframe: String::new(),
            ..query
        };
        let error = validate_query(&query, true).unwrap_err();
        assert!(error.message.contains("timeframe"));
    }

    #[test]
    fn resamples_direct_source_candles_chronologically() {
        let candles = (0..10)
            .map(|minute| candle(minute * 60_000, 100 + minute, 101 + minute))
            .collect::<Vec<_>>();
        let result = resample_history(candles, "5m", 2, 10 * 60_000).unwrap();
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].open_time, 0);
        assert_eq!(result[0].open, dec!(100.0));
        assert_eq!(result[0].close, dec!(105.0));
        assert_eq!(result[0].source_candles, 5);
        assert!(result[0].is_closed);
        assert_eq!(result[1].open_time, 5 * 60_000);
    }
}
