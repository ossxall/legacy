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
                "Endpoints de bin/feed: history {} · WebSocket {}",
                endpoints.history_url, endpoints.websocket_url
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
}

impl Endpoints {
    fn from_config(config: &UiConfig) -> Self {
        let base_url = config.feed_url.trim_end_matches('/');
        let history_url = format!("{base_url}/live/feed/klines");
        let websocket_url = config.feed_websocket_url.clone().unwrap_or_else(|| {
            let websocket_base = if let Some(rest) = base_url.strip_prefix("https://") {
                format!("wss://{rest}")
            } else if let Some(rest) = base_url.strip_prefix("http://") {
                format!("ws://{rest}")
            } else {
                base_url.to_string()
            };
            format!("{websocket_base}/live/feed/ws")
        });
        Self {
            history_url,
            websocket_url,
        }
    }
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
        let limit = history_limit.to_string();
        let response = client
            .get(history_url)
            .query(&[
                ("source", key.source.as_str()),
                ("symbol", key.symbol.as_str()),
                ("timeframe", key.timeframe.as_str()),
                ("limit", limit.as_str()),
            ])
            .send()
            .await
            .and_then(reqwest::Response::error_for_status);
        let history = match response {
            Ok(response) => match response.bytes().await {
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
            Err(error) => {
                let message = format!("No se pudo solicitar el histórico OHLCV: {error}");
                logger.error(Some(feed_label(&key)), message.clone());
                Err(message)
            }
        };
        let _ = calculation_tx.send(CalculationInput::History(history));
    })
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
        let connection = tokio::select! {
            _ = &mut cancel => return,
            connection = connect_async(&websocket_url) => connection,
        };
        let (mut socket, _) = match connection {
            Ok(connection) => connection,
            Err(error) => {
                send_status(
                    &calculation_tx,
                    &logger,
                    &key,
                    FeedStatus::Error(format!("WebSocket: {error}")),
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
    let separator = if base_url.contains('?') { '&' } else { '?' };
    format!(
        "{base_url}{separator}symbol={}&timeframe={}&source={}",
        query_encode(&key.symbol),
        query_encode(&key.timeframe),
        query_encode(&key.source),
    )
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
        && envelope.source.is_none_or(|source| source == key.source)
        && envelope.symbol.is_none_or(|symbol| symbol == key.symbol)
        && envelope
            .timeframe
            .is_none_or(|timeframe| timeframe == key.timeframe)
        && envelope.data.is_some()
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
    use super::{FeedKey, WsEnvelope, feed_websocket_url, live_event_matches};

    fn test_key() -> FeedKey {
        FeedKey {
            source: "binance".to_owned(),
            symbol: "BTCUSDT".to_owned(),
            timeframe: "1m".to_owned(),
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
}
