mod collector;
mod config;
mod database;
mod history;
mod model;
mod normalization;
mod server;
mod sources;

use anyhow::{Context, Result};
use config::Config;
use database::Database;
use server::AppState;
use std::{sync::Arc, time::Duration};
use tokio::{
    sync::{broadcast, watch},
    task::JoinHandle,
};
use tracing::{info, warn};

#[tokio::main]
async fn main() -> Result<()> {
    let config = Config::from_env()?;
    tracing_subscriber::fmt()
        .with_env_filter(&config.log_level)
        .with_target(false)
        .init();

    let database = Arc::new(Database::open(&config.db_path, &config.symbol)?);
    let (updates, _) = broadcast::channel(256);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let state = AppState::new(config.clone(), database.clone(), updates.clone());
    let source = sources::create(&config)?;

    info!(
        source = %config.source,
        symbol = %config.symbol,
        address = %config.address,
        db = %config.db_path.display(),
        "starting single-market OHLCV feed; upstream interval is fixed at 1m"
    );

    let rest_task = tokio::spawn(collector::run_rest_repair(
        config.clone(),
        source.clone(),
        database.clone(),
        shutdown_rx.clone(),
        state.status.clone(),
    ));
    let websocket_task = tokio::spawn(collector::run_source_stream(
        config.clone(),
        source,
        database,
        updates,
        state.status.clone(),
        shutdown_rx,
    ));

    let listener = tokio::net::TcpListener::bind(config.address)
        .await
        .with_context(|| format!("could not bind feed listener at {}", config.address))?;
    info!("HTTP and WebSocket API listening on {}", config.address);
    let app = server::router(state);
    let serve_result = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await;

    let _ = shutdown_tx.send(true);
    finish_task("REST repair", rest_task).await;
    finish_task("Binance WebSocket", websocket_task).await;
    serve_result.context("feed HTTP server failed")
}

async fn shutdown_signal() {
    if let Err(error) = tokio::signal::ctrl_c().await {
        warn!(%error, "could not listen for Ctrl-C; continuing until termination");
    }
}

async fn finish_task(name: &str, task: JoinHandle<()>) {
    match tokio::time::timeout(Duration::from_secs(5), task).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => warn!(task = name, %error, "background task stopped with an error"),
        Err(_) => warn!(task = name, "background task did not stop within 5 seconds"),
    }
}
