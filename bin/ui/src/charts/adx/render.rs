use eframe::egui::{self, Color32, Vec2b};
use egui_plot::{
    Axis, HLine, HPlacement, Legend, Line, LineStyle, MarkerShape, Plot, PlotBounds, PlotMemory,
    PlotPoints, Points,
};

use crate::{
    app_log::AppLogger,
    charts::shared::{self, show_waiting},
    charts::{AdxIndicatorData, ChartIndicatorData, ChartKind, IndicatorSnapshot},
    market::ChartSnapshot,
    theme::{GRID, LIME, TEXT},
};

use super::PERIOD;

const ADX_COLOR: Color32 = Color32::from_rgb(147, 112, 219);
const MINUS_DI_COLOR: Color32 = Color32::from_rgb(255, 0, 0);
const REVERSAL_COLOR: Color32 = Color32::from_rgb(255, 215, 0);
const INITIAL_VISIBLE_BARS: usize = 200;
const ADX_FIRST_BAR: usize = (2 * PERIOD - 1) as usize;
const WEAK_TREND_LEVEL: f64 = 20.0;

#[derive(Clone, Copy, Debug, PartialEq)]
struct AdxChartSettings {
    show_plus_di: bool,
    show_minus_di: bool,
    key_level: f64,
}

impl Default for AdxChartSettings {
    fn default() -> Self {
        Self {
            show_plus_di: false,
            show_minus_di: false,
            key_level: 23.0,
        }
    }
}

