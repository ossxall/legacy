use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc::Sender,
    },
    time::Duration,
};

use eframe::egui;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::value::RawValue;
use tokio::{
    runtime::{Builder, Runtime},
    sync::{
        Mutex,
        mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
        oneshot, watch,
    },
    task::JoinHandle,
    time,
};
use tokio_tungstenite::{connect_async, tungstenite::Message};

use crate::{
    app_log::AppLogger,
    config::UiConfig,
    market::{CalculationInput, FeedKey, FeedStatus, MAX_HISTORY_LIMIT},
    symbol_catalog::{SymbolCatalog, run_catalog_worker},
};

const HISTORY_TIMEOUT: Duration = Duration::from_secs(30);
const RECONNECT_DELAY: Duration = Duration::from_secs(1);
const LIVE_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Deserialize)]
struct WsEnvelope<'a> {
    #[serde(rename = "type", borrow)]
    message_type: Option<&'a str>,
    #[serde(borrow)]
    source: Option<&'a str>,
    #[serde(borrow)]
    symbol: Option<&'a str>,
    #[serde(borrow)]
    timeframe: Option<&'a str>,
    #[serde(borrow)]
    data: Option<&'a RawValue>,
    #[serde(borrow)]
    error: Option<&'a str>,
}

pub enum NetworkCommand {
    OpenFeed {
        feed_id: u64,
        key: FeedKey,
        history_limit: u64,
        subscribe_live: bool,
        calculation_tx: Sender<CalculationInput>,
    },
    SetLiveSubscription {
        feed_id: u64,
        enabled: bool,
    },
    FetchHistory {
        feed_id: u64,
        history_limit: u64,
    },
    CloseFeed {
        feed_id: u64,
    },
}

pub struct NetworkRuntime {
    _runtime: Runtime,
    pub sender: UnboundedSender<NetworkCommand>,
    pub symbol_catalog: watch::Receiver<SymbolCatalog>,
}

impl NetworkRuntime {
    pub fn new(logger: AppLogger, config: &UiConfig, egui_ctx: egui::Context) -> Self {
        let runtime = Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("ui-network")
            .enable_all()
            .build()
            .expect("failed to create Tokio runtime");
        let (sender, receiver) = unbounded_channel();
        let (symbol_catalog_tx, symbol_catalog) = watch::channel(SymbolCatalog::loading());
        let endpoints = Endpoints::from_config(config);
        logger.info(
            None,
            format!(
                "Endpoints OHLCV: feed history {} / WebSocket {}; market fallback history {} / WebSocket {}",
                endpoints.history_url,
                endpoints.websocket_url,
                endpoints.market_history_url,
                endpoints.market_websocket_url
            ),
        );
        runtime.spawn(network_manager(receiver, endpoints, logger.clone()));
        runtime.spawn(run_catalog_worker(
            config.symbols_url.clone(),
            symbol_catalog_tx,
            logger,
            egui_ctx,
        ));
        Self {
            _runtime: runtime,
            sender,
            symbol_catalog,
        }
    }
}

#[derive(Clone)]
struct Endpoints {
    history_url: String,
    websocket_url: String,
    market_history_url: String,
    market_websocket_url: String,
}

impl Endpoints {
    fn from_config(config: &UiConfig) -> Self {
        let base_url = config.feed_url.trim_end_matches('/');
        let history_url = format!("{base_url}/live/feed/klines");
        let websocket_url = config
            .feed_websocket_url
            .clone()
            .unwrap_or_else(|| websocket_endpoint(base_url, "/live/feed/ws"));
        let market_base = config
            .market_url
            .as_deref()
            .unwrap_or(base_url)
            .trim_end_matches('/');
        let market_history_url = format!("{market_base}/live/market/klines");
        let market_websocket_url = config
            .market_websocket_url
            .clone()
            .unwrap_or_else(|| websocket_endpoint(market_base, "/live/market/ws"));
        Self {
            history_url,
            websocket_url,
            market_history_url,
            market_websocket_url,
        }
    }
}

