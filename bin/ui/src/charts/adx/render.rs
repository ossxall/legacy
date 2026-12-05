use eframe::egui::{self, Color32, Stroke, Vec2b};
use egui_plot::{
    Axis, HLine, HPlacement, Legend, Line, LineStyle, MarkerShape, Plot, PlotBounds, PlotMemory,
    PlotPoints, Points,
};

use crate::{
    app_log::AppLogger,
    charts::shared::{self, show_waiting},
    charts::{AdxIndicatorData, AdxPoint, ChartIndicatorData, ChartKind, IndicatorSnapshot},
    market::ChartSnapshot,
    theme::{GRID, LIME, TEXT, TEXT_MICRO, TEXT_SM},
};

use super::PERIOD;

const ADX_COLOR: Color32 = Color32::from_rgb(147, 112, 219);
const MINUS_DI_COLOR: Color32 = Color32::from_rgb(255, 0, 0);
const REVERSAL_COLOR: Color32 = Color32::from_rgb(255, 215, 0);
const INITIAL_VISIBLE_BARS: usize = 200;
const ADX_FIRST_BAR: usize = (2 * PERIOD - 1) as usize;
const WEAK_TREND_LEVEL: f64 = 20.0;
const SLOPE_ANGLE_SCALE: f64 = 10.0;
const SLOPE_BOX_WIDTH: f32 = 154.0;
const SLOPE_BOX_HEIGHT: f32 = 70.0;
const SLOPE_HISTORY_BOX_WIDTH: f32 = 154.0;
const SLOPE_HISTORY_SAMPLES: usize = 24;
const SLOPE_BOX_GAP: f32 = 6.0;
const DEFAULT_CURVATURE_SAMPLES: usize = 4;
const MIN_CURVATURE_SAMPLES: usize = 3;
const MAX_CURVATURE_SAMPLES: usize = 100;
const FULL_CURVATURE_HEAT_ADX_POINTS: f64 = 5.0;

#[derive(Clone, Copy, Debug, PartialEq)]
struct AdxChartSettings {
    show_plus_di: bool,
    show_minus_di: bool,
    key_level: f64,
    curvature_samples: usize,
}

