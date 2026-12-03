use crate::{
    config::{CoinGeckoPool, CoinGeckoTarget, Config},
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
use std::{collections::BTreeMap, sync::Arc, time::Instant};
use tokio::sync::Mutex;
use tracing::warn;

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

    async fn source(
        &self,
        source_name: &str,
        symbol: &str,
        coingecko_target: Option<CoinGeckoTarget>,
    ) -> anyhow::Result<Arc<dyn CandleSource>> {
        let cache_key = if source_name == "coingecko" {
            match coingecko_target.as_ref() {
                Some(CoinGeckoTarget::Pool(pool)) => format!(
                    "{source_name}:{symbol}:{}:{}",
                    pool.network, pool.pool_address
                ),
                Some(CoinGeckoTarget::CoinId(provider_id)) => {
                    format!("{source_name}:coin:{provider_id}")
                }
                None => format!("{source_name}:{symbol}"),
            }
        } else {
            source_name.to_string()
        };
        let mut sources = self.sources.lock().await;
        if let Some(source) = sources.get(&cache_key) {
            return Ok(source.clone());
        }
        let source =
            sources::create_with_target(&self.config, source_name, symbol, coingecko_target)?;
        sources.insert(cache_key, source.clone());
        Ok(source)
    }
}

#[derive(Debug, Deserialize)]
struct MarketQuery {
    symbol: String,
    timeframe: String,
    limit: Option<String>,
    source: Option<String>,
    network: Option<String>,
    pool_address: Option<String>,
    provider_id: Option<String>,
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