pub fn show(
    ui: &mut egui::Ui,
    chart_id: u64,
    feed_id: u64,
    feed: &str,
    timeframe: &str,
    snapshot: &ChartSnapshot,
    indicator_snapshot: &IndicatorSnapshot,
    logger: &AppLogger,
) {
    let settings_id = ui.make_persistent_id(egui::IdSalt::new(("adx-settings", feed_id, chart_id)));
    let mut settings = ui
        .ctx()
        .data(|data| data.get_temp::<AdxChartSettings>(settings_id))
        .unwrap_or_default();
    show_settings(ui, &mut settings, settings_id, chart_id, feed, logger);

    let bars = &snapshot.bars;
    if bars.is_empty() {
        show_waiting(ui);
        return;
    }

    if indicator_snapshot.source_generation > snapshot.generation {
        show_waiting(ui);
        return;
    }

    let Some(ChartIndicatorData::Adx(data)) = indicator_snapshot.charts.get(&ChartKind::Adx) else {
        show_waiting(ui);
        return;
    };
    if let Some(error) = &data.error {
        ui.colored_label(MINUS_DI_COLOR, format!("No se pudo calcular ADX: {error}"));
        return;
    }

    show_latest_values(ui, data, settings);
    if data.points.iter().all(|point| point.adx.is_none()) {
        ui.label(
            egui::RichText::new(format!(
                "Calentando ADX: {} / {} barras",
                bars.len().min(ADX_FIRST_BAR + 1),
                ADX_FIRST_BAR + 1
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
    let inverted_axis_zoom = reverse_axis_zoom_drag(ui, feed_id, chart_id);
    let adx = data
        .points
        .iter()
        .filter_map(|point| point.adx.map(|value| [point.time, value]))
        .collect::<Vec<_>>();
    let plus_di = data
        .points
        .iter()
        .filter_map(|point| {
            settings
                .show_plus_di
                .then_some(point.plus_di)
                .flatten()
                .map(|value| [point.time, value])
        })
        .collect::<Vec<_>>();
    let minus_di = data
        .points
        .iter()
        .filter_map(|point| {
            settings
                .show_minus_di
                .then_some(point.minus_di)
                .flatten()
                .map(|value| [point.time, value])
        })
        .collect::<Vec<_>>();
    let downward_reversals = data
        .points
        .iter()
        .filter(|point| point.downward_reversal)
        .filter_map(|point| point.adx.map(|adx| [point.time, adx]))
        .collect::<Vec<_>>();

    Plot::new(("adx", feed_id, chart_id))
        .height(ui.available_height().max(120.0))
        .default_x_bounds(x_min, x_max)
        .default_y_bounds(0.0, 100.0)
        .auto_bounds(Vec2b::new(false, false))
        .link_axis(
            egui::Id::NULL.with(("ohlcv-time-axis", feed_id)),
            Vec2b::new(true, false),
        )
        .set_margin_fraction(egui::Vec2::new(0.05, 0.12))
        .grid_color(GRID)
        .y_axis_position(HPlacement::Right)
        .show_axes(Vec2b::new(true, true))
        .show_x(true)
        .allow_zoom(Vec2b::new(true, true))
        .allow_drag(Vec2b::new(true, true))
        .allow_scroll(Vec2b::new(true, true))
        .allow_axis_zoom_drag(false)
        .allow_boxed_zoom(false)
        .legend(Legend::default())
        .show(ui, |plot_ui| {
            if let Some((axis, bounds)) = inverted_axis_zoom {
                match axis {
                    Axis::X => plot_ui.set_plot_bounds_x(bounds.range_x()),
                    Axis::Y => plot_ui.set_plot_bounds_y(bounds.range_y()),
                }
            }

            plot_ui.hline(
                HLine::new("Tendencia débil · 20", WEAK_TREND_LEVEL)
                    .color(GRID)
                    .style(LineStyle::dashed_dense())
                    .allow_hover(false),
            );
            plot_ui.hline(
                HLine::new(
                    format!("Key level · {:.1}", settings.key_level),
                    settings.key_level,
                )
                .color(ADX_COLOR)
                .style(LineStyle::dotted_dense())
                .allow_hover(false),
            );

            add_line(plot_ui, "ADX 14", adx, ADX_COLOR);
            if settings.show_plus_di {
                add_line(plot_ui, "+DI 14", plus_di, LIME);
            }
            if settings.show_minus_di {
                add_line(plot_ui, "-DI 14", minus_di, MINUS_DI_COLOR);
            }
            if !downward_reversals.is_empty() {
                plot_ui.points(
                    Points::new("Reversal bajista ADX", PlotPoints::from(downward_reversals))
                        .shape(MarkerShape::Down)
                        .radius(5.0)
                        .color(REVERSAL_COLOR),
                );
            }
        });
}

fn show_settings(
    ui: &mut egui::Ui,
    settings: &mut AdxChartSettings,
    settings_id: egui::Id,
    chart_id: u64,
    feed: &str,
    logger: &AppLogger,
) {
    ui.horizontal_wrapped(|ui| {
        if ui.checkbox(&mut settings.show_plus_di, "+DI").changed() {
            logger.info(
                Some(feed.to_owned()),
                format!(
                    "ADX #{chart_id}: visualización de +DI {}",
                    if settings.show_plus_di {
                        "activada"
                    } else {
                        "desactivada"
                    }
                ),
            );
        }
        if ui.checkbox(&mut settings.show_minus_di, "-DI").changed() {
            logger.info(
                Some(feed.to_owned()),
                format!(
                    "ADX #{chart_id}: visualización de -DI {}",
                    if settings.show_minus_di {
                        "activada"
                    } else {
                        "desactivada"
                    }
                ),
            );
        }

        ui.label(egui::RichText::new("Key level").color(ADX_COLOR).small());
        let level_response = ui.add(
            egui::DragValue::new(&mut settings.key_level)
                .range(0.0..=100.0)
                .speed(0.2)
                .fixed_decimals(1),
        );
        if level_response.drag_stopped() || level_response.lost_focus() {
            logger.info(
                Some(feed.to_owned()),
                format!(
                    "ADX #{chart_id}: Key level configurado en {:.1}",
                    settings.key_level
                ),
            );
        }
        level_response.on_hover_text("Nivel de referencia ADX, entre 0 y 100");
    });
    ui.ctx()
        .data_mut(|data| data.insert_temp(settings_id, *settings));
}

fn show_latest_values(ui: &mut egui::Ui, data: &AdxIndicatorData, settings: AdxChartSettings) {
    let latest = data.points.iter().rev().find(|point| point.adx.is_some());
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("ADX 14").color(ADX_COLOR).small());
        ui.separator();
        if let Some(point) = latest {
            for (visible, label, value, color) in [
                (true, "ADX", point.adx, ADX_COLOR),
                (settings.show_plus_di, "+DI", point.plus_di, LIME),
                (
                    settings.show_minus_di,
                    "-DI",
                    point.minus_di,
                    MINUS_DI_COLOR,
                ),
            ] {
                if visible {
                    ui.label(egui::RichText::new(label).color(GRID).small());
                    if let Some(value) = value {
                        ui.label(
                            egui::RichText::new(format!("{value:.2}"))
                                .color(color)
                                .monospace()
                                .small(),
                        );
                    } else {
                        ui.label(egui::RichText::new("—").color(TEXT).small());
                    }
                }
            }
            ui.separator();
            let strength = if point.adx.unwrap_or_default() >= settings.key_level {
                "tendencia fuerte"
            } else if point.adx.unwrap_or_default() >= WEAK_TREND_LEVEL {
                "tendencia en desarrollo"
            } else {
                "tendencia débil"
            };
            ui.label(egui::RichText::new(strength).color(TEXT).small());
            if settings.show_plus_di && settings.show_minus_di {
                let direction = match (point.plus_di, point.minus_di) {
                    (Some(plus), Some(minus)) if plus > minus => "alcista",
                    (Some(_), Some(_)) => "bajista",
                    _ => "sin dirección",
                };
                ui.label(
                    egui::RichText::new(format!("· {direction}"))
                        .color(TEXT)
                        .small(),
                );
            }
        }
    });
}

fn add_line(
    plot_ui: &mut egui_plot::PlotUi<'_>,
    name: &str,
    points: Vec<[f64; 2]>,
    color: Color32,
) {
    if !points.is_empty() {
        plot_ui.line(
            Line::new(name, PlotPoints::from(points))
                .color(color)
                .width(2.0)
                .allow_hover(false),
        );
    }
}

fn reverse_axis_zoom_drag(
    ui: &mut egui::Ui,
    feed_id: u64,
    chart_id: u64,
) -> Option<(Axis, PlotBounds)> {
    let plot_id = ui.make_persistent_id(egui::IdSalt::new(("adx", feed_id, chart_id)));
    let previous_transform = PlotMemory::load(ui.ctx(), plot_id)?.transform();
    let plot_rect = *previous_transform.frame();
    let available_rect = ui.available_rect_before_wrap();
    let chart_rect = egui::Rect::from_min_size(
        available_rect.min,
        egui::vec2(available_rect.width(), ui.available_height().max(120.0)),
    );
    let x_axis_rect = egui::Rect::from_min_max(
        egui::pos2(plot_rect.left(), plot_rect.bottom()),
        egui::pos2(plot_rect.right(), chart_rect.bottom()),
    );
    let y_axis_rect = egui::Rect::from_min_max(
        egui::pos2(plot_rect.right(), chart_rect.top()),
        egui::pos2(chart_rect.right(), plot_rect.bottom()),
    );
    let x_axis_response = ui
        .interact(
            x_axis_rect,
            ui.make_persistent_id(("adx-x-axis-zoom", feed_id, chart_id)),
            egui::Sense::drag(),
        )
        .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
    let y_axis_response = ui
        .interact(
            y_axis_rect,
            ui.make_persistent_id(("adx-y-axis-zoom", feed_id, chart_id)),
            egui::Sense::drag(),
        )
        .on_hover_cursor(egui::CursorIcon::ResizeVertical);
    let press_origin = ui.input(|input| input.pointer.press_origin())?;

    let (axis, delta, center) = if x_axis_response.dragged_by(egui::PointerButton::Primary) {
        (
            Axis::X,
            x_axis_response.drag_delta().x,
            egui::pos2(press_origin.x, plot_rect.center().y),
        )
    } else if y_axis_response.dragged_by(egui::PointerButton::Primary) {
        (
            Axis::Y,
            y_axis_response.drag_delta().y,
            egui::pos2(plot_rect.center().x, press_origin.y),
        )
    } else {
        return None;
    };
    if delta == 0.0 {
        return None;
    }

    let zoom_factor = 1.0 + (-0.02 * delta).clamp(-1.0, 1.0);
    let zoom = match axis {
        Axis::X => egui::vec2(zoom_factor, 1.0),
        Axis::Y => egui::vec2(1.0, zoom_factor),
    };
    let mut transform = previous_transform;
    transform.zoom(zoom, center);
    Some((axis, *transform.bounds()))
}

#[cfg(test)]
mod tests {
    use super::AdxChartSettings;

    #[test]
    fn directional_lines_default_to_hidden_and_key_level_defaults_to_23() {
        assert_eq!(
            AdxChartSettings::default(),
            AdxChartSettings {
                show_plus_di: false,
                show_minus_di: false,
                key_level: 23.0,
            }
        );
    }
}
