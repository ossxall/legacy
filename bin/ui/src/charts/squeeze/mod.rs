mod indicators;
mod render;

use crate::{
    charts::SqueezeIndicatorData,
    market::{ChartDataRequest, ChartSnapshot},
};

const BB_LENGTH: usize = 20;
const KC_LENGTH: usize = 20;
const PIVOT_RIGHT: usize = 2;
const MOMENTUM_WARMUP_BARS: usize = if BB_LENGTH > 2 * KC_LENGTH - 1 {
    BB_LENGTH
} else {
    2 * KC_LENGTH - 1
};
const WARMUP_BARS: u64 = (2 * KC_LENGTH + PIVOT_RIGHT - 1) as u64;

pub(super) const TITLE: &str = "SQUEEZE · MOMENTUM";
pub(super) const MENU_LABEL: &str = "Squeeze Momentum";

pub(super) use render::show;

pub(super) fn calculate_indicators(snapshot: &ChartSnapshot) -> SqueezeIndicatorData {
    indicators::calculate(&snapshot.bars)
}

pub(super) fn data_request(history_limit: u64) -> ChartDataRequest {
    ChartDataRequest {
        history_limit: history_limit.max(WARMUP_BARS),
        live: true,
    }
}
