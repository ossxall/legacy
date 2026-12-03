use eframe::egui::{self, Color32, Vec2b};
use egui_plot::{
    Axis, HLine, HPlacement, Legend, Line, LineStyle, MarkerShape, Plot, PlotBounds, PlotMemory,
    PlotPoints, Points,
};

use crate::{
    app_log::AppLogger,
    charts::shared::{self, show_waiting},
    charts::{AdxIndicatorData, AdxPoint, ChartIndicatorData, ChartKind, IndicatorSnapshot},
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

    let curvature = calculate_adx_curvature(&data.points, settings.curvature_samples);
    show_latest_values(ui, data, settings, curvature);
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
    let (adx_history, curvature_segment) =
        split_adx_for_curvature(adx, settings.curvature_samples, curvature);
    let curvature_line_name = format!("Curvatura ADX · últimos {}", settings.curvature_samples);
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
        .y_axis_position(HPlacement::Right)
        .x_axis_formatter(|mark, range| shared::format_time_axis(mark.value, range))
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
                    Points::new("Reversal bajista ADX", PlotPoints::from(downward_reversals))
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

        ui.label(egui::RichText::new("Curva N").color(ADX_COLOR).small());
        let curvature_response = ui.add(
            egui::DragValue::new(&mut settings.curvature_samples)
                .range(MIN_CURVATURE_SAMPLES..=MAX_CURVATURE_SAMPLES)
                .speed(1.0),
        );
        if curvature_response.drag_stopped() || curvature_response.lost_focus() {
            logger.info(
                Some(feed.to_owned()),
                format!(
                    "ADX #{chart_id}: muestra de curvatura configurada en {} valores",
                    settings.curvature_samples
                ),
            );
        }
        curvature_response
            .on_hover_text("Número de valores ADX usados para medir la curvatura (entre 3 y 100)");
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
            ui.separator();
            ui.label(egui::RichText::new(format!("Curva ({})", settings.curvature_samples))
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
                    "Desviación vertical máxima respecto a la recta entre los extremos de los últimos {} valores, en puntos ADX. Positivo: arco superior (∩); negativo: arco inferior (∪). El tramo reciente de la línea pasa de morado a rojo y alcanza rojo completo en {:.1} puntos ADX.",
                    settings.curvature_samples,
                    FULL_CURVATURE_HEAT_ADX_POINTS,
                );
                if let Some(index) = curvature.max_deviation_index {
                    explanation.push_str(&format!(
                        " Mayor desviación en el punto {} de {}.",
                        index + 1,
                        settings.curvature_samples
                    ));
                }
                response.on_hover_text(explanation);
            } else {
                ui.label(egui::RichText::new("—").color(TEXT).small())
                    .on_hover_text("Se necesitan suficientes valores ADX para calcular la curvatura.");
            }
        }
    });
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
        ADX_COLOR, AdxChartSettings, AdxCurvature, calculate_adx_curvature, curvature_heat_color,
        curvature_heat_strength, split_adx_for_curvature,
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