fn websocket_endpoint(base_url: &str, path: &str) -> String {
    let websocket_base = if let Some(rest) = base_url.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = base_url.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        base_url.to_string()
    };
    format!("{websocket_base}{path}")
}

struct FeedSession {
    key: FeedKey,
    calculation_tx: Sender<CalculationInput>,
    cancel_tx: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<()>>,
    history_limit: Arc<AtomicU64>,
    history_tasks: Arc<Mutex<Vec<JoinHandle<()>>>>,
}

struct FeedTaskContext {
    key: FeedKey,
    history_limit: Arc<AtomicU64>,
    calculation_tx: Sender<CalculationInput>,
    client: reqwest::Client,
    endpoints: Endpoints,
    history_tasks: Arc<Mutex<Vec<JoinHandle<()>>>>,
    logger: AppLogger,
    cancel: oneshot::Receiver<()>,
}

async fn network_manager(
    mut commands: UnboundedReceiver<NetworkCommand>,
    endpoints: Endpoints,
    logger: AppLogger,
) {
    let client = reqwest::Client::builder()
        .timeout(HISTORY_TIMEOUT)
        .build()
        .expect("failed to create HTTP client");
    let mut feeds = HashMap::<u64, FeedSession>::new();
    let mut pending_history = HashMap::<u64, u64>::new();

    while let Some(command) = commands.recv().await {
        match command {
            NetworkCommand::OpenFeed {
                feed_id,
                key,
                history_limit,
                subscribe_live,
                calculation_tx,
            } => {
                close_feed(&mut feeds, feed_id).await;
                let mut feed = FeedSession {
                    key,
                    calculation_tx,
                    cancel_tx: None,
                    task: None,
                    history_limit: Arc::new(AtomicU64::new(history_limit.min(MAX_HISTORY_LIMIT))),
                    history_tasks: Arc::new(Mutex::new(Vec::new())),
                };
                if subscribe_live {
                    start_live_subscription(
                        &mut feed,
                        client.clone(),
                        endpoints.clone(),
                        logger.clone(),
                    );
                }
                feeds.insert(feed_id, feed);
                if let Some(limit) = pending_history.remove(&feed_id)
                    && let Some(feed) = feeds.get_mut(&feed_id)
                {
                    let limit = limit.min(MAX_HISTORY_LIMIT);
                    feed.history_limit.fetch_max(limit, Ordering::Relaxed);
                    let task = spawn_history_request(
                        client.clone(),
                        endpoints.history_url.clone(),
                        endpoints.market_history_url.clone(),
                        feed.key.clone(),
                        limit,
                        feed.calculation_tx.clone(),
                        logger.clone(),
                    );
                    register_history_task(&feed.history_tasks, task).await;
                }
            }
            NetworkCommand::FetchHistory {
                feed_id,
                history_limit,
            } => {
                let history_limit = history_limit.clamp(1, MAX_HISTORY_LIMIT);
                if let Some(feed) = feeds.get_mut(&feed_id) {
                    feed.history_limit
                        .fetch_max(history_limit, Ordering::Relaxed);
                    let task = spawn_history_request(
                        client.clone(),
                        endpoints.history_url.clone(),
                        endpoints.market_history_url.clone(),
                        feed.key.clone(),
                        history_limit,
                        feed.calculation_tx.clone(),
                        logger.clone(),
                    );
                    register_history_task(&feed.history_tasks, task).await;
                } else {
                    pending_history
                        .entry(feed_id)
                        .and_modify(|limit| *limit = (*limit).max(history_limit))
                        .or_insert(history_limit);
                }
            }
            NetworkCommand::SetLiveSubscription { feed_id, enabled } => {
                if let Some(feed) = feeds.get_mut(&feed_id) {
                    if enabled {
                        start_live_subscription(
                            feed,
                            client.clone(),
                            endpoints.clone(),
                            logger.clone(),
                        );
                    } else {
                        stop_live_subscription(feed);
                    }
                }
            }
            NetworkCommand::CloseFeed { feed_id } => {
                pending_history.remove(&feed_id);
                close_feed(&mut feeds, feed_id).await;
            }
        }
    }

    for (_, mut feed) in feeds {
        stop_live_subscription(&mut feed);
        abort_history_tasks(&feed.history_tasks).await;
    }
}

