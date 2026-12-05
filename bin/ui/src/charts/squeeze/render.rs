use eframe::egui::{self, Color32, Stroke, Vec2b};
use egui_plot::{Bar, BarChart, HLine, Line, MarkerShape, Plot, PlotPoints, Points};

use crate::{
    app_log::AppLogger,
    charts::shared::{self, show_waiting},
    charts::{
        ChartIndicatorData, ChartKind, IndicatorSnapshot, SqueezeIndicatorData,
        SqueezeMomentumColor, SqueezePoint, SqueezeState,
    },
    market::ChartSnapshot,
    theme::{GRID, LIME},
};

use super::{KC_LENGTH, MOMENTUM_WARMUP_BARS};

const INITIAL_VISIBLE_BARS: usize = 200;
const POSITIVE_FADING: Color32 = Color32::from_rgb(0, 128, 0);
const NEGATIVE_STEADY: Color32 = Color32::from_rgb(128, 0, 0);
const SQUEEZE_ON_COLOR: Color32 = Color32::WHITE;
const SQUEEZE_OFF_COLOR: Color32 = Color32::from_rgb(119, 136, 153);
const NO_SQUEEZE_COLOR: Color32 = Color32::from_rgb(30, 144, 255);
const BEARISH_COLOR: Color32 = Color32::from_rgb(255, 0, 0);

pub fn show(
    ui: &mut egui::Ui,
    chart_id: u64,
    feed_id: u64,
    _feed: &str,
    timeframe: &str,
    snapshot: &ChartSnapshot,
    indicator_snapshot: &IndicatorSnapshot,
    _logger: &AppLogger,
) {
    let bars = &snapshot.bars;
    if bars.is_empty() {
        show_waiting(ui);
        return;
    }
    if indicator_snapshot.source_generation > snapshot.generation {
        show_waiting(ui);
        return;
    }

    let Some(ChartIndicatorData::Squeeze(data)) =
        indicator_snapshot.charts.get(&ChartKind::Squeeze)
    else {
        show_waiting(ui);
        return;
    };
    if let Some(error) = &data.error {
        ui.colored_label(
            BEARISH_COLOR,
            format!("Could not calculate Squeeze: {error}"),
        );
        return;
    }

    show_latest_values(ui, data);
    if data.points.iter().all(|point| point.value.is_none()) {
        ui.label(
            egui::RichText::new(format!(
                "Warming up momentum: {} / {} bars",
                bars.len().min(MOMENTUM_WARMUP_BARS),
                MOMENTUM_WARMUP_BARS
            ))
            .color(GRID)
            .small(),
        );
    }

    let first_visible_bar = bars.len().saturating_sub(INITIAL_VISIBLE_BARS);
    let (x_min, x_max) = shared::x_bounds(
        &bars[first_visible_bar..],
        shared::timeframe_seconds(timeframe),
    );
    let interval = shared::timeframe_seconds(timeframe);
    let histogram = data
        .points
        .iter()
        .filter_map(|point| {
            point.value.map(|value| {
                let color = momentum_color(
                    point
                        .histogram_color
                        .unwrap_or(SqueezeMomentumColor::RisingNegative),
                );
                Bar::new(point.time, value)
                    .width(interval * 0.48)
                    .fill(color)
                    .stroke(Stroke::new(1.0, color))
            })
        })
        .collect::<Vec<_>>();
    let no_squeeze = points_for_state(&data.points, SqueezeState::NoSqueeze);
    let squeeze_on = points_for_state(&data.points, SqueezeState::On);
    let squeeze_off = points_for_state(&data.points, SqueezeState::Off);

    let plot_height = ui.available_height().max(80.0);
    let available_chart_rect = ui.available_rect_before_wrap();
    let chart_rect = egui::Rect::from_min_size(
        available_chart_rect.min,
        egui::vec2(available_chart_rect.width(), plot_height),
    );
    let inverted_axis_zoom =
        shared::reverse_axis_zoom_drag(ui, ("squeeze", feed_id, chart_id), plot_height);
    let plot_response = Plot::new(("squeeze", feed_id, chart_id))
        .height(plot_height)
        .default_x_bounds(x_min, x_max)
        // Squeeze momentum is denominated in price units; auto-fit it per market
        // so small-magnitude symbols such as EUR/USD remain visible.
        .auto_bounds(Vec2b::new(false, true))
        .include_y(0.0)
        .link_axis(
            egui::Id::NULL.with(("ohlcv-time-axis", feed_id)),
            Vec2b::new(true, false),
        )
        .set_margin_fraction(egui::Vec2::new(0.05, 0.12))
        .grid_color(GRID)
        .x_grid_spacer(shared::time_grid_spacer)
        .custom_x_axes(vec![shared::time_axis_hints()])
        .custom_y_axes(vec![shared::value_axis_hints(egui_plot::HPlacement::Right)])
        .show_axes(Vec2b::new(true, true))
        .show_x(true)
        .allow_zoom(Vec2b::new(true, true))
        .allow_drag(Vec2b::new(true, true))
        .allow_scroll(Vec2b::new(true, true))
        .allow_axis_zoom_drag(false)
        .allow_boxed_zoom(false)
        .show(ui, |plot_ui| {
            if let Some((axis, bounds)) = inverted_axis_zoom {
                match axis {
                    egui_plot::Axis::X => plot_ui.set_plot_bounds_x(bounds.range_x()),
                    egui_plot::Axis::Y => plot_ui.set_plot_bounds_y(bounds.range_y()),
                }
            }

            plot_ui.hline(
                HLine::new("Zero", 0.0)
                    .color(GRID)
                    .width(0.75)
                    .allow_hover(false),
            );
            if !histogram.is_empty() {
                plot_ui.bar_chart(
                    BarChart::new("Momentum", histogram)
                        .color(LIME)
                        .allow_hover(false),
                );
            }
            add_state_points(plot_ui, "No squeeze", no_squeeze, NO_SQUEEZE_COLOR);
            add_state_points(plot_ui, "Squeeze active", squeeze_on, SQUEEZE_ON_COLOR);
            add_state_points(plot_ui, "Squeeze released", squeeze_off, SQUEEZE_OFF_COLOR);
            add_divergences(plot_ui, &data.points);
            plot_ui.response().hover_pos()
        });
    shared::show_time_tag(
        ui,
        &plot_response.transform,
        plot_response.inner,
        chart_rect,
    );
}

