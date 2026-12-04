use crate::{config::Config, model::Candle};
use anyhow::{Result, bail};
use futures_util::{future::BoxFuture, stream::BoxStream};
use std::sync::Arc;

pub mod binance;
pub mod twelvedata;

/// Provider adapter contract. Implementations return canonical normalized
/// candles in the requested timeframe for both history and live updates.
pub trait CandleSource: Send + Sync {
    /// Fetch normalized candles for the requested timeframe in the inclusive
    /// time range, ordered by open time.
    fn fetch_candles<'a>(
        &'a self,
        symbol: &'a str,
        timeframe: &'a str,
        start_ms: i64,
        end_ms: i64,
    ) -> BoxFuture<'a, Result<Vec<Candle>>>;

    /// Subscribe to updates for the requested timeframe. Sources without a
    /// native stream may poll that timeframe; each bar uses the shared
    /// normalized `Candle` representation.
    fn subscribe<'a>(
        &'a self,
        symbol: &'a str,
        timeframe: &'a str,
    ) -> BoxFuture<'a, Result<BoxStream<'a, Result<Candle>>>>;
}

pub fn create(config: &Config, source: &str) -> Result<Arc<dyn CandleSource>> {
    match source {
        "binance" | "binance-futures" => Ok(Arc::new(binance::BinanceSource::new(config)?)),
        "binance-spot" => Ok(Arc::new(binance::BinanceSource::new_spot(config)?)),
        "twelvedata" => Ok(Arc::new(twelvedata::TwelveDataSource::new(config)?)),
        source => bail!(
            "unsupported source {source:?}; available sources: binance, binance-futures, binance-spot, twelvedata"
        ),
    }
}