async fn close_feed(feeds: &mut HashMap<u64, FeedSession>, feed_id: u64) {
    if let Some(mut feed) = feeds.remove(&feed_id) {
        stop_live_subscription(&mut feed);
        abort_history_tasks(&feed.history_tasks).await;
    }
}

fn start_live_subscription(
    feed: &mut FeedSession,
    client: reqwest::Client,
    endpoints: Endpoints,
    logger: AppLogger,
) {
    if feed.task.is_some() {
        return;
    }
    let (cancel_tx, cancel_rx) = oneshot::channel();
    let task = tokio::spawn(run_feed_session(FeedTaskContext {
        key: feed.key.clone(),
        history_limit: feed.history_limit.clone(),
        calculation_tx: feed.calculation_tx.clone(),
        client,
        endpoints,
        history_tasks: feed.history_tasks.clone(),
        logger,
        cancel: cancel_rx,
    }));
    feed.cancel_tx = Some(cancel_tx);
    feed.task = Some(task);
}

fn stop_live_subscription(feed: &mut FeedSession) {
    if let Some(cancel) = feed.cancel_tx.take() {
        let _ = cancel.send(());
    }
    if let Some(task) = feed.task.take() {
        task.abort();
    }
}

fn spawn_history_request(
    client: reqwest::Client,
    history_url: String,
    market_history_url: String,
    key: FeedKey,
    history_limit: u64,
    calculation_tx: Sender<CalculationInput>,
    logger: AppLogger,
) -> JoinHandle<()> {
    logger.info(
        Some(feed_label(&key)),
        format!("Solicitando history OHLCV (limit={history_limit})"),
    );
    tokio::spawn(async move {
        let mut response =
            send_history_request(&client, &history_url, &key, history_limit, false).await;
        if history_needs_market_fallback(&response) {
            logger.warning(Some(feed_label(&key)), market_fallback_message(&key));
            response =
                send_history_request(&client, &market_history_url, &key, history_limit, true).await;
        }
        let history = match response {
            Ok(response) if response.status().is_success() => match response.bytes().await {
                Ok(bytes) => {
                    logger.info(
                        Some(feed_label(&key)),
                        format!("History OHLCV recibido: {} bytes", bytes.len()),
                    );
                    Ok(bytes)
                }
                Err(error) => {
                    let message = format!("No se pudo leer el histórico OHLCV: {error}");
                    logger.error(Some(feed_label(&key)), message.clone());
                    Err(message)
                }
            },
            Ok(response) => {
                let status = response.status();
                let body = response.text().await.unwrap_or_default();
                let message = format!(
                    "No se pudo solicitar el histórico OHLCV: HTTP {status}{}",
                    body_excerpt(&body)
                );
                logger.error(Some(feed_label(&key)), message.clone());
                Err(message)
            }
            Err(error) => {
                let message = format!("No se pudo solicitar el histórico OHLCV: {error}");
                logger.error(Some(feed_label(&key)), message.clone());
                Err(message)
            }
        };
        let _ = calculation_tx.send(CalculationInput::History(history));
    })
}

async fn send_history_request(
    client: &reqwest::Client,
    url: &str,
    key: &FeedKey,
    history_limit: u64,
    market_fallback: bool,
) -> reqwest::Result<reqwest::Response> {
    let query = if market_fallback {
        market_history_query_params(key, history_limit)
    } else {
        history_query_params(key, history_limit)
    };
    client.get(url).query(&query).send().await
}

fn history_query_params(key: &FeedKey, history_limit: u64) -> Vec<(String, String)> {
    history_query_params_with_market_target(key, history_limit, false)
}

fn market_history_query_params(key: &FeedKey, history_limit: u64) -> Vec<(String, String)> {
    history_query_params_with_market_target(key, history_limit, true)
}

