pub mod adx;
mod indicator_worker;
pub mod main;
mod rsi;
mod shared;
mod squeeze;

use std::{collections::HashMap, sync::Arc};

use eframe::egui;

use crate::{
    app_log::AppLogger,
    market::{ChartDataRequest, ChartSnapshot},
    theme::{self, PANEL},
};

pub use indicator_worker::{IndicatorWorkerConfig, spawn_indicator_worker};

#[derive(Clone, Debug, Default)]
pub struct MainIndicatorData {
    pub ema_55: Arc<[[f64; 2]]>,
    pub ema_200: Arc<[[f64; 2]]>,
    pub rsi: Arc<[RsiPoint]>,
    pub wave: WaveIndicatorData,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RsiPoint {
    pub timestamp_ms: u64,
    pub value: f64,
    pub bullish_divergence_from: Option<[f64; 2]>,
    pub bearish_divergence_from: Option<[f64; 2]>,
}

#[derive(Clone, Debug, Default)]
pub struct WaveIndicatorData {
    pub points: Arc<[WavePoint]>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WavePoint {
    pub time: f64,
    pub high: f64,
    pub low: f64,
    pub basis: Option<f64>,
    pub upper_band: Option<f64>,
    pub lower_band: Option<f64>,
    pub fast_ema: Option<f64>,
    pub squeeze_upper: Option<f64>,
    pub squeeze_lower: Option<f64>,
    pub squeeze_pct: Option<f64>,
    pub squeeze_active: bool,
    pub buy: bool,
    pub sell: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AdxPoint {
    pub time: f64,
    pub adx: Option<f64>,
    pub plus_di: Option<f64>,
    pub minus_di: Option<f64>,
    pub downward_reversal: bool,
}

#[derive(Clone, Debug, Default)]
pub struct AdxIndicatorData {
    pub points: Arc<[AdxPoint]>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct RsiIndicatorData {
    pub points: Arc<[RsiPoint]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SqueezeState {
    NoSqueeze,
    On,
    Off,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SqueezeMomentumColor {
    RisingPositive,
    FallingPositive,
    FallingNegative,
    RisingNegative,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SqueezePoint {
    pub time: f64,
    pub value: Option<f64>,
    pub histogram_color: Option<SqueezeMomentumColor>,
    pub state: SqueezeState,
    pub bullish_divergence_from: Option<[f64; 2]>,
    pub bearish_divergence_from: Option<[f64; 2]>,
}

#[derive(Clone, Debug, Default)]
pub struct SqueezeIndicatorData {
    pub points: Arc<[SqueezePoint]>,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
pub enum ChartIndicatorData {
    Main(MainIndicatorData),
    Adx(AdxIndicatorData),
    Rsi(RsiIndicatorData),
    Squeeze(SqueezeIndicatorData),
}

#[derive(Clone, Debug, Default)]
pub struct IndicatorSnapshot {
    pub source_generation: u64,
    pub charts: HashMap<ChartKind, ChartIndicatorData>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChartKind {
    Main,
    Adx,
    Rsi,
    Squeeze,
}

impl ChartKind {
    pub const ALL: [Self; 4] = [Self::Main, Self::Adx, Self::Rsi, Self::Squeeze];
    pub const DEFAULT: [Self; 4] = [Self::Main, Self::Squeeze, Self::Rsi, Self::Adx];

    pub const fn title(self) -> &'static str {
        match self {
            Self::Main => main::TITLE,
            Self::Adx => adx::TITLE,
            Self::Rsi => rsi::TITLE,
            Self::Squeeze => squeeze::TITLE,
        }
    }

    pub const fn menu_label(self) -> &'static str {
        match self {
            Self::Main => main::MENU_LABEL,
            Self::Adx => adx::MENU_LABEL,
            Self::Rsi => rsi::MENU_LABEL,
            Self::Squeeze => squeeze::MENU_LABEL,
        }
    }

    pub fn data_request(self, history_limit: u64) -> ChartDataRequest {
        match self {
            Self::Main => main::data_request(history_limit),
            Self::Adx => adx::data_request(history_limit),
            Self::Rsi => rsi::data_request(history_limit),
            Self::Squeeze => squeeze::data_request(history_limit),
        }
    }

    fn calculate_indicators(self, snapshot: &ChartSnapshot) -> ChartIndicatorData {
        match self {
            Self::Main => ChartIndicatorData::Main(main::calculate_indicators(snapshot)),
            Self::Adx => ChartIndicatorData::Adx(adx::calculate_indicators(snapshot)),
            Self::Rsi => ChartIndicatorData::Rsi(rsi::calculate_indicators(snapshot)),
            Self::Squeeze => ChartIndicatorData::Squeeze(squeeze::calculate_indicators(snapshot)),
        }
    }

    fn render(
        self,
        ui: &mut egui::Ui,
        chart_id: u64,
        feed_id: u64,
        feed: &str,
        timeframe: &str,
        price_tick_size: Option<&str>,
        snapshot: &ChartSnapshot,
        indicators: &IndicatorSnapshot,
        logger: &AppLogger,
    ) {
        match self {
            Self::Main => main::show(
                ui,
                chart_id,
                feed_id,
                feed,
                timeframe,
                price_tick_size,
                snapshot,
                indicators,
                logger,
            ),
            Self::Adx => adx::show(
                ui, chart_id, feed_id, feed, timeframe, snapshot, indicators, logger,
            ),
            Self::Rsi => rsi::show(
                ui, chart_id, feed_id, feed, timeframe, snapshot, indicators, logger,
            ),
            Self::Squeeze => squeeze::show(
                ui, chart_id, feed_id, feed, timeframe, snapshot, indicators, logger,
            ),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Chart {
    pub id: u64,
    pub kind: ChartKind,
}

impl Chart {
    pub const fn new(id: u64, kind: ChartKind) -> Self {
        Self { id, kind }
    }

    pub fn data_request(self, history_limit: u64) -> ChartDataRequest {
        self.kind.data_request(history_limit)
    }
}

/// Renders a movable, resizable chart window bounded by the tab's chart area.
pub fn show_window(
    ctx: &egui::Context,
    chart: Chart,
    feed_id: u64,
    feed: &str,
    timeframe: &str,
    price_tick_size: Option<&str>,
    snapshot: &ChartSnapshot,
    indicators: &IndicatorSnapshot,
    logger: &AppLogger,
    layout_revision: u64,
    chart_area: egui::Rect,
    default_pos: egui::Pos2,
    default_size: egui::Vec2,
    min_size: egui::Vec2,
    can_close: bool,
) -> bool {
    let mut open = true;
    let title = egui::RichText::new(chart.kind.title()).size(theme::TEXT_MICRO);
    let heading_font = ctx.global_style().text_styles[&egui::TextStyle::Heading].clone();
    ctx.global_style_mut(|style| {
        style.text_styles.insert(
            egui::TextStyle::Heading,
            egui::FontId::proportional(theme::TEXT_MICRO),
        );
    });
    let mut window = egui::Window::new(title)
        .id(egui::Id::unique((
            "chart-window",
            chart.id,
            layout_revision,
        )))
        .default_pos(default_pos)
        .default_size(default_size)
        .min_size(min_size)
        .resizable(true)
        .movable(true)
        .collapsible(false)
        .constrain_to(chart_area)
        .frame(
            egui::Frame::new()
                .fill(PANEL)
                .corner_radius(egui::CornerRadius::same(5))
                .inner_margin(egui::Margin::same(6)),
        )
        .title_frame(
            egui::Frame::new()
                .fill(PANEL)
                .corner_radius(egui::CornerRadius::same(5))
                .inner_margin(egui::Margin::symmetric(6, 2)),
        );
    if can_close {
        window = window.open(&mut open);
    }
    window.show(ctx, |ui| {
        ui.style_mut()
            .text_styles
            .insert(egui::TextStyle::Heading, heading_font.clone());
        chart.kind.render(
            ui,
            chart.id,
            feed_id,
            feed,
            timeframe,
            price_tick_size,
            snapshot,
            indicators,
            logger,
        );
    });
    ctx.global_style_mut(|style| {
        style
            .text_styles
            .insert(egui::TextStyle::Heading, heading_font);
    });
    !open
}

#[cfg(test)]
mod tests {
    use super::ChartKind;

    #[test]
    fn rsi_is_included_on_the_second_page_of_the_default_layout() {
        assert_eq!(
            ChartKind::ALL,
            [
                ChartKind::Main,
                ChartKind::Adx,
                ChartKind::Rsi,
                ChartKind::Squeeze
            ]
        );
        assert_eq!(
            ChartKind::DEFAULT,
            [
                ChartKind::Main,
                ChartKind::Squeeze,
                ChartKind::Rsi,
                ChartKind::Adx
            ]
        );
    }

    #[test]
    fn charts_request_their_indicator_warmup_and_live_updates() {
        let main = ChartKind::Main.data_request(50);
        assert_eq!(main.history_limit, 1_000);
        assert!(main.live);

        let adx = ChartKind::Adx.data_request(50);
        assert_eq!(adx.history_limit, 100);
        assert!(adx.live);

        let rsi = ChartKind::Rsi.data_request(1);
        assert_eq!(rsi.history_limit, 15);
        assert!(rsi.live);
        assert_eq!(ChartKind::Rsi.data_request(50).history_limit, 50);

        let squeeze = ChartKind::Squeeze.data_request(1);
        assert_eq!(squeeze.history_limit, 41);
        assert!(squeeze.live);
    }
}
