use eframe::egui::{self, Color32, Vec2b};
use egui_plot::{HLine, Line, Plot, PlotPoints};

use crate::{
    app_log::AppLogger,
    charts::shared::{self, show_waiting},
    charts::{ChartIndicatorData, ChartKind, IndicatorSnapshot, RsiIndicatorData, RsiPoint},
    market::ChartSnapshot,
    theme::{GRID, LIME, MUTED},
};

use super::RSI_PERIOD;

const RSI_COLOR: Color32 = Color32::from_rgb(147, 112, 219);
const BEARISH_COLOR: Color32 = Color32::from_rgb(255, 0, 0);
const OVERSOLD: f64 = 30.0;
const OVERBOUGHT: f64 = 70.0;
const INITIAL_VISIBLE_BARS: usize = 200;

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
    if bars.is_empty() || indicator_snapshot.source_generation > snapshot.generation {
        show_waiting(ui);
        return;
    }

    let Some(ChartIndicatorData::Rsi(data)) = indicator_snapshot.charts.get(&ChartKind::Rsi) else {
        show_waiting(ui);
        return;
    };

    show_latest_value(ui, data);
    if data.points.is_empty() {
        ui.label(
            egui::RichText::new(format!(
                "Warming up RSI: {} / {} bars",
                bars.len().min(super::WARMUP_BARS as usize),
                super::WARMUP_BARS
            ))
            .color(MUTED)
            .small(),
        );
    }

    let first_visible_bar = bars.len().saturating_sub(INITIAL_VISIBLE_BARS);
    let (x_min, x_max) = shared::x_bounds(
        &bars[first_visible_bar..],
        shared::timeframe_seconds(timeframe),
    );
    let points = data
        .points
        .iter()
        .map(|point| [point.timestamp_ms as f64 / 1_000.0, point.value])
        .collect::<Vec<_>>();

    let plot_height = ui.available_height().max(100.0);
    let available_chart_rect = ui.available_rect_before_wrap();
    let chart_rect = egui::Rect::from_min_size(
        available_chart_rect.min,
        egui::vec2(available_chart_rect.width(), plot_height),
    );
    let inverted_axis_zoom =
        shared::reverse_axis_zoom_drag(ui, ("rsi", feed_id, chart_id), plot_height);
    let plot_response = Plot::new(("rsi", feed_id, chart_id))
        .height(plot_height)
        .default_x_bounds(x_min, x_max)
        .default_y_bounds(0.0, 100.0)
        .auto_bounds(Vec2b::new(false, false))
        .include_y(0.0)
        .include_y(100.0)
        .link_axis(
            egui::Id::NULL.with(("ohlcv-time-axis", feed_id)),
            Vec2b::new(true, false),
        )
        .set_margin_fraction(egui::Vec2::new(0.05, 0.12))
        .grid_color(GRID)
        .x_grid_spacer(shared::time_grid_spacer)
        .custom_x_axes(vec![shared::time_axis_hints()])
        .custom_y_axes(vec![shared::formatted_value_axis_hints(
            egui_plot::HPlacement::Right,
            |mark, _range| format!("{:.0}", mark.value),
        )])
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

            for (name, level, color) in [
                (format!("Oversold · {OVERSOLD:.0}"), OVERSOLD, LIME),
                (
                    "RSI middle · 50".to_owned(),
                    50.0,
                    GRID.linear_multiply(0.65),
                ),
                (
                    format!("Overbought · {OVERBOUGHT:.0}"),
                    OVERBOUGHT,
                    BEARISH_COLOR,
                ),
            ] {
                plot_ui.hline(
                    HLine::new(name, level)
                        .color(color)
                        .width(1.0)
                        .allow_hover(false),
                );
            }

            if !points.is_empty() {
                plot_ui.line(
                    Line::new(format!("RSI {RSI_PERIOD}"), PlotPoints::from(points))
                        .color(RSI_COLOR)
                        .width(1.8),
                );
            }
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

fn add_divergences(plot_ui: &mut egui_plot::PlotUi<'_>, points: &[RsiPoint]) {
    for (index, point) in points.iter().enumerate() {
        let current = [point.timestamp_ms as f64 / 1_000.0, point.value];
        if let Some(from) = point.bullish_divergence_from {
            plot_ui.line(
                Line::new(
                    "Bullish divergence RSI",
                    PlotPoints::from(vec![from, current]),
                )
                .id(("rsi-bullish-divergence", index))
                .color(LIME)
                .width(2.0)
                .allow_hover(false),
            );
        }
        if let Some(from) = point.bearish_divergence_from {
            plot_ui.line(
                Line::new(
                    "Bearish divergence RSI",
                    PlotPoints::from(vec![from, current]),
                )
                .id(("rsi-bearish-divergence", index))
                .color(BEARISH_COLOR)
                .width(2.0)
                .allow_hover(false),
            );
        }
    }
}

fn show_latest_value(ui: &mut egui::Ui, data: &RsiIndicatorData) {
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(format!("RSI · TA-Lib · {RSI_PERIOD}"))
                .color(RSI_COLOR)
                .small()
                .strong(),
        );
        if let Some(point) = data.points.last() {
            ui.separator();
            ui.label(egui::RichText::new("Current").color(MUTED).small());
            ui.label(
                egui::RichText::new(format!("{:.2}", point.value))
                    .color(RSI_COLOR)
                    .monospace()
                    .small()
                    .strong(),
            );
        }
        ui.separator();
        ui.label(egui::RichText::new("30 · 50 · 70").color(GRID).small());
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
