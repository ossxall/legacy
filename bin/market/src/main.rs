mod config;
mod model;
mod normalization;
mod server;
mod sources;

use anyhow::{Context, Result};
use config::Config;
use tracing::info;

#[tokio::main]
async fn main() -> Result<()> {
    let config = Config::from_env()?;
    tracing_subscriber::fmt()
        .with_env_filter(&config.log_level)
        .with_target(false)
        .init();

    let listener = tokio::net::TcpListener::bind(config.address)
        .await
        .with_context(|| format!("could not bind market listener at {}", config.address))?;
    info!(
        address = %config.address,
        "starting direct market REST and WebSocket API"
    );
    axum::serve(listener, server::router(config))
        .await
        .context("market HTTP server failed")
}