impl Default for AdxChartSettings {
    fn default() -> Self {
        Self {
            show_plus_di: false,
            show_minus_di: false,
            key_level: 23.0,
            curvature_samples: DEFAULT_CURVATURE_SAMPLES,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct AdxCurvature {
    deviation_adx: f64,
    max_deviation_index: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct AdxSlope {
    previous: f64,
    latest: f64,
    delta: f64,
    elapsed_bars: f64,
    delta_per_bar: f64,
    angle_degrees: f64,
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
        ui.colored_label(MINUS_DI_COLOR, format!("Could not calculate ADX: {error}"));
        return;
    }

    let curvature = calculate_adx_curvature(&data.points, settings.curvature_samples);
    show_latest_values(ui, data, settings, curvature);
    if data.points.iter().all(|point| point.adx.is_none()) {
        ui.label(
            egui::RichText::new(format!(
                "Warming up ADX: {} / {} bars",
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
    let (adx_history, curvature_segment) =
        split_adx_for_curvature(adx, settings.curvature_samples, curvature);
    let curvature_line_name = format!("ADX curvature · last {}", settings.curvature_samples);
    let curvature_color = curvature
        .map(|curvature| curvature_heat_color(curvature_heat_strength(curvature.deviation_adx)));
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

    let plot_height = ui.available_height().max(120.0);
    let available_chart_rect = ui.available_rect_before_wrap();
    let chart_rect = egui::Rect::from_min_size(
        available_chart_rect.min,
        egui::vec2(available_chart_rect.width(), plot_height),
    );
    let plot_response = Plot::new(("adx", feed_id, chart_id))
        .height(plot_height)
        .default_x_bounds(x_min, x_max)
        .default_y_bounds(0.0, 100.0)
        .auto_bounds(Vec2b::new(false, false))
        .link_axis(
            egui::Id::NULL.with(("ohlcv-time-axis", feed_id)),
            Vec2b::new(true, false),
        )
        .set_margin_fraction(egui::Vec2::new(0.05, 0.12))
        .grid_color(GRID)
        .x_grid_spacer(shared::time_grid_spacer)
        .custom_x_axes(vec![shared::time_axis_hints()])
        .custom_y_axes(vec![shared::value_axis_hints(HPlacement::Right)])
        .show_axes(Vec2b::new(true, true))
        .show_x(true)
        .allow_zoom(Vec2b::new(true, true))
        .allow_drag(Vec2b::new(true, true))
        .allow_scroll(Vec2b::new(true, true))
        .allow_axis_zoom_drag(false)
        .allow_boxed_zoom(false)
        .legend(Legend::default().text_style(egui::TextStyle::Small))
        .show(ui, |plot_ui| {
            if let Some((axis, bounds)) = inverted_axis_zoom {
                match axis {
                    Axis::X => plot_ui.set_plot_bounds_x(bounds.range_x()),
                    Axis::Y => plot_ui.set_plot_bounds_y(bounds.range_y()),
                }
            }

            plot_ui.hline(
                HLine::new("Weak trend · 20", WEAK_TREND_LEVEL)
                    .color(GRID)
                    .style(LineStyle::dashed_dense())
                    .allow_hover(false),
            );
            for (name, level) in [("ADX minimum · 0", 0.0), ("ADX maximum · 100", 100.0)] {
                plot_ui.hline(
                    HLine::new(name, level)
                        .color(ADX_COLOR)
                        .width(1.0)
                        .allow_hover(false),
                );
            }
            plot_ui.hline(
                HLine::new(
                    format!("Key level · {:.1}", settings.key_level),
                    settings.key_level,
                )
                .color(TEXT)
                .width(0.5)
                .style(LineStyle::dotted_dense())
                .allow_hover(false),
            );

            add_line(plot_ui, "ADX 14", adx_history, ADX_COLOR);
            if let Some(color) = curvature_color {
                add_line(plot_ui, &curvature_line_name, curvature_segment, color);
            }
            if settings.show_plus_di {
                add_line(plot_ui, "+DI 14", plus_di, LIME);
            }
            if settings.show_minus_di {
                add_line(plot_ui, "-DI 14", minus_di, MINUS_DI_COLOR);
            }
            if !downward_reversals.is_empty() {
                plot_ui.points(
                    Points::new("Bearish reversal ADX", PlotPoints::from(downward_reversals))
                        .shape(MarkerShape::Down)
                        .radius(5.0)
                        .color(REVERSAL_COLOR),
                );
            }
            plot_ui.response().hover_pos()
        });
    shared::show_time_tag(
        ui,
        &plot_response.transform,
        plot_response.inner,
        chart_rect,
    );
    show_slope_compass_box(
        ui,
        *plot_response.transform.frame(),
        latest_adx_slope(&data.points, shared::timeframe_seconds(timeframe)),
        adx_slope_history(&data.points, shared::timeframe_seconds(timeframe)),
        feed_id,
        chart_id,
    );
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
                    "ADX #{chart_id}: +DI display {}",
                    if settings.show_plus_di {
                        "enabled"
                    } else {
                        "disabled"
                    }
                ),
            );
        }
        if ui.checkbox(&mut settings.show_minus_di, "-DI").changed() {
            logger.info(
                Some(feed.to_owned()),
                format!(
                    "ADX #{chart_id}: -DI display {}",
                    if settings.show_minus_di {
                        "enabled"
                    } else {
                        "disabled"
                    }
                ),
            );
        }

        ui.label(egui::RichText::new("Key level").color(TEXT).small());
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
                    "ADX #{chart_id}: Key level set to {:.1}",
                    settings.key_level
                ),
            );
        }
        level_response.on_hover_text("ADX reference level, between 0 and 100");

        ui.label(egui::RichText::new("Curve N").color(ADX_COLOR).small());
        let curvature_response = ui.add(
            egui::DragValue::new(&mut settings.curvature_samples)
                .range(MIN_CURVATURE_SAMPLES..=MAX_CURVATURE_SAMPLES)
                .speed(1.0),
        );
        if curvature_response.drag_stopped() || curvature_response.lost_focus() {
            logger.info(
                Some(feed.to_owned()),
                format!(
                    "ADX #{chart_id}: curvature sample set to {} values",
                    settings.curvature_samples
                ),
            );
        }
        curvature_response
            .on_hover_text("Number of ADX values used to measure curvature (between 3 and 100)");
    });
    ui.ctx()
        .data_mut(|data| data.insert_temp(settings_id, *settings));
}

