mod indicators;
mod render;

use crate::{
    charts::{MainIndicatorData, RsiPoint},
    market::{BarSnapshot, ChartDataRequest, ChartSnapshot},
};

const INITIAL_VISIBLE_BARS: usize = 200;
const EMA_WARMUP_MULTIPLIER: u64 = 5;

pub(super) const TITLE: &str = "MAIN · OHLCV";
pub(super) const MENU_LABEL: &str = "Main";

pub(super) use render::show;

pub(in crate::charts) const RSI_PERIOD: u64 = indicators::RSI_PERIOD as u64;

pub(in crate::charts) fn rsi_points(bars: &[BarSnapshot]) -> Vec<RsiPoint> {
    indicators::rsi_points(bars)
}

pub(super) fn calculate_indicators(snapshot: &ChartSnapshot) -> MainIndicatorData {
    indicators::calculate(&snapshot.bars)
}

pub(super) fn data_request(history_limit: u64) -> ChartDataRequest {
    ChartDataRequest {
        history_limit: history_limit.max(indicators::EMA_200_PERIOD as u64 * EMA_WARMUP_MULTIPLIER),
        live: true,
    }
}
