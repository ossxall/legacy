use crate::{config::Config, model::Candle};
use anyhow::{Result, bail};
use futures_util::{future::BoxFuture, stream::BoxStream};
use std::sync::Arc;

pub mod binance;
pub mod coingecko;
pub mod twelvedata;

/// Provider adapter contract. Implementations return canonical normalized
/// candles for both history and live updates.
pub trait CandleSource: Send + Sync {
    fn name(&self) -> &'static str;

    /// Whether the live stream already repairs recent history. REST-backed
    /// pollers should set this to avoid a second repair loop against the same
    /// provider endpoint.
    fn live_poll_covers_repairs(&self) -> bool {
        false
    }

    /// Fetch all normalized 1m candles in the inclusive time range, ordered by
    /// open time. Provider pagination and wire-format parsing stay in the
    /// adapter.
    fn fetch_candles<'a>(
        &'a self,
        symbol: &'a str,
        start_ms: i64,
        end_ms: i64,
    ) -> BoxFuture<'a, Result<Vec<Candle>>>;

    /// Subscribe to live 1m updates. Sources without a native stream may poll;
    /// each emitted bar must use the shared normalized `Candle` representation.
    fn subscribe<'a>(
        &'a self,
        symbol: &'a str,
    ) -> BoxFuture<'a, Result<BoxStream<'a, Result<Candle>>>>;
}

pub fn create(config: &Config) -> Result<Arc<dyn CandleSource>> {
    match config.source.as_str() {
        "binance" | "binance-futures" | "binance-spot" => {
            Ok(Arc::new(binance::BinanceSource::new(config)?))
        }
        "twelvedata" => Ok(Arc::new(twelvedata::TwelveDataSource::new(config)?)),
        "coingecko" => Ok(Arc::new(coingecko::CoinGeckoSource::new(config)?)),
        source => {
            bail!(
                "unsupported FEED_SOURCE {source:?}; available sources: binance, binance-futures, binance-spot, twelvedata, coingecko"
            )
        }
    }
}