fn history_query_params_with_market_target(
    key: &FeedKey,
    history_limit: u64,
    market_fallback: bool,
) -> Vec<(String, String)> {
    let mut query = vec![
        ("source".to_owned(), key.source.clone()),
        ("symbol".to_owned(), key.symbol.clone()),
        ("timeframe".to_owned(), key.timeframe.clone()),
        ("limit".to_owned(), history_limit.to_string()),
    ];
    query.extend(if market_fallback {
        coingecko_pool_query(key)
    } else {
        feed_coingecko_pool_query(key)
    });
    query.extend(symbol_metadata_query(key));
    query
}

async fn register_history_task(tasks: &Arc<Mutex<Vec<JoinHandle<()>>>>, task: JoinHandle<()>) {
    let mut tasks = tasks.lock().await;
    tasks.retain(|task| !task.is_finished());
    tasks.push(task);
}

async fn abort_history_tasks(tasks: &Arc<Mutex<Vec<JoinHandle<()>>>>) {
    let mut tasks = tasks.lock().await;
    for task in tasks.drain(..) {
        task.abort();
    }
}

async fn run_feed_session(context: FeedTaskContext) {
    let FeedTaskContext {
        key,
        history_limit,
        calculation_tx,
        client,
        endpoints,
        history_tasks,
        logger,
        mut cancel,
    } = context;
    let mut has_connected = false;

    logger.info(
        Some(feed_label(&key)),
        "Conectando al WebSocket de bin/feed",
    );
    loop {
        send_status(&calculation_tx, &logger, &key, FeedStatus::Connecting);
        let websocket_url = feed_websocket_url(&endpoints.websocket_url, &key);
        let market_websocket_url = market_websocket_url(&endpoints.market_websocket_url, &key);
        let primary_connection = tokio::select! {
            _ = &mut cancel => return,
            connection = connect_async(&websocket_url) => connection,
        };
        let connection = match primary_connection {
            Err(error) if websocket_needs_market_fallback(&error) => {
                logger.warning(Some(feed_label(&key)), market_fallback_message(&key));
                tokio::select! {
                    _ = &mut cancel => return,
                    connection = connect_async(&market_websocket_url) => connection,
                }
            }
            connection => connection,
        };
        let (mut socket, _) = match connection {
            Ok(connection) => connection,
            Err(error) => {
                send_status(
                    &calculation_tx,
                    &logger,
                    &key,
                    FeedStatus::Error(format!("WebSocket: {}", websocket_error_detail(&error))),
                );
                if wait_or_cancel(&mut cancel, RECONNECT_DELAY).await {
                    return;
                }
                continue;
            }
        };

        send_status(&calculation_tx, &logger, &key, FeedStatus::Live);
        if has_connected {
            let task = spawn_history_request(
                client.clone(),
                endpoints.history_url.clone(),
                endpoints.market_history_url.clone(),
                key.clone(),
                history_limit.load(Ordering::Relaxed),
                calculation_tx.clone(),
                logger.clone(),
            );
            register_history_task(&history_tasks, task).await;
        }
        has_connected = true;

        let mut connection_ended = false;
        while !connection_ended {
            tokio::select! {
                _ = &mut cancel => return,
                message = time::timeout(LIVE_IDLE_TIMEOUT, socket.next()) => {
                    match message {
                        Err(_) => {
                            logger.warning(
                                Some(feed_label(&key)),
                                format!(
                                    "Sin mensajes live durante {} s; reconectando",
                                    LIVE_IDLE_TIMEOUT.as_secs()
                                ),
                            );
                            connection_ended = true;
                        }
                        Ok(Some(Ok(Message::Text(text)))) => {
                            match serde_json::from_str::<WsEnvelope<'_>>(text.as_ref()) {
                                Ok(envelope) if envelope.message_type == Some("error") => {
                                    let message = envelope.error.unwrap_or("Error enviado por bin/feed").to_owned();
                                    send_status(
                                        &calculation_tx,
                                        &logger,
                                        &key,
                                        FeedStatus::Error(message),
                                    );
                                    let _ = calculation_tx.send(CalculationInput::Live(text.to_string()));
                                }
                                Ok(envelope) if live_event_matches(&envelope, &key) => {
                                    let _ = calculation_tx.send(CalculationInput::Live(text.to_string()));
                                }
                                Ok(_) => {}
                                Err(error) => {
                                    send_status(
                                        &calculation_tx,
                                        &logger,
                                        &key,
                                        FeedStatus::Error(format!("Mensaje WebSocket inválido: {error}")),
                                    );
                                }
                            }
                        }
                        Ok(Some(Ok(Message::Ping(data)))) => {
                            if socket.send(Message::Pong(data)).await.is_err() {
                                connection_ended = true;
                            }
                        }
                        Ok(Some(Ok(Message::Close(_)))) | Ok(None) => connection_ended = true,
                        Ok(Some(Ok(_))) => {}
                        Ok(Some(Err(error))) => {
                            send_status(
                                &calculation_tx,
                                &logger,
                                &key,
                                FeedStatus::Error(format!("WebSocket: {error}")),
                            );
                            connection_ended = true;
                        }
                    }
                }
            }
        }

        send_status(&calculation_tx, &logger, &key, FeedStatus::Disconnected);
        if wait_or_cancel(&mut cancel, RECONNECT_DELAY).await {
            return;
        }
    }
}