fn show_latest_values(ui: &mut egui::Ui, data: &SqueezeIndicatorData) {
    let latest = data.points.iter().rev().find(|point| point.value.is_some());
    let latest_state = data.points.last().map(|point| point.state);
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(format!("SQZMOM · BB {KC_LENGTH} ×2 / KC {KC_LENGTH} ×1.5"))
                .color(GRID)
                .small(),
        );
        if let Some(point) = latest {
            ui.separator();
            ui.label(egui::RichText::new("Momentum").color(GRID).small());
            ui.label(
                egui::RichText::new(format_momentum(point.value.unwrap_or_default()))
                    .color(momentum_color(
                        point
                            .histogram_color
                            .unwrap_or(SqueezeMomentumColor::RisingNegative),
                    ))
                    .monospace()
                    .small(),
            );
        }
        if let Some(state) = latest_state {
            ui.separator();
            let (label, color) = state_label(state);
            ui.label(egui::RichText::new(label).color(color).small());
        }
        ui.separator();
        ui.label(
            egui::RichText::new("Bullish divergence")
                .color(LIME)
                .small(),
        );
        ui.label(
            egui::RichText::new("Bearish divergence")
                .color(BEARISH_COLOR)
                .small(),
        );
    });
}

fn format_momentum(value: f64) -> String {
    if value == 0.0 {
        return "0".to_owned();
    }

    let mut formatted = format!("{value:.12}");
    if let Some(decimal_point) = formatted.find('.') {
        while formatted.ends_with('0') {
            formatted.pop();
        }
        if formatted.len() == decimal_point + 1 {
            formatted.pop();
        }
    }
    formatted
}

fn points_for_state(points: &[SqueezePoint], state: SqueezeState) -> Vec<[f64; 2]> {
    points
        .iter()
        .filter(|point| point.state == state)
        .map(|point| [point.time, 0.0])
        .collect()
}

fn add_state_points(
    plot_ui: &mut egui_plot::PlotUi<'_>,
    name: &str,
    points: Vec<[f64; 2]>,
    color: Color32,
) {
    if !points.is_empty() {
        plot_ui.points(
            Points::new(name, PlotPoints::from(points))
                .shape(MarkerShape::Cross)
                .radius(3.5)
                .color(color)
                .allow_hover(false),
        );
    }
}

fn add_divergences(plot_ui: &mut egui_plot::PlotUi<'_>, points: &[SqueezePoint]) {
    for (index, point) in points.iter().enumerate() {
        let Some(value) = point.value else {
            continue;
        };
        if let Some(from) = point.bullish_divergence_from {
            plot_ui.line(
                Line::new(
                    "Bullish divergence",
                    PlotPoints::from(vec![from, [point.time, value]]),
                )
                .id(("squeeze-bullish-divergence", index))
                .color(LIME)
                .width(2.0)
                .allow_hover(false),
            );
        }
        if let Some(from) = point.bearish_divergence_from {
            plot_ui.line(
                Line::new(
                    "Bearish divergence",
                    PlotPoints::from(vec![from, [point.time, value]]),
                )
                .id(("squeeze-bearish-divergence", index))
                .color(BEARISH_COLOR)
                .width(2.0)
                .allow_hover(false),
            );
        }
    }
}

fn momentum_color(color: SqueezeMomentumColor) -> Color32 {
    match color {
        SqueezeMomentumColor::RisingPositive => LIME,
        SqueezeMomentumColor::FallingPositive => POSITIVE_FADING,
        SqueezeMomentumColor::FallingNegative => BEARISH_COLOR,
        SqueezeMomentumColor::RisingNegative => NEGATIVE_STEADY,
    }
}

fn state_label(state: SqueezeState) -> (&'static str, Color32) {
    match state {
        SqueezeState::NoSqueeze => ("No squeeze", NO_SQUEEZE_COLOR),
        SqueezeState::On => ("Squeeze active", SQUEEZE_ON_COLOR),
        SqueezeState::Off => ("Squeeze released", SQUEEZE_OFF_COLOR),
    }
}

#[cfg(test)]
mod tests {
    use super::format_momentum;

    #[test]
    fn momentum_format_preserves_small_forex_values() {
        assert_eq!(format_momentum(0.00001234), "0.00001234");
        assert_eq!(format_momentum(-0.00001234), "-0.00001234");
        assert_eq!(format_momentum(0.0), "0");
    }

    #[test]
    fn momentum_format_trims_unneeded_trailing_zeroes() {
        assert_eq!(format_momentum(1.25), "1.25");
        assert_eq!(format_momentum(1.0), "1");
    }
}