fn show_latest_values(
    ui: &mut egui::Ui,
    data: &AdxIndicatorData,
    settings: AdxChartSettings,
    curvature: Option<AdxCurvature>,
) {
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
                "strong trend"
            } else if point.adx.unwrap_or_default() >= WEAK_TREND_LEVEL {
                "developing trend"
            } else {
                "weak trend"
            };
            ui.label(egui::RichText::new(strength).color(TEXT).small());
            if settings.show_plus_di && settings.show_minus_di {
                let direction = match (point.plus_di, point.minus_di) {
                    (Some(plus), Some(minus)) if plus > minus => "bullish",
                    (Some(_), Some(_)) => "bearish",
                    _ => "no direction",
                };
                ui.label(
                    egui::RichText::new(format!("· {direction}"))
                        .color(TEXT)
                        .small(),
                );
            }
            ui.separator();
            ui.label(egui::RichText::new(format!("Curve ({})", settings.curvature_samples))
                .color(GRID)
                .small());
            if let Some(curvature) = curvature {
                let heat = curvature_heat_strength(curvature.deviation_adx);
                let response = ui.label(
                    egui::RichText::new(format!("{:+.2} ADX", curvature.deviation_adx))
                        .color(curvature_heat_color(heat))
                        .monospace()
                        .small(),
                );
                let mut explanation = format!(
                    "Maximum vertical deviation from the chord between the endpoints of the last {} values, in ADX points. Positive: upper arc (∩); negative: lower arc (∪). The recent part of the line shifts from purple to red and reaches full red at {:.1} ADX points.",
                    settings.curvature_samples,
                    FULL_CURVATURE_HEAT_ADX_POINTS,
                );
                if let Some(index) = curvature.max_deviation_index {
                    explanation.push_str(&format!(
                        " Largest deviation at point {} of {}.",
                        index + 1,
                        settings.curvature_samples
                    ));
                }
                response.on_hover_text(explanation);
            } else {
                ui.label(egui::RichText::new("—").color(TEXT).small())
                    .on_hover_text("Not enough ADX values to calculate curvature.");
            }
        }
    });
}