fn feed_websocket_url(base_url: &str, key: &FeedKey) -> String {
    websocket_url(base_url, key, false)
}

fn market_websocket_url(base_url: &str, key: &FeedKey) -> String {
    websocket_url(base_url, key, true)
}

fn websocket_url(base_url: &str, key: &FeedKey, market_fallback: bool) -> String {
    let separator = if base_url.contains('?') { '&' } else { '?' };
    let mut query = vec![
        ("symbol".to_owned(), key.symbol.clone()),
        ("timeframe".to_owned(), key.timeframe.clone()),
        ("source".to_owned(), key.source.clone()),
    ];
    query.extend(if market_fallback {
        coingecko_pool_query(key)
    } else {
        feed_coingecko_pool_query(key)
    });
    query.extend(symbol_metadata_query(key));
    let query = query
        .into_iter()
        .map(|(name, value)| format!("{}={}", query_encode(&name), query_encode(&value)))
        .collect::<Vec<_>>()
        .join("&");
    format!("{base_url}{separator}{query}")
}

fn coingecko_pool_query(key: &FeedKey) -> Vec<(String, String)> {
    if key.source != "coingecko" {
        return Vec::new();
    }
    let mut query = Vec::new();
    if let (Some(network), Some(pool_address)) = (&key.network, &key.pool_address) {
        query.push(("network".to_owned(), network.clone()));
        query.push(("pool_address".to_owned(), pool_address.clone()));
    }
    if let Some(provider_id) = &key.provider_id {
        query.push(("provider_id".to_owned(), provider_id.clone()));
    }
    query
}

fn symbol_metadata_query(key: &FeedKey) -> Vec<(String, String)> {
    key.symbol_metadata
        .as_ref()
        .map(|payload| vec![("symbol_metadata".to_owned(), payload.clone())])
        .unwrap_or_default()
}

fn feed_coingecko_pool_query(key: &FeedKey) -> Vec<(String, String)> {
    if key.network.is_some() && key.pool_address.is_some() {
        coingecko_pool_query(key)
    } else {
        Vec::new()
    }
}

fn market_fallback_message(key: &FeedKey) -> String {
    match (&key.network, &key.pool_address) {
        (Some(network), Some(pool_address)) if key.source == "coingecko" => format!(
            "bin/feed no está disponible para este source-symbol; solicitando datos a bin/market con el pool {network}:{pool_address} de /symbols"
        ),
        _ if key.source == "coingecko" && key.provider_id.is_some() => format!(
            "bin/feed no está disponible para este source-symbol; solicitando datos a bin/market con provider_id {} de /symbols",
            key.provider_id.as_deref().unwrap_or_default()
        ),
        _ => "bin/feed no está disponible para este source-symbol; solicitando datos a bin/market"
            .to_owned(),
    }
}

