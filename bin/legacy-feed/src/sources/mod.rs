use crate::{config::Config, model::Candle};
use anyhow::{Result, bail};
use futures_util::{future::BoxFuture, stream::BoxStream};
use std::sync::Arc;

pub mod binance;

/// Provider adapter contract. Implementations return canonical normalized
/// candles for both history and live updates.
pub trait CandleSource: Send + Sync {
    fn name(&self) -> &'static str;

    /// Fetch all normalized 1m candles in the inclusive time range, ordered by
    /// open time. Provider pagination and wire-format parsing stay in the
    /// adapter.
    fn fetch_candles<'a>(
        &'a self,
        symbol: &'a str,
        start_ms: i64,
        end_ms: i64,
    ) -> BoxFuture<'a, Result<Vec<Candle>>>;

    /// Connect to the provider's live 1m stream. Each emitted bar must already
    /// use the shared normalized `Candle` representation.
    fn subscribe<'a>(
        &'a self,
        symbol: &'a str,
    ) -> BoxFuture<'a, Result<BoxStream<'a, Result<Candle>>>>;
}

pub fn create(config: &Config) -> Result<Arc<dyn CandleSource>> {
    match config.source.as_str() {
        "binance" => Ok(Arc::new(binance::BinanceSource::new(config)?)),
        source => bail!("unsupported FEED_SOURCE {source:?}; available sources: binance"),
    }
}