    fn not_found(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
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
    let (source_name, symbol, timeframe, limit, coingecko_target) = validate_query(&query, true)?;
    let source = state
        .source(&source_name, &symbol, coingecko_target)
        .await
        .map_err(source_configuration_error)?;
    let candles = load_history(
        source.as_ref(),
        &symbol,
        &timeframe,
        limit,
        chrono::Utc::now().timestamp_millis(),
    )
    .await
    .map_err(ApiError::unavailable)?;

    Ok(Json(json!({
        "symbol": symbol,
        "source": source_name,
        "timeframe": timeframe,
        "limit": limit,
        "count": candles.len(),
        "candles": candles,
    })))
}

async fn websocket_handler(
    State(state): State<AppState>,
    Query(query): Query<MarketQuery>,
    upgrade: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let (source_name, symbol, timeframe, _, coingecko_target) = validate_query(&query, false)?;
    let source = state
        .source(&source_name, &symbol, coingecko_target)
        .await
        .map_err(source_configuration_error)?;
    Ok(upgrade
        .on_upgrade(move |socket| handle_websocket(socket, source, source_name, symbol, timeframe)))
}

fn source_configuration_error(error: anyhow::Error) -> ApiError {
    let message = error.to_string();
    if message.contains("no CoinGecko pool is configured") {
        ApiError::not_found(message)
    } else {
        ApiError::unavailable(message)
    }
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
    let mut source_candles = source.fetch_candles(symbol, first_bucket, now_ms).await?;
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
) {
    let now_ms = chrono::Utc::now().timestamp_millis();
    let current_bucket = match bucket_start(now_ms, &timeframe) {
        Ok(bucket) => bucket,
        Err(error) => {
            let _ = send_json(
                &mut socket,
                &json!({ "type": "error", "source": source_name, "symbol": symbol, "error": error }),
            )
            .await;
            return;
        }
    };
    let mut current_source_candles =
        match source.fetch_candles(&symbol, current_bucket, now_ms).await {
            Ok(candles) => candles
                .into_iter()
                .filter(|candle| bucket_start(candle.open_time, &timeframe) == Ok(current_bucket))
                .collect::<Vec<_>>(),
            Err(error) => {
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
        return;
    }

    let mut updates = match source.subscribe(&symbol).await {
        Ok(updates) => updates,
        Err(error) => {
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
    loop {
        tokio::select! {
            update = updates.next() => {
                match update {
                    Some(Ok(candle)) => {
                        let bucket = match bucket_start(candle.open_time, &timeframe) {
                            Ok(bucket) => bucket,
                            Err(error) => {
                                warn!(%error, "could not calculate market update bucket");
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
                                    break;
                                }
                            }
                            Err(error) => warn!(%error, "could not resample direct market update"),
                        }
                    }
                    Some(Err(error)) => {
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
                        break;
                    }
                    None => break,
                }
            }
            message = socket.recv() => {
                match message {
                    Some(Ok(Message::Ping(payload))) => {
                        if socket.send(Message::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(Message::Text(_))) | Some(Ok(Message::Binary(_))) => {
                        // This endpoint is server-push only. Ignore client data.
                    }
                    Some(Ok(Message::Pong(_))) => {}
                }
            }
        }
    }
}

async fn send_json(socket: &mut WebSocket, payload: &Value) -> Result<(), axum::Error> {
    socket.send(Message::Text(payload.to_string().into())).await
}

fn validate_query(
    query: &MarketQuery,
    include_limit: bool,
) -> Result<(String, String, String, usize, Option<CoinGeckoTarget>), ApiError> {
    let source = query
        .source
        .as_deref()
        .unwrap_or("binance")
        .trim()
        .to_ascii_lowercase();
    if !matches!(source.as_str(), "binance" | "twelvedata" | "coingecko") {
        return Err(ApiError::bad_request(
            "unsupported source; use binance, twelvedata, or coingecko",
        ));
    }
    let requested_symbol = query.symbol.trim();
    let symbol = if source == "coingecko" {
        requested_symbol.to_owned()
    } else {
        requested_symbol.to_ascii_uppercase()
    };
    if !(2..=30).contains(&symbol.len())
        || !symbol.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(byte, b'/' | b'.' | b'-')
                || (source == "coingecko" && byte == b'_')
        })
    {
        let message = if source == "coingecko" {
            "CoinGecko symbol must contain 2-30 ASCII letters, digits, '/', '.', '-', or '_'"
        } else {
            "symbol must contain 2-30 ASCII letters, digits, '/', '.' or '-'"
        };
        return Err(ApiError::bad_request(message));
    }
    let timeframe = validate_timeframe(&query.timeframe)
        .map_err(ApiError::bad_request)?
        .to_string();
    let limit = if include_limit {
        validate_limit(query.limit.as_deref())?
    } else {
        1
    };
    let coingecko_target = validate_pool_query(query, &source)?;
    Ok((source, symbol, timeframe, limit, coingecko_target))
}

fn validate_pool_query(
    query: &MarketQuery,
    source: &str,
) -> Result<Option<CoinGeckoTarget>, ApiError> {
    let network = query
        .network
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let pool_address = query
        .pool_address
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let provider_id = query
        .provider_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());

    match (network, pool_address) {
        (None, None) => {
            let Some(provider_id) = provider_id else {
                return Ok(None);
            };
            if source != "coingecko" {
                return Err(ApiError::bad_request(
                    "provider_id is only valid for source=coingecko",
                ));
            }
            if !valid_coingecko_provider_id(provider_id) {
                return Err(ApiError::bad_request("invalid CoinGecko provider_id"));
            }
            Ok(Some(CoinGeckoTarget::CoinId(provider_id.to_owned())))
        }
        (Some(network), Some(pool_address)) => {
            if source != "coingecko" {
                return Err(ApiError::bad_request(
                    "network and pool_address are only valid for source=coingecko",
                ));
            }
            let network = network.to_ascii_lowercase();
            if network.len() > 64
                || !network.bytes().all(|byte| {
                    byte.is_ascii_lowercase()
                        || byte.is_ascii_digit()
                        || matches!(byte, b'-' | b'_')
                })
            {
                return Err(ApiError::bad_request("invalid CoinGecko network ID"));
            }
            if !(2..=128).contains(&pool_address.len())
                || !pool_address
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
            {
                return Err(ApiError::bad_request("invalid CoinGecko pool address"));
            }
            if provider_id.is_some_and(|id| !valid_coingecko_provider_id(id)) {
                return Err(ApiError::bad_request("invalid CoinGecko provider_id"));
            }
            Ok(Some(CoinGeckoTarget::Pool(CoinGeckoPool {
                network,
                pool_address: pool_address.to_owned(),
                provider_id: provider_id.map(str::to_owned),
            })))
        }
        _ => Err(ApiError::bad_request(
            "network and pool_address must be provided together",
        )),
    }
}

fn valid_coingecko_provider_id(provider_id: &str) -> bool {
    (1..=128).contains(&provider_id.len())
        && provider_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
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
            "supported_sources": ["binance", "twelvedata", "coingecko"],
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

    fn candle(open_time: i64, open: f64, close: f64) -> Candle {
        Candle {
            open_time,
            close_time: open_time + 59_999,
            open,
            high: close.max(open) + 1.0,
            low: close.min(open) - 1.0,
            close,
            volume: 2.0,
            quote_volume: 10.0,
            trades: 3,
            taker_buy_base: 1.0,
            taker_buy_quote: 5.0,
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
            network: None,
            pool_address: None,
            provider_id: None,
        };
        let (source, symbol, timeframe, limit, pool) = validate_query(&query, true).unwrap();
        assert_eq!(source, "twelvedata");
        assert_eq!(symbol, "EUR/USD");
        assert_eq!(timeframe, "5m");
        assert_eq!(limit, 12);
        assert!(pool.is_none());

        let invalid = MarketQuery {
            source: Some("unknown".to_string()),
            ..query
        };
        assert!(validate_query(&invalid, true).is_err());
        assert!(validate_limit(Some("1501")).is_err());
    }

    #[test]
    fn validates_and_uses_dynamic_coingecko_pool_metadata() {
        let query = MarketQuery {
            symbol: "FIGR_HELOC".to_string(),
            timeframe: "1m".to_string(),
            limit: Some("20".to_string()),
            source: Some("coingecko".to_string()),
            network: Some("polygon_pos".to_string()),
            pool_address: Some("0x1234".to_string()),
            provider_id: Some("wrapped-ether".to_string()),
        };
        let (_, symbol, _, _, target) = validate_query(&query, true).unwrap();
        assert_eq!(symbol, "FIGR_HELOC");
        let Some(CoinGeckoTarget::Pool(pool)) = target else {
            panic!("expected an on-chain CoinGecko pool target");
        };
        assert_eq!(pool.network, "polygon_pos");
        assert_eq!(pool.pool_address, "0x1234");
        assert_eq!(pool.provider_id.as_deref(), Some("wrapped-ether"));

        let incomplete = MarketQuery {
            pool_address: None,
            ..query
        };
        assert!(validate_query(&incomplete, true).is_err());
    }

    #[test]
    fn preserves_coingecko_symbol_case_and_rejects_underscores_for_other_sources() {
        let query = MarketQuery {
            symbol: "FiGr_HeLoC".to_string(),
            timeframe: "4h".to_string(),
            limit: Some("20".to_string()),
            source: Some("coingecko".to_string()),
            network: Some("polygon_pos".to_string()),
            pool_address: Some("0x1234".to_string()),
            provider_id: None,
        };
        let (_, symbol, _, _, _) = validate_query(&query, true).unwrap();
        assert_eq!(symbol, "FiGr_HeLoC");

        let non_coingecko_query = MarketQuery {
            source: Some("binance".to_string()),
            network: None,
            pool_address: None,
            ..query
        };
        assert!(validate_query(&non_coingecko_query, true).is_err());
    }

    #[test]
    fn uses_provider_id_as_a_coingecko_market_target_without_a_pool() {
        let query = MarketQuery {
            symbol: "FIGR_HELOC".to_string(),
            timeframe: "4h".to_string(),
            limit: Some("50".to_string()),
            source: Some("coingecko".to_string()),
            network: None,
            pool_address: None,
            provider_id: Some("figure-heloc".to_string()),
        };

        let (_, symbol, _, _, target) = validate_query(&query, true).unwrap();

        assert_eq!(symbol, "FIGR_HELOC");
        assert!(matches!(
            target,
            Some(CoinGeckoTarget::CoinId(provider_id)) if provider_id == "figure-heloc"
        ));
    }

    #[test]
    fn an_unmapped_coingecko_symbol_is_reported_as_not_found() {
        let error = source_configuration_error(anyhow::anyhow!(
            "no CoinGecko pool is configured for symbol \"ETH\""
        ));
        assert_eq!(error.status, StatusCode::NOT_FOUND);
        assert!(error.message.contains("ETH"));
    }

    #[test]
    fn resamples_direct_source_candles_chronologically() {
        let candles = (0..10)
            .map(|minute| {
                candle(
                    minute * 60_000,
                    100.0 + minute as f64,
                    101.0 + minute as f64,
                )
            })
            .collect::<Vec<_>>();
        let result = resample_history(candles, "5m", 2, 10 * 60_000).unwrap();
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].open_time, 0);
        assert_eq!(result[0].open, 100.0);
        assert_eq!(result[0].close, 105.0);
        assert_eq!(result[0].source_candles, 5);
        assert!(result[0].is_closed);
        assert_eq!(result[1].open_time, 5 * 60_000);
    }
}
