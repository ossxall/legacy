use crate::{
    config::Config,
    database::Database,
    history::{load_bucket, load_history, validate_limit, validate_source, validate_symbol},
    model::{Candle, SUPPORTED_TIMEFRAMES, validate_timeframe},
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
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{sync::Arc, time::Instant};
use tokio::sync::{RwLock, broadcast};
use tracing::warn;

#[derive(Clone)]
pub struct AppState {
    pub config: Config,
    pub database: Arc<Database>,
    updates: broadcast::Sender<Candle>,
    pub status: Arc<RwLock<RuntimeStatus>>,
    started_at: Instant,
}

impl AppState {
    pub fn new(
        config: Config,
        database: Arc<Database>,
        updates: broadcast::Sender<Candle>,
    ) -> Self {
        Self {
            config,
            database,
            updates,
            status: Arc::new(RwLock::new(RuntimeStatus::default())),
            started_at: Instant::now(),
        }
    }
}

#[derive(Debug, Default, Clone, Serialize)]
pub struct RuntimeStatus {
    pub websocket_status: String,
    pub connected_at: Option<String>,
    pub last_message_at: Option<String>,
    pub last_error: Option<String>,
    pub reconnect_attempts: u64,
    pub last_reconnect_delay_seconds: Option<u64>,
    pub backfill_status: String,
    pub repair_status: String,
    pub last_repair_at: Option<String>,
}

#[derive(Debug, Deserialize)]
struct HistoryQuery {
    symbol: String,
    timeframe: String,
    limit: Option<String>,
    source: Option<String>,
    network: Option<String>,
    pool_address: Option<String>,
    provider_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WebSocketQuery {
    symbol: String,
    timeframe: String,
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

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/live/feed/klines", get(history_handler))
        .route("/live/feed/ws", get(websocket_handler))
        .route("/live/feed/health", get(health_handler))
        .route("/live/feed/status", get(status_handler))
        .route("/health", get(health_handler))
        .route("/status", get(status_handler))
        .route("/livez", get(livez_handler))
        .route("/readyz", get(readyz_handler))
        .with_state(state)
}

async fn history_handler(
    State(state): State<AppState>,
    Query(query): Query<HistoryQuery>,
) -> Result<Json<Value>, ApiError> {
    validate_symbol(&query.symbol, &state.config.symbol).map_err(ApiError::not_found)?;
    validate_source(query.source.as_deref(), &state.config.source).map_err(ApiError::not_found)?;
    validate_pool_metadata(
        query.source.as_deref(),
        query.network.as_deref(),
        query.pool_address.as_deref(),
        query.provider_id.as_deref(),
        &state.config,
    )?;
    let timeframe = validate_timeframe(&query.timeframe).map_err(ApiError::bad_request)?;
    let limit = validate_limit(query.limit.as_deref()).map_err(ApiError::bad_request)?;
    let candles = load_history(
        &state.database,
        timeframe,
        limit,
        chrono::Utc::now().timestamp_millis(),
    )
    .map_err(ApiError::unavailable)?;

    Ok(Json(json!({
        "symbol": state.config.symbol,
        "source": state.config.source,
        "timeframe": timeframe,
        "limit": limit,
        "count": candles.len(),
        "candles": candles,
    })))
}

async fn websocket_handler(
    State(state): State<AppState>,
    Query(query): Query<WebSocketQuery>,
    upgrade: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    validate_symbol(&query.symbol, &state.config.symbol).map_err(ApiError::not_found)?;
    validate_source(query.source.as_deref(), &state.config.source).map_err(ApiError::not_found)?;
    validate_pool_metadata(
        query.source.as_deref(),
        query.network.as_deref(),
        query.pool_address.as_deref(),
        query.provider_id.as_deref(),
        &state.config,
    )?;
    let timeframe = validate_timeframe(&query.timeframe)
        .map_err(ApiError::bad_request)?
        .to_string();
    Ok(upgrade.on_upgrade(move |socket| handle_websocket(socket, state, timeframe)))
}

fn validate_pool_metadata(
    source: Option<&str>,
    network: Option<&str>,
    pool_address: Option<&str>,
    provider_id: Option<&str>,
    config: &Config,
) -> Result<(), ApiError> {
    let network = network.map(str::trim).filter(|value| !value.is_empty());
    let pool_address = pool_address
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let provider_id = provider_id.map(str::trim).filter(|value| !value.is_empty());

    match (network, pool_address) {
        (None, None) if provider_id.is_none() => Ok(()),
        (None, None) => {
            if !source
                .unwrap_or("binance")
                .trim()
                .eq_ignore_ascii_case("coingecko")
            {
                return Err(ApiError::bad_request(
                    "provider_id is only valid for source=coingecko",
                ));
            }
            if provider_id.is_some_and(|id| id.len() > 128) {
                return Err(ApiError::bad_request("invalid CoinGecko provider_id"));
            }
            Err(ApiError::not_found(
                "this feed has no CoinGecko pool configured for the requested provider",
            ))
        }
        (Some(network), Some(pool_address)) => {
            if !source
                .unwrap_or("binance")
                .trim()
                .eq_ignore_ascii_case("coingecko")
            {
                return Err(ApiError::bad_request(
                    "network and pool_address are only valid for source=coingecko",
                ));
            }
            let Some(coingecko) = config.coingecko.as_ref() else {
                return Err(ApiError::not_found(
                    "this feed has no CoinGecko pool configured",
                ));
            };
            if !network.eq_ignore_ascii_case(&coingecko.network)
                || pool_address != coingecko.pool_address
            {
                return Err(ApiError::not_found(
                    "requested CoinGecko pool does not match this feed",
                ));
            }
            if provider_id.is_some_and(|id| id.len() > 128) {
                return Err(ApiError::bad_request("invalid CoinGecko provider_id"));
            }
            Ok(())
        }
        _ => Err(ApiError::bad_request(
            "network and pool_address must be provided together",
        )),
    }
}

async fn handle_websocket(mut socket: WebSocket, state: AppState, timeframe: String) {
    let mut updates = state.updates.subscribe();
    let initial = load_history(
        &state.database,
        &timeframe,
        1,
        chrono::Utc::now().timestamp_millis(),
    );
    let initial_candle = match initial {
        Ok(candles) => candles.into_iter().last(),
        Err(error) => {
            let _ = send_json(
                &mut socket,
                &json!({
                    "type": "error",
                    "source": state.config.source,
                    "error": error.to_string(),
                }),
            )
            .await;
            return;
        }
    };
    if send_json(
        &mut socket,
        &json!({
            "type": "snapshot",
            "symbol": state.config.symbol,
            "source": state.config.source,
            "timeframe": timeframe,
            "data": initial_candle,
        }),
    )
    .await
    .is_err()
    {
        return;
    }

    loop {
        tokio::select! {
            update = updates.recv() => {
                let source_open_time = match update {
                    Ok(candle) => candle.open_time,
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        warn!(skipped, symbol = %state.config.symbol, "WebSocket subscriber lagged behind the source feed");
                        match state.database.latest_candle() {
                            Ok(Some(candle)) => candle.open_time,
                            Ok(None) => continue,
                            Err(error) => {
                                warn!(%error, "could not read latest source candle for WebSocket subscriber");
                                continue;
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                };
                let candle = match load_bucket(
                    &state.database,
                    &timeframe,
                    source_open_time,
                    chrono::Utc::now().timestamp_millis(),
                ) {
                    Ok(Some(candle)) => candle,
                    Ok(None) => continue,
                    Err(error) => {
                        warn!(%error, "could not resample live source candle");
                        continue;
                    }
                };
                if send_json(
                    &mut socket,
                    &json!({
                        "type": "candle",
                        "symbol": state.config.symbol,
                        "source": state.config.source,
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

async fn health_handler(State(state): State<AppState>) -> Response {
    status_response(state, true).await
}

async fn status_handler(State(state): State<AppState>) -> Response {
    status_response(state, false).await
}

async fn status_response(state: AppState, concise: bool) -> Response {
    let runtime = state.status.read().await.clone();
    let latest = match state.database.latest_candle() {
        Ok(value) => value,
        Err(error) => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({
                    "status": "unhealthy",
                    "healthy": false,
                    "error": error.to_string(),
                })),
            )
                .into_response();
        }
    };
    let count = state.database.candle_count().unwrap_or_default();
    let latest_time = latest.as_ref().map(|candle| candle.open_time);
    let latest_age_seconds = latest_time
        .map(|time| (chrono::Utc::now().timestamp_millis() - time).max(0) as f64 / 1000.0);
    let websocket_connected = runtime.websocket_status == "connected";
    let healthy_candle_age_seconds = if state.config.source == "twelvedata" {
        30.0 * 60.0 + state.config.rest_repair_interval_secs as f64
    } else {
        3.0 * 60.0
    };
    let latest_candle_is_fresh =
        latest_age_seconds.is_some_and(|age| age <= healthy_candle_age_seconds);
    let health = if websocket_connected && latest_candle_is_fresh {
        "healthy"
    } else {
        "degraded"
    };

    let mut payload = json!({
        "status": health,
        "healthy": health == "healthy",
        "checked_at": chrono::Utc::now().to_rfc3339(),
        "config": {
            "source": state.config.source,
            "symbol": state.config.symbol,
            "interval": "1m",
            "db_path": state.database.path(),
            "address": state.config.address,
            "supported_timeframes": SUPPORTED_TIMEFRAMES,
        },
        "collector": {
            "status": "running",
            "uptime_seconds": state.started_at.elapsed().as_secs_f64(),
        },
        "websocket": {
            "status": runtime.websocket_status,
            "connected": websocket_connected,
            "connected_at": runtime.connected_at,
            "last_message_at": runtime.last_message_at,
            "last_error": runtime.last_error,
            "reconnect_attempts": runtime.reconnect_attempts,
            "last_reconnect_delay_seconds": runtime.last_reconnect_delay_seconds,
        },
        "backfill": {
            "status": runtime.backfill_status,
        },
        "repair": {
            "status": runtime.repair_status,
            "last_repair_at": runtime.last_repair_at,
        },
        "database": {
            "available": true,
            "candle_count": count,
            "latest_candle": latest,
            "latest_candle_age_seconds": latest_age_seconds,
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
    let response_status = if health == "healthy" {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (response_status, Json(payload)).into_response()
}

async fn livez_handler() -> Json<Value> {
    Json(json!({ "status": "ok" }))
}

async fn readyz_handler(State(state): State<AppState>) -> Response {
    match state.database.candle_count() {
        Ok(_) => (StatusCode::OK, Json(json!({ "status": "ready" }))).into_response(),
        Err(error) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "status": "unavailable", "error": error.to_string() })),
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::{CoinGeckoApiPlan, CoinGeckoConfig},
        database::Database,
        model::Candle,
    };
    use rust_decimal::dec;
    use std::{net::SocketAddr, path::Path};

    #[tokio::test]
    async fn history_endpoint_uses_symbol_scoped_resampling() {
        let config = Config {
            source: "binance".to_string(),
            symbol: "BTCUSDT".to_string(),
            db_path: ":memory:".into(),
            start_time_ms: 0,
            address: "127.0.0.1:8788".parse::<SocketAddr>().unwrap(),
            rest_repair_interval_secs: 60,
            rest_timeout_secs: 20,
            ws_connect_timeout_secs: 10,
            log_level: "info".to_string(),
            twelve_data_api_key: None,
            coingecko: None,
        };
        let database = Arc::new(Database::open(Path::new(":memory:"), "BTCUSDT").unwrap());
        let now_ms = chrono::Utc::now().timestamp_millis();
        let current_minute = now_ms.div_euclid(60_000) * 60_000;
        let first_minute = current_minute.div_euclid(5 * 60_000) * 5 * 60_000 - 2 * 5 * 60_000;
        for minute in 0..5_i64 {
            let open_time = first_minute + minute * 60_000;
            database
                .save_candle(&Candle {
                    open_time,
                    close_time: open_time + 59_999,
                    open: dec!(100.0),
                    high: dec!(102.0),
                    low: dec!(99.0),
                    close: dec!(101.0),
                    volume: dec!(1.0),
                    quote_volume: dec!(100.0),
                    trades: 2,
                    taker_buy_base: dec!(0.5),
                    taker_buy_quote: dec!(50.0),
                    source_candles: 1,
                    is_closed: true,
                    storage_source: "rest".to_string(),
                })
                .unwrap();
        }
        let (updates, _) = broadcast::channel(16);
        let state = AppState::new(config, database, updates);
        let result = history_handler(
            State(state.clone()),
            Query(HistoryQuery {
                symbol: "btcusdt".to_string(),
                timeframe: "5m".to_string(),
                limit: Some("10".to_string()),
                source: None,
                network: None,
                pool_address: None,
                provider_id: None,
            }),
        )
        .await
        .unwrap();
        assert_eq!(result.0["symbol"], "BTCUSDT");
        assert_eq!(result.0["count"], 1);
        assert_eq!(result.0["candles"][0]["source_candles"], 5);

        assert!(
            history_handler(
                State(state),
                Query(HistoryQuery {
                    symbol: "ETHUSDT".to_string(),
                    timeframe: "5m".to_string(),
                    limit: None,
                    source: None,
                    network: None,
                    pool_address: None,
                    provider_id: None,
                }),
            )
            .await
            .is_err()
        );
    }

    #[test]
    fn feed_accepts_only_the_configured_coingecko_pool_from_symbols() {
        let config = Config {
            source: "coingecko".to_string(),
            symbol: "WETHUSDC".to_string(),
            db_path: ":memory:".into(),
            start_time_ms: 0,
            address: "127.0.0.1:8788".parse::<SocketAddr>().unwrap(),
            rest_repair_interval_secs: 60,
            rest_timeout_secs: 20,
            ws_connect_timeout_secs: 10,
            log_level: "info".to_string(),
            twelve_data_api_key: None,
            coingecko: Some(CoinGeckoConfig {
                api_key: "test-key".to_string(),
                api_plan: CoinGeckoApiPlan::Demo,
                network: "polygon_pos".to_string(),
                pool_address: "0x1234".to_string(),
                poll_interval_secs: 10,
            }),
        };

        assert!(
            validate_pool_metadata(
                Some("coingecko"),
                Some("polygon_pos"),
                Some("0x1234"),
                Some("wrapped-ether"),
                &config,
            )
            .is_ok()
        );
        let no_pool =
            validate_pool_metadata(Some("coingecko"), None, None, Some("figure-heloc"), &config)
                .unwrap_err();
        assert_eq!(no_pool.status, StatusCode::NOT_FOUND);

        let error = validate_pool_metadata(
            Some("coingecko"),
            Some("eth"),
            Some("0xabcd"),
            Some("wrapped-ether"),
            &config,
        )
        .unwrap_err();
        assert_eq!(error.status, StatusCode::NOT_FOUND);
    }
}
