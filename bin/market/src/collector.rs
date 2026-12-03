use crate::{
    config::Config,
    database::Database,
    model::{Candle, SOURCE_INTERVAL_MS},
    server::RuntimeStatus,
    sources::CandleSource,
};
use anyhow::Result;
use futures_util::StreamExt;
use std::{sync::Arc, time::Duration};
use tokio::{
    sync::{RwLock, broadcast, watch},
    time::sleep,
};
use tracing::{info, warn};

const MAX_BACKOFF_SECS: u64 = 60;

pub async fn run_rest_repair(
    config: Config,
    source: Arc<dyn CandleSource>,
    database: Arc<Database>,
    mut shutdown: watch::Receiver<bool>,
    status: Arc<RwLock<RuntimeStatus>>,
) {
    let mut is_initial = true;
    loop {
        if *shutdown.borrow() {
            break;
        }

        if is_initial {
            status.write().await.backfill_status = "running".to_string();
            info!(
                source = source.name(),
                symbol = %config.symbol,
                start_time_ms = config.start_time_ms,
                "starting 1m historical backfill"
            );
        }

        let now_ms = chrono::Utc::now().timestamp_millis();
        let start_ms = if is_initial {
            config.start_time_ms
        } else {
            now_ms.saturating_sub(10 * SOURCE_INTERVAL_MS)
        };
        let was_initial = is_initial;
        match fetch_and_store_range(source.as_ref(), &config, &database, start_ms, now_ms).await {
            Ok(saved) => {
                if is_initial {
                    status.write().await.backfill_status = "completed".to_string();
                    info!(
                        source = source.name(),
                        symbol = %config.symbol,
                        candles = saved,
                        "initial source backfill completed"
                    );
                } else {
                    tracing::debug!(
                        source = source.name(),
                        symbol = %config.symbol,
                        candles = saved,
                        "recent source candle repair completed"
                    );
                }
                let mut current = status.write().await;
                current.repair_status = "completed".to_string();
                current.last_repair_at = Some(chrono::Utc::now().to_rfc3339());
                is_initial = false;
            }
            Err(error) => {
                let mut current = status.write().await;
                if is_initial {
                    current.backfill_status = "error".to_string();
                }
                current.repair_status = "error".to_string();
                current.last_repair_at = Some(chrono::Utc::now().to_rfc3339());
                warn!(
                        source = source.name(),
                        symbol = %config.symbol,
                        %error,
                    "source backfill/repair failed; will retry"
                );
            }
        }

        if was_initial && !is_initial && source.live_poll_covers_repairs() {
            status.write().await.repair_status = "covered_by_live_poll".to_string();
            return;
        }

        tokio::select! {
            _ = sleep(Duration::from_secs(config.rest_repair_interval_secs)) => {}
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
            }
        }
    }
}

async fn fetch_and_store_range(
    source: &dyn CandleSource,
    config: &Config,
    database: &Database,
    start_ms: i64,
    end_ms: i64,
) -> Result<u64> {
    let mut candles = source
        .fetch_candles(&config.symbol, "1m", start_ms, end_ms)
        .await?;
    candles.sort_by_key(|candle| candle.open_time);
    let mut saved = 0_u64;
    for candle in candles {
        if candle.open_time < start_ms || candle.open_time > end_ms {
            warn!(
                source = source.name(),
                symbol = %config.symbol,
                open_time = candle.open_time,
                "source returned a candle outside the requested range"
            );
            continue;
        }
        if database.save_candle(&candle)? {
            saved = saved.saturating_add(1);
        }
    }
    Ok(saved)
}

pub async fn run_source_stream(
    config: Config,
    source: Arc<dyn CandleSource>,
    database: Arc<Database>,
    updates: broadcast::Sender<Candle>,
    status: Arc<RwLock<RuntimeStatus>>,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut backoff = 1_u64;
    let mut attempts = 0_u64;

    while !*shutdown.borrow() {
        attempts = attempts.saturating_add(1);
        {
            let mut current = status.write().await;
            current.websocket_status = "connecting".to_string();
            current.reconnect_attempts = attempts.saturating_sub(1);
        }

        let mut stream = tokio::select! {
            result = source.subscribe(&config.symbol, "1m") => match result {
                Ok(stream) => stream,
                Err(error) => {
                    let mut current = status.write().await;
                    current.websocket_status = "disconnected".to_string();
                    current.last_error = Some(error.to_string());
                    warn!(source = source.name(), symbol = %config.symbol, %error, "could not connect to source stream");
                    wait_to_reconnect(&mut shutdown, backoff).await;
                    backoff = (backoff * 2).min(MAX_BACKOFF_SECS);
                    continue;
                }
            },
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
                continue;
            }
        };

        info!(
            source = source.name(),
            symbol = %config.symbol,
            "connected to source 1m candle stream"
        );
        {
            let mut current = status.write().await;
            current.websocket_status = "connected".to_string();
            current.last_error = None;
            current.connected_at = Some(chrono::Utc::now().to_rfc3339());
        }

        loop {
            tokio::select! {
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        status.write().await.websocket_status = "stopped".to_string();
                        return;
                    }
                }
                item = stream.next() => {
                    match item {
                        Some(Ok(candle)) => {
                            backoff = 1;
                            status.write().await.last_message_at = Some(chrono::Utc::now().to_rfc3339());
                            match database.save_candle(&candle) {
                                Ok(true) => {
                                    let _ = updates.send(candle);
                                }
                                Ok(false) => {}
                                Err(error) => warn!(source = source.name(), symbol = %config.symbol, %error, "could not persist normalized source candle"),
                            }
                        }
                        Some(Err(error)) => {
                            status.write().await.last_error = Some(error.to_string());
                            warn!(source = source.name(), symbol = %config.symbol, %error, "source stream failed");
                            break;
                        }
                        None => {
                            warn!(source = source.name(), symbol = %config.symbol, "source stream ended");
                            break;
                        }
                    }
                }
            }
        }
        {
            let mut current = status.write().await;
            current.websocket_status = "disconnected".to_string();
            current.reconnect_attempts = attempts;
            current.last_reconnect_delay_seconds = Some(backoff.min(MAX_BACKOFF_SECS));
        }
        wait_to_reconnect(&mut shutdown, backoff).await;
        backoff = (backoff * 2).min(MAX_BACKOFF_SECS);
    }
    status.write().await.websocket_status = "stopped".to_string();
}

async fn wait_to_reconnect(shutdown: &mut watch::Receiver<bool>, backoff: u64) {
    tokio::select! {
        _ = sleep(Duration::from_secs(backoff.min(MAX_BACKOFF_SECS))) => {}
        changed = shutdown.changed() => {
            let _ = changed;
        }
    }
}
