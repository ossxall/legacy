mod indicators;
mod render;

use crate::{
    charts::AdxIndicatorData,
    market::{ChartDataRequest, ChartSnapshot},
};

pub(super) const PERIOD: i32 = 14;
const WARMUP_BARS: u64 = 100;

pub(super) const TITLE: &str = "ADX · DIRECTION";
pub(super) const MENU_LABEL: &str = "ADX";

pub(super) use render::show;

pub(super) fn calculate_indicators(snapshot: &ChartSnapshot) -> AdxIndicatorData {
    indicators::calculate(&snapshot.bars)
}

pub(super) fn data_request(history_limit: u64) -> ChartDataRequest {
    ChartDataRequest {
        history_limit: history_limit.max(WARMUP_BARS),
        live: true,
    }
}
