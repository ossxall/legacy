use crate::{
    charts::{MainIndicatorData, RsiPoint},
    market::BarSnapshot,
};

mod ema;
mod rsi;
mod wave;

pub(super) use ema::{EMA_55_PERIOD, EMA_200_PERIOD};
pub(super) const RSI_PERIOD: i32 = rsi::RSI_PERIOD;
pub(super) const RSI_OVERSOLD: f64 = 33.0;
pub(super) const RSI_OVERBOUGHT: f64 = 67.0;

pub(super) fn rsi_points(bars: &[BarSnapshot]) -> Vec<RsiPoint> {
    rsi::points(bars)
}

pub(super) fn calculate(bars: &[BarSnapshot]) -> MainIndicatorData {
    let samples = bars
        .iter()
        .map(|bar| (bar.candle.timestamp_ms as f64 / 1_000.0, bar.candle.close))
        .collect::<Vec<_>>();

    MainIndicatorData {
        ema_55: ema::points(&samples, EMA_55_PERIOD).into(),
        ema_200: ema::points(&samples, EMA_200_PERIOD).into(),
        rsi: rsi_points(bars).into(),
        wave: wave::calculate(bars),
    }
}