fn show_slope_compass_box(
    ui: &mut egui::Ui,
    plot_frame: egui::Rect,
    slope: Option<AdxSlope>,
    slope_history: Vec<[f64; 2]>,
    feed_id: u64,
    chart_id: u64,
) {
    let box_height = SLOPE_BOX_HEIGHT.min(plot_frame.height() - 8.0);
    if plot_frame.width() < SLOPE_BOX_WIDTH + 16.0 || box_height < 58.0 {
        return;
    }

    let box_rect = egui::Rect::from_min_size(
        plot_frame.min + egui::vec2(8.0, 8.0),
        egui::vec2(SLOPE_BOX_WIDTH, box_height),
    );
    let painter = ui.painter().with_clip_rect(plot_frame);
    painter.rect_filled(box_rect, 3.0, Color32::from_rgba_unmultiplied(0, 0, 0, 238));
    painter.rect_stroke(
        box_rect,
        3.0,
        ui.visuals().window_stroke(),
        egui::StrokeKind::Inside,
    );
    paint_slope_compass(&painter, box_rect, slope);

    let text_left = box_rect.left() + 60.0;
    let text_font = egui::FontId::proportional(TEXT_SM);
    painter.text(
        egui::pos2(text_left, box_rect.top() + 13.0),
        egui::Align2::LEFT_CENTER,
        "ADX slope",
        text_font.clone(),
        GRID,
    );
    if let Some(slope) = slope {
        painter.text(
            egui::pos2(text_left, box_rect.top() + 34.0),
            egui::Align2::LEFT_CENTER,
            format!("{:+.1}°", slope.angle_degrees),
            egui::FontId::monospace(TEXT_SM),
            ADX_COLOR,
        );
        painter.text(
            egui::pos2(text_left, box_rect.top() + 54.0),
            egui::Align2::LEFT_CENTER,
            format!("Δ/bar {:+.2}", slope.delta_per_bar),
            egui::FontId::monospace(TEXT_SM),
            TEXT,
        );
    } else {
        painter.text(
            egui::pos2(text_left, box_rect.top() + 38.0),
            egui::Align2::LEFT_CENTER,
            "Waiting ADX",
            text_font,
            GRID,
        );
    }

    let explanation = slope.map_or_else(
        || "Waiting for two valid ADX values.".to_owned(),
        |slope| {
            format!(
                "Center: penultimate ADX {:.2}; latest ADX {:.2}; total change {:+.2} across {:.2} bars ({:+.2} ADX per bar). Angle uses atan(per-bar change / 10), so 10 ADX points per bar equal 45°.",
                slope.previous,
                slope.latest,
                slope.delta,
                slope.elapsed_bars,
                slope.delta_per_bar,
            )
        },
    );
    let box_id = ui.make_persistent_id(egui::IdSalt::new(("adx-slope-compass", feed_id, chart_id)));
    ui.interact(box_rect, box_id, egui::Sense::hover())
        .on_hover_text(explanation);

    let history_box_min = egui::pos2(box_rect.right() + SLOPE_BOX_GAP, box_rect.top());
    let history_box_rect = egui::Rect::from_min_size(
        history_box_min,
        egui::vec2(SLOPE_HISTORY_BOX_WIDTH, box_height),
    );
    if plot_frame.right() - history_box_rect.right() >= 8.0 {
        paint_slope_history(
            &painter,
            history_box_rect,
            &slope_history,
            ui.visuals().window_stroke(),
        );
        let latest_angle = slope_history.last().map(|point| point[1]).map_or_else(
            || "Waiting for ADX history.".to_owned(),
            |angle| format!("Each point is the ADX slope angle per bar. Latest: {angle:+.1}°."),
        );
        let history_id =
            ui.make_persistent_id(egui::IdSalt::new(("adx-slope-history", feed_id, chart_id)));
        ui.interact(history_box_rect, history_id, egui::Sense::hover())
            .on_hover_text(latest_angle);
    }
}

fn paint_slope_history(
    painter: &egui::Painter,
    rect: egui::Rect,
    history: &[[f64; 2]],
    border_stroke: Stroke,
) {
    painter.rect_filled(rect, 3.0, Color32::from_rgba_unmultiplied(0, 0, 0, 238));
    painter.rect_stroke(rect, 3.0, border_stroke, egui::StrokeKind::Inside);

    painter.text(
        egui::pos2(rect.left() + 8.0, rect.top() + 12.0),
        egui::Align2::LEFT_CENTER,
        "Slope history",
        egui::FontId::proportional(TEXT_MICRO),
        GRID,
    );
    if let Some([_, latest_angle]) = history.last() {
        painter.text(
            egui::pos2(rect.right() - 8.0, rect.top() + 12.0),
            egui::Align2::RIGHT_CENTER,
            format!("{latest_angle:+.1}°"),
            egui::FontId::monospace(TEXT_MICRO),
            ADX_COLOR,
        );
    }

    let graph_rect = egui::Rect::from_min_max(
        egui::pos2(rect.left() + 8.0, rect.top() + 23.0),
        egui::pos2(rect.right() - 8.0, rect.bottom() - 7.0),
    );
    let (Some([first_time, _]), Some([last_time, _])) = (history.first(), history.last()) else {
        painter.line_segment(
            [
                egui::pos2(graph_rect.left(), graph_rect.center().y),
                egui::pos2(graph_rect.right(), graph_rect.center().y),
            ],
            Stroke::new(0.75, GRID),
        );
        return;
    };
    let time_span = last_time - first_time;
    let (angle_min, angle_max) = slope_history_angle_bounds(history);
    let to_screen = |[time, angle]: [f64; 2]| {
        let x_fraction = if time_span > 0.0 {
            ((time - first_time) / time_span).clamp(0.0, 1.0) as f32
        } else {
            1.0
        };
        let y_fraction = ((angle - angle_min) / (angle_max - angle_min)) as f32;
        egui::pos2(
            graph_rect.left() + graph_rect.width() * x_fraction,
            graph_rect.bottom() - graph_rect.height() * y_fraction,
        )
    };
    if angle_min <= 0.0 && angle_max >= 0.0 {
        let zero_y = to_screen([*first_time, 0.0]).y;
        painter.line_segment(
            [
                egui::pos2(graph_rect.left(), zero_y),
                egui::pos2(graph_rect.right(), zero_y),
            ],
            Stroke::new(0.75, GRID),
        );
    }

    let screen_points = history.iter().copied().map(to_screen).collect::<Vec<_>>();
    for pair in screen_points.windows(2) {
        painter.line_segment([pair[0], pair[1]], Stroke::new(1.5, ADX_COLOR));
    }
}