fn body_excerpt(body: &str) -> String {
    let body = body.trim();
    if body.is_empty() {
        String::new()
    } else {
        format!(": {}", body.chars().take(400).collect::<String>())
    }
}

fn websocket_error_detail(error: &tokio_tungstenite::tungstenite::Error) -> String {
    if let tokio_tungstenite::tungstenite::Error::Http(response) = error {
        let body = response
            .body()
            .as_ref()
            .map(|body| String::from_utf8_lossy(body))
            .unwrap_or_default();
        return format!("HTTP error: {}{}", response.status(), body_excerpt(&body));
    }
    error.to_string()
}

fn websocket_needs_market_fallback(error: &tokio_tungstenite::tungstenite::Error) -> bool {
    match error {
        tokio_tungstenite::tungstenite::Error::Http(response) => {
            matches!(response.status().as_u16(), 404 | 502 | 503)
        }
        tokio_tungstenite::tungstenite::Error::Io(_) => true,
        _ => false,
    }
}

fn history_needs_market_fallback(response: &reqwest::Result<reqwest::Response>) -> bool {
    match response {
        Ok(response) => should_fallback_status(response.status()),
        Err(error) => error.is_connect() || error.is_timeout(),
    }
}

fn should_fallback_status(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 404 | 502 | 503)
}

