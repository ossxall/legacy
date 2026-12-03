mod render;

use crate::{
    charts::RsiIndicatorData,
    market::{ChartDataRequest, ChartSnapshot},
};

const RSI_PERIOD: u64 = super::main::RSI_PERIOD;
const WARMUP_BARS: u64 = RSI_PERIOD + 1;

pub(super) const TITLE: &str = "RSI · RELATIVE STRENGTH";
pub(super) const MENU_LABEL: &str = "RSI";

pub(super) use render::show;

pub(super) fn calculate_indicators(snapshot: &ChartSnapshot) -> RsiIndicatorData {
    RsiIndicatorData {
        points: super::main::rsi_points(&snapshot.bars).into(),
    }
}

pub(super) fn data_request(history_limit: u64) -> ChartDataRequest {
    ChartDataRequest {
        history_limit: history_limit.max(WARMUP_BARS),
        live: true,
    }
}