fn slope_history_angle_bounds(history: &[[f64; 2]]) -> (f64, f64) {
    let Some((first, rest)) = history.split_first() else {
        return (-10.0, 10.0);
    };
    let (angle_min, angle_max) = rest.iter().fold((first[1], first[1]), |(min, max), point| {
        (min.min(point[1]), max.max(point[1]))
    });
    let padding = ((angle_max - angle_min) * 0.15).max(2.0);
    (angle_min - padding, angle_max + padding)
}

fn paint_slope_compass(painter: &egui::Painter, rect: egui::Rect, slope: Option<AdxSlope>) {
    let center = egui::pos2(rect.left() + 31.0, rect.center().y);
    let radius = (rect.height() * 0.38).min(26.0);
    painter.circle_filled(center, radius, Color32::BLACK);
    painter.circle_stroke(center, radius, Stroke::new(1.0, GRID));

    for degrees in [-90.0_f32, -45.0, 0.0, 45.0, 90.0] {
        let angle = degrees.to_radians();
        let outer = center + egui::vec2(angle.cos(), -angle.sin()) * (radius - 1.0);
        let tick_length = if degrees == 0.0 { 5.0 } else { 3.0 };
        let inner = center + egui::vec2(angle.cos(), -angle.sin()) * (radius - tick_length);
        painter.line_segment([inner, outer], Stroke::new(1.0, GRID));
    }

    if let Some(slope) = slope {
        let angle = (slope.angle_degrees as f32).to_radians();
        let needle = egui::vec2(angle.cos(), -angle.sin()) * (radius - 8.0);
        painter.line_segment(
            [center, center + needle],
            Stroke::new(1.5, slope_needle_color(slope.angle_degrees)),
        );
    }
    painter.circle_filled(center, 2.5, TEXT);
}

fn slope_needle_color(angle_degrees: f64) -> Color32 {
    if angle_degrees < 0.0 {
        MINUS_DI_COLOR
    } else {
        LIME
    }
}

fn latest_adx_slope(points: &[AdxPoint], timeframe_seconds: f64) -> Option<AdxSlope> {
    let mut latest_values = points.iter().rev().filter_map(|point| {
        point
            .adx
            .filter(|value| value.is_finite())
            .map(|adx| (point.time, adx))
    });
    let (latest_time, latest) = latest_values.next()?;
    let (previous_time, previous) = latest_values.next()?;
    slope_between(
        (previous_time, previous),
        (latest_time, latest),
        timeframe_seconds,
    )
}

fn adx_slope_history(points: &[AdxPoint], timeframe_seconds: f64) -> Vec<[f64; 2]> {
    let values = points
        .iter()
        .filter_map(|point| {
            point
                .adx
                .filter(|value| value.is_finite())
                .map(|adx| (point.time, adx))
        })
        .collect::<Vec<_>>();
    let mut history = values
        .windows(2)
        .filter_map(|pair| {
            let slope = slope_between(pair[0], pair[1], timeframe_seconds)?;
            Some([pair[1].0, slope.angle_degrees])
        })
        .collect::<Vec<_>>();
    if history.len() > SLOPE_HISTORY_SAMPLES {
        history.drain(..history.len() - SLOPE_HISTORY_SAMPLES);
    }
    history
}