fn query_encode(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

fn live_event_matches(envelope: &WsEnvelope<'_>, key: &FeedKey) -> bool {
    matches!(envelope.message_type, Some("snapshot" | "candle"))
        && envelope
            .source
            .is_none_or(|source| feed_sources_match(source, &key.source))
        && envelope.symbol.is_none_or(|symbol| symbol == key.symbol)
        && envelope
            .timeframe
            .is_none_or(|timeframe| timeframe == key.timeframe)
        && envelope.data.is_some()
}

fn feed_sources_match(envelope_source: &str, requested_source: &str) -> bool {
    envelope_source == requested_source
        || matches!(
            (envelope_source, requested_source),
            ("binance", "binance-futures") | ("binance-futures", "binance")
        )
}

fn send_status(
    calculation_tx: &Sender<CalculationInput>,
    logger: &AppLogger,
    key: &FeedKey,
    status: FeedStatus,
) {
    let feed = Some(feed_label(key));
    match &status {
        FeedStatus::Loading | FeedStatus::Connecting => {}
        FeedStatus::Live => logger.info(feed, "WebSocket conectado; feed live activo"),
        FeedStatus::Disconnected => logger.warning(feed, "WebSocket desconectado; reintentando"),
        FeedStatus::Error(error) => logger.error(feed, error.clone()),
    }
    let _ = calculation_tx.send(CalculationInput::Status(status));
}

fn feed_label(key: &FeedKey) -> String {
    format!("{}/{}/{}", key.source, key.symbol, key.timeframe)
}

async fn wait_or_cancel(cancel: &mut oneshot::Receiver<()>, duration: Duration) -> bool {
    tokio::select! {
        _ = cancel => true,
        _ = time::sleep(duration) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Endpoints, FeedKey, WsEnvelope, body_excerpt, coingecko_pool_query, feed_websocket_url,
        history_query_params, live_event_matches, market_fallback_message,
        market_history_query_params, market_websocket_url, should_fallback_status,
    };
    use crate::config::UiConfig;

    fn test_key() -> FeedKey {
        FeedKey {
            source: "binance".to_owned(),
            symbol: "BTCUSDT".to_owned(),
            timeframe: "1m".to_owned(),
            provider_id: None,
            network: None,
            pool_address: None,
            symbol_metadata: None,
        }
    }

    #[test]
    fn routes_bin_feed_snapshot_and_candle_messages_for_the_configured_feed() {
        for message_type in ["snapshot", "candle"] {
            let text = format!(
                r#"{{"type":"{message_type}","source":"binance","symbol":"BTCUSDT","timeframe":"1m","data":{{"open_time":60000,"open":100,"high":102,"low":99,"close":101,"volume":4,"is_closed":false}}}}"#
            );
            let envelope = serde_json::from_str::<WsEnvelope<'_>>(&text).unwrap();
            assert!(live_event_matches(&envelope, &test_key()));
            assert!(envelope.data.unwrap().get().contains("open_time"));
        }

        let legacy_futures_message = r#"{"type":"candle","source":"binance","symbol":"BTCUSDT","timeframe":"1m","data":{"open_time":60000}}"#;
        let envelope = serde_json::from_str::<WsEnvelope<'_>>(legacy_futures_message).unwrap();
        let mut futures_key = test_key();
        futures_key.source = "binance-futures".to_owned();
        assert!(live_event_matches(&envelope, &futures_key));
    }

    #[test]
    fn builds_feed_history_websocket_url_with_query_parameters() {
        let url = feed_websocket_url("ws://127.0.0.1:8788/live/feed/ws", &test_key());
        assert_eq!(
            url,
            "ws://127.0.0.1:8788/live/feed/ws?symbol=BTCUSDT&timeframe=1m&source=binance"
        );
        let mut key = test_key();
        key.symbol = "BTC/USDT".to_owned();
        assert!(feed_websocket_url("ws://localhost/ws", &key).contains("symbol=BTC%2FUSDT"));
    }

    #[test]
    fn includes_symbol_catalog_pool_metadata_in_feed_and_market_requests() {
        let key = FeedKey {
            source: "coingecko".to_owned(),
            symbol: "WETHUSDC".to_owned(),
            timeframe: "1m".to_owned(),
            provider_id: Some("wrapped-ether".to_owned()),
            network: Some("eth".to_owned()),
            pool_address: Some("0x1234".to_owned()),
            symbol_metadata: Some(
                r#"{"rank":1,"symbol":"WETHUSDC","source_data":{"market_cap":123.5}}"#.to_owned(),
            ),
        };
        let expected_metadata =
            r#"{"rank":1,"symbol":"WETHUSDC","source_data":{"market_cap":123.5}}"#;

        assert_eq!(
            history_query_params(&test_key(), 250),
            vec![
                ("source".to_owned(), "binance".to_owned()),
                ("symbol".to_owned(), "BTCUSDT".to_owned()),
                ("timeframe".to_owned(), "1m".to_owned()),
                ("limit".to_owned(), "250".to_owned()),
            ]
        );
        assert_eq!(
            coingecko_pool_query(&key),
            vec![
                ("network".to_owned(), "eth".to_owned()),
                ("pool_address".to_owned(), "0x1234".to_owned()),
                ("provider_id".to_owned(), "wrapped-ether".to_owned()),
            ]
        );
        let history_query = history_query_params(&key, 250);
        assert!(
            history_query.contains(&("symbol_metadata".to_owned(), expected_metadata.to_owned()))
        );
        assert!(
            market_history_query_params(&key, 250)
                .contains(&("symbol_metadata".to_owned(), expected_metadata.to_owned()))
        );
        assert!(history_query.contains(&("network".to_owned(), "eth".to_owned())));
        assert!(history_query.contains(&("pool_address".to_owned(), "0x1234".to_owned())));
        assert!(
            feed_websocket_url("ws://localhost/live/feed/ws", &key)
                .contains("network=eth&pool_address=0x1234&provider_id=wrapped-ether")
        );
        assert!(
            market_websocket_url("ws://localhost/live/market/ws", &key)
                .contains("network=eth&pool_address=0x1234&provider_id=wrapped-ether")
        );
        assert!(feed_websocket_url("ws://localhost/live/feed/ws", &key).contains(
            "symbol_metadata=%7B%22rank%22%3A1%2C%22symbol%22%3A%22WETHUSDC%22%2C%22source_data%22%3A%7B%22market_cap%22%3A123.5%7D%7D"
        ));
        assert!(market_websocket_url("ws://localhost/live/market/ws", &key).contains(
            "symbol_metadata=%7B%22rank%22%3A1%2C%22symbol%22%3A%22WETHUSDC%22%2C%22source_data%22%3A%7B%22market_cap%22%3A123.5%7D%7D"
        ));
        assert!(market_fallback_message(&key).contains("pool eth:0x1234 de /symbols"));
    }

    #[test]
    fn sends_the_selected_symbol_payload_to_feed_and_market_for_every_source() {
        let payload =
            r#"{"rank":7,"symbol":"BTCUSDT","source_data":{"provider":{"field":"value"}}}"#;
        let encoded_payload = "symbol_metadata=%7B%22rank%22%3A7%2C%22symbol%22%3A%22BTCUSDT%22%2C%22source_data%22%3A%7B%22provider%22%3A%7B%22field%22%3A%22value%22%7D%7D%7D";

        for source in ["binance", "coingecko"] {
            let key = FeedKey {
                source: source.to_owned(),
                symbol: "BTCUSDT".to_owned(),
                timeframe: "1m".to_owned(),
                provider_id: None,
                network: None,
                pool_address: None,
                symbol_metadata: Some(payload.to_owned()),
            };

            for params in [
                history_query_params(&key, 100),
                market_history_query_params(&key, 100),
            ] {
                assert!(params.contains(&("symbol_metadata".to_owned(), payload.to_owned())));
            }
            assert!(feed_websocket_url("ws://localhost/feed", &key).contains(encoded_payload));
            assert!(market_websocket_url("ws://localhost/market", &key).contains(encoded_payload));
        }
    }

    #[test]
    fn sends_coingecko_provider_id_even_when_no_onchain_pool_exists() {
        let mut key = test_key();
        key.provider_id = Some("figure-heloc".to_owned());
        key.network = Some("eth".to_owned());
        key.pool_address = Some("0x1234".to_owned());
        assert!(coingecko_pool_query(&key).is_empty());

        key.source = "coingecko".to_owned();
        key.symbol = "FIGR_HELOC".to_owned();
        key.pool_address = None;
        assert_eq!(
            coingecko_pool_query(&key),
            vec![("provider_id".to_owned(), "figure-heloc".to_owned())]
        );
        assert!(
            market_websocket_url("ws://localhost/live/market/ws", &key).contains(
                "symbol=FIGR_HELOC&timeframe=1m&source=coingecko&provider_id=figure-heloc"
            )
        );
        assert!(
            !feed_websocket_url("ws://localhost/live/feed/ws", &key)
                .contains("provider_id=figure-heloc")
        );
        assert!(
            market_history_query_params(&key, 50)
                .contains(&("provider_id".to_owned(), "figure-heloc".to_owned()))
        );
        assert!(
            !history_query_params(&key, 50)
                .contains(&("provider_id".to_owned(), "figure-heloc".to_owned()))
        );
    }

    #[test]
    fn derives_market_fallback_endpoints_from_the_feed_base_url() {
        let config = UiConfig {
            feed_url: "https://api.example.test".to_owned(),
            feed_websocket_url: None,
            market_url: None,
            market_websocket_url: None,
            symbols_url: "https://api.example.test/symbols".to_owned(),
            symbol: "BTCUSDT".to_owned(),
        };
        let endpoints = Endpoints::from_config(&config);
        assert_eq!(
            endpoints.market_history_url,
            "https://api.example.test/live/market/klines"
        );
        assert_eq!(
            endpoints.market_websocket_url,
            "wss://api.example.test/live/market/ws"
        );
    }

    #[test]
    fn falls_back_only_for_missing_or_unavailable_feed_routes() {
        assert!(should_fallback_status(reqwest::StatusCode::NOT_FOUND));
        assert!(should_fallback_status(
            reqwest::StatusCode::SERVICE_UNAVAILABLE
        ));
        assert!(!should_fallback_status(reqwest::StatusCode::BAD_REQUEST));
        assert!(!should_fallback_status(reqwest::StatusCode::OK));
    }

    #[test]
    fn trims_and_limits_provider_error_details_in_logs() {
        assert_eq!(body_excerpt("  "), "");
        assert_eq!(
            body_excerpt(r#"{"error":"missing pool"}"#),
            r#": {"error":"missing pool"}"#
        );
        assert!(body_excerpt(&"x".repeat(500)).len() <= 402);
    }
}
