use crate::{
    config::{CoinGeckoTarget, Config},
    model::Candle,
};
use anyhow::{Result, bail};
use futures_util::{future::BoxFuture, stream::BoxStream};
use std::sync::Arc;

pub mod binance;
pub mod coingecko;
pub mod twelvedata;

/// Provider adapter contract. Implementations return canonical normalized
/// candles for both history and live updates.
pub trait CandleSource: Send + Sync {
    /// Fetch provider-native candles when it can answer a requested timeframe
    /// more efficiently than downloading and resampling 1m bars.
    fn fetch_native_timeframe_candles<'a>(
        &'a self,
        _symbol: &'a str,
        _timeframe: &'a str,
        _start_ms: i64,
        _end_ms: i64,
    ) -> Option<BoxFuture<'a, Result<Vec<Candle>>>> {
        None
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

pub fn create_with_target(
    config: &Config,
    source: &str,
    symbol: &str,
    coingecko_target: Option<CoinGeckoTarget>,
) -> Result<Arc<dyn CandleSource>> {
    match source {
        "binance" => Ok(Arc::new(binance::BinanceSource::new(config)?)),
        "twelvedata" => Ok(Arc::new(twelvedata::TwelveDataSource::new(config)?)),
        "coingecko" => Ok(Arc::new(coingecko::CoinGeckoSource::new_with_target(
            config,
            symbol,
            coingecko_target.as_ref(),
        )?)),
        source => bail!(
            "unsupported source {source:?}; available sources: binance, twelvedata, coingecko"
        ),
    }
}