fn slope_between(
    (previous_time, previous): (f64, f64),
    (latest_time, latest): (f64, f64),
    timeframe_seconds: f64,
) -> Option<AdxSlope> {
    let elapsed_seconds = latest_time - previous_time;
    if !latest_time.is_finite()
        || !previous_time.is_finite()
        || !timeframe_seconds.is_finite()
        || timeframe_seconds <= 0.0
        || !elapsed_seconds.is_finite()
        || elapsed_seconds <= 0.0
    {
        return None;
    }

    let elapsed_bars = elapsed_seconds / timeframe_seconds;
    if !elapsed_bars.is_finite() || elapsed_bars <= 0.0 {
        return None;
    }

    let delta = latest - previous;
    let delta_per_bar = delta / elapsed_bars;

    Some(AdxSlope {
        previous,
        latest,
        delta,
        elapsed_bars,
        delta_per_bar,
        angle_degrees: delta_per_bar.atan2(SLOPE_ANGLE_SCALE).to_degrees(),
    })
}

fn calculate_adx_curvature(points: &[AdxPoint], sample_count: usize) -> Option<AdxCurvature> {
    if sample_count < MIN_CURVATURE_SAMPLES {
        return None;
    }

    // ADX values are contiguous after their warmup. Walk backward to use only
    // the configured tail, then scan it again without allocating a temporary Vec.
    let values = || {
        points
            .iter()
            .rev()
            .filter_map(|point| point.adx.map(|adx| (point.time, adx)))
    };
    let (newest_time, newest) = values().next()?;
    let (oldest_time, oldest) = values().nth(sample_count - 1)?;
    let time_span = newest_time - oldest_time;
    if !oldest_time.is_finite()
        || !newest_time.is_finite()
        || !time_span.is_finite()
        || time_span <= 0.0
        || !oldest.is_finite()
        || !newest.is_finite()
    {
        return None;
    }

    // Measure vertical distance from the chord at each point's actual plot
    // timestamp, in ADX points. This remains correct when bars have time gaps.
    let adx_change = newest - oldest;
    let mut max_deviation = 0.0_f64;
    let mut max_deviation_index = None;
    for (reverse_index, (time, value)) in values().take(sample_count).enumerate() {
        if !time.is_finite() || !value.is_finite() {
            return None;
        }
        let index = sample_count - 1 - reverse_index;
        let chord_value = oldest + adx_change * ((time - oldest_time) / time_span);
        let deviation = value - chord_value;
        let magnitude = deviation.abs();
        if magnitude > max_deviation.abs()
            || (magnitude == max_deviation.abs()
                && max_deviation_index.is_some_and(|previous| index < previous))
        {
            max_deviation = deviation;
            max_deviation_index = Some(index);
        }
    }

    Some(AdxCurvature {
        deviation_adx: max_deviation,
        max_deviation_index,
    })
}

fn curvature_heat_strength(deviation_adx: f64) -> f32 {
    (deviation_adx.abs() / FULL_CURVATURE_HEAT_ADX_POINTS).clamp(0.0, 1.0) as f32
}

fn split_adx_for_curvature(
    mut points: Vec<[f64; 2]>,
    sample_count: usize,
    curvature: Option<AdxCurvature>,
) -> (Vec<[f64; 2]>, Vec<[f64; 2]>) {
    if curvature.is_none() || sample_count < MIN_CURVATURE_SAMPLES || points.len() < sample_count {
        return (points, Vec::new());
    }

    let start = points.len() - sample_count;
    let segment = points.split_off(start);
    if let Some(first_segment_point) = segment.first().copied() {
        // Keep a shared endpoint so the recolored tail joins the purple history.
        points.push(first_segment_point);
    }
    (points, segment)
}

fn curvature_heat_color(strength: f32) -> Color32 {
    let strength = strength.clamp(0.0, 1.0);
    let channel = |start: u8, end: u8| {
        (f32::from(start) + (f32::from(end) - f32::from(start)) * strength).round() as u8
    };
    Color32::from_rgb(
        channel(ADX_COLOR.r(), 255),
        channel(ADX_COLOR.g(), 0),
        channel(ADX_COLOR.b(), 0),
    )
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
    use eframe::egui::Color32;

    use crate::charts::AdxPoint;

    use super::{
        adx_slope_history, calculate_adx_curvature, curvature_heat_color, curvature_heat_strength,
        latest_adx_slope, slope_history_angle_bounds, slope_needle_color, split_adx_for_curvature,
        AdxChartSettings, AdxCurvature, ADX_COLOR, LIME, MINUS_DI_COLOR, SLOPE_HISTORY_SAMPLES,
    };

    #[test]
    fn directional_lines_and_curvature_settings_have_expected_defaults() {
        assert_eq!(
            AdxChartSettings::default(),
            AdxChartSettings {
                show_plus_di: false,
                show_minus_di: false,
                key_level: 23.0,
                curvature_samples: 4,
            }
        );
    }

    #[test]
    fn curvature_measures_signed_vertical_deviation_in_adx_points() {
        let peak = adx_points(&[10.0, 10.0, 12.0, 10.0, 10.0]);
        let curvature = calculate_adx_curvature(&peak, 5).unwrap();
        assert_eq!(curvature.deviation_adx, 2.0);
        assert_eq!(curvature.max_deviation_index, Some(2));

        let trough = adx_points(&[12.0, 10.0, 10.0, 10.0, 12.0]);
        let curvature = calculate_adx_curvature(&trough, 5).unwrap();
        assert_eq!(curvature.deviation_adx, -2.0);
        assert_eq!(curvature.max_deviation_index, Some(1));
    }

    #[test]
    fn curvature_uses_only_the_latest_samples_and_returns_zero_for_a_straight_line() {
        let points = adx_points(&[30.0, 10.0, 11.0, 12.0, 13.0, 14.0]);
        let curvature = calculate_adx_curvature(&points, 5).unwrap();
        assert_eq!(curvature.deviation_adx, 0.0);
        assert_eq!(curvature.max_deviation_index, None);
    }

    #[test]
    fn curvature_uses_actual_plot_timestamps_when_bar_spacing_is_irregular() {
        let points = [
            AdxPoint {
                time: 0.0,
                adx: Some(0.0),
                plus_di: None,
                minus_di: None,
                downward_reversal: false,
            },
            AdxPoint {
                time: 0.1,
                adx: Some(0.0),
                plus_di: None,
                minus_di: None,
                downward_reversal: false,
            },
            AdxPoint {
                time: 1.0,
                adx: Some(10.0),
                plus_di: None,
                minus_di: None,
                downward_reversal: false,
            },
        ];

        let curvature = calculate_adx_curvature(&points, 3).unwrap();

        assert!((curvature.deviation_adx + 1.0).abs() < 1.0e-12);
        assert_eq!(curvature.max_deviation_index, Some(1));
    }

    #[test]
    fn heat_color_moves_from_adx_purple_to_red_as_deviation_grows() {
        assert_eq!(curvature_heat_strength(0.0), 0.0);
        assert_eq!(curvature_heat_strength(2.5), 0.5);
        assert_eq!(curvature_heat_strength(5.0), 1.0);
        assert_eq!(curvature_heat_strength(-10.0), 1.0);

        assert_eq!(curvature_heat_color(0.0), ADX_COLOR);
        assert_eq!(curvature_heat_color(1.0), Color32::RED);
        let midpoint = curvature_heat_color(0.5);
        assert!(midpoint.r() > ADX_COLOR.r());
        assert!(midpoint.g() < ADX_COLOR.g());
        assert!(midpoint.b() < ADX_COLOR.b());
    }

    #[test]
    fn curvature_color_segment_covers_the_latest_n_points_and_shares_its_boundary() {
        let points = (0..6)
            .map(|index| [index as f64, 10.0 + index as f64])
            .collect();
        let curvature = Some(AdxCurvature {
            deviation_adx: 2.0,
            max_deviation_index: Some(2),
        });

        let (history, segment) = split_adx_for_curvature(points, 3, curvature);

        assert_eq!(
            history,
            [[0.0, 10.0], [1.0, 11.0], [2.0, 12.0], [3.0, 13.0]]
        );
        assert_eq!(segment, [[3.0, 13.0], [4.0, 14.0], [5.0, 15.0]]);
    }

    #[test]
    fn adx_line_stays_whole_until_curvature_can_be_measured() {
        let points = vec![[0.0, 10.0], [1.0, 12.0]];
        let (history, segment) = split_adx_for_curvature(points.clone(), 5, None);

        assert_eq!(history, points);
        assert!(segment.is_empty());
    }

    #[test]
    fn curvature_requires_at_least_three_available_samples() {
        let points = adx_points(&[10.0, 12.0]);
        assert_eq!(calculate_adx_curvature(&points, 2), None);
        assert_eq!(calculate_adx_curvature(&points, 3), None);
    }

    #[test]
    fn slope_compass_uses_the_last_two_adx_values_and_preserves_direction() {
        let rising = latest_adx_slope(&adx_points(&[20.0, 30.0]), 1.0).unwrap();
        assert_eq!(rising.previous, 20.0);
        assert_eq!(rising.latest, 30.0);
        assert_eq!(rising.delta, 10.0);
        assert_eq!(rising.elapsed_bars, 1.0);
        assert_eq!(rising.delta_per_bar, 10.0);
        assert!((rising.angle_degrees - 45.0).abs() < 1.0e-12);

        let falling = latest_adx_slope(&adx_points(&[30.0, 20.0]), 1.0).unwrap();
        assert!((falling.angle_degrees + 45.0).abs() < 1.0e-12);

        let flat = latest_adx_slope(&adx_points(&[20.0, 20.0]), 1.0).unwrap();
        assert_eq!(flat.angle_degrees, 0.0);
    }

    #[test]
    fn slope_compass_needle_turns_red_only_below_zero() {
        assert_eq!(slope_needle_color(-0.1), MINUS_DI_COLOR);
        assert_eq!(slope_needle_color(0.0), LIME);
        assert_eq!(slope_needle_color(0.1), LIME);
    }

    #[test]
    fn slope_compass_skips_unavailable_adx_values() {
        let mut points = adx_points(&[20.0, 25.0, 30.0]);
        points[2].adx = None;

        let slope = latest_adx_slope(&points, 1.0).unwrap();

        assert_eq!(slope.previous, 20.0);
        assert_eq!(slope.latest, 25.0);
    }

    #[test]
    fn slope_compass_normalizes_change_by_elapsed_bars() {
        let mut points = adx_points(&[20.0, 30.0]);
        points[1].time = 3.0;

        let slope = latest_adx_slope(&points, 1.0).unwrap();

        assert_eq!(slope.delta, 10.0);
        assert_eq!(slope.elapsed_bars, 3.0);
        assert!((slope.delta_per_bar - 10.0 / 3.0).abs() < 1.0e-12);
        assert!((slope.angle_degrees - 18.43494882292201).abs() < 1.0e-12);
    }

    #[test]
    fn slope_history_tracks_clock_angles_and_actual_elapsed_bars() {
        let mut points = adx_points(&[20.0, 30.0, 20.0]);
        points[2].time = 3.0;

        let history = adx_slope_history(&points, 1.0);
        let latest = latest_adx_slope(&points, 1.0).unwrap();

        assert_eq!(history.len(), 2);
        assert_eq!(history[0][0], 1.0);
        assert_eq!(history[0][1], 45.0);
        assert_eq!(history[1][0], 3.0);
        assert!((history[1][1] - latest.angle_degrees).abs() < 1.0e-12);
        assert!((history[1][1] + 26.56505117707799).abs() < 1.0e-12);
    }

    #[test]
    fn slope_history_keeps_only_the_latest_samples() {
        let values = (0..=SLOPE_HISTORY_SAMPLES)
            .map(|index| index as f64)
            .collect::<Vec<_>>();

        let history = adx_slope_history(&adx_points(&values), 1.0);

        assert_eq!(history.len(), SLOPE_HISTORY_SAMPLES);
        assert_eq!(history.first().unwrap()[0], 1.0);
        assert_eq!(history.last().unwrap()[0], SLOPE_HISTORY_SAMPLES as f64);
    }

    #[test]
    fn slope_history_zooms_to_recent_angle_range_with_padding() {
        let history = [[1.0, 10.0], [2.0, 20.0]];

        assert_eq!(slope_history_angle_bounds(&history), (8.0, 22.0));
        assert_eq!(slope_history_angle_bounds(&[]), (-10.0, 10.0));
    }

    fn adx_points(values: &[f64]) -> Vec<AdxPoint> {
        values
            .iter()
            .enumerate()
            .map(|(index, adx)| AdxPoint {
                time: index as f64,
                adx: Some(*adx),
                plus_di: None,
                minus_di: None,
                downward_reversal: false,
            })
            .collect()
    }
}
