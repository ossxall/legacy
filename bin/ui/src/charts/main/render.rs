use eframe::egui::{self, Color32, Shape, Stroke};
use egui_plot::{
    Axis, FilledArea, HPlacement, Line, MarkerShape, Plot, PlotBounds, PlotGeometry, PlotItem,
    PlotItemBase, PlotMemory, PlotPoint, PlotPoints, PlotTransform, PlotUi, Points, Polygon, Text,
};

use std::ops::RangeInclusive;

use crate::{
    app_log::AppLogger,
    charts::shared::{self, show_waiting},
    charts::{ChartIndicatorData, ChartKind, IndicatorSnapshot, WavePoint},
    market::{BarSnapshot, ChartSnapshot, format_exact_decimal},
    theme::{self, EMA_55, EMA_200, GRID, LIME, VOLUME},
};

use super::{INITIAL_VISIBLE_BARS, indicators};

const WAVE_BAND: Color32 = Color32::from_rgb(105, 105, 105);
const WAVE_BUY: Color32 = Color32::from_rgb(0, 255, 0);
const WAVE_SELL: Color32 = Color32::from_rgb(255, 0, 0);
const VOLUME_BAR: Color32 = Color32::from_gray(128);
const RSI_OVERSOLD_COLOR: Color32 = Color32::from_rgb(147, 112, 219);
const RSI_OVERBOUGHT_COLOR: Color32 = Color32::from_rgb(255, 215, 0);
const VOLUME_HEIGHT_FRACTION: f32 = 0.18 * 0.92;
const DEFAULT_PRICE_DECIMALS: usize = 2;
const MAX_PRICE_DECIMALS: usize = 18;

struct VolumeBar {
    time: f64,
    volume: f64,
}

struct VolumeHistogram {
    base: PlotItemBase,
    bars: Vec<VolumeBar>,
    max_volume: f64,
    half_bar_width: f64,
    color: Color32,
}

struct FlatPriceBounds {
    base: PlotItemBase,
    min_price: f64,
    max_price: f64,
}

impl PlotItem for VolumeHistogram {
    fn shapes(&self, _ui: &egui::Ui, transform: &PlotTransform, shapes: &mut Vec<Shape>) {
        let frame = transform.frame();
        if frame.height() <= 0.0 || self.max_volume <= 0.0 {
            return;
        }

        for bar in &self.bars {
            if bar.volume <= 0.0 {
                continue;
            }

            let left = transform.position_from_point_x(bar.time - self.half_bar_width);
            let right = transform.position_from_point_x(bar.time + self.half_bar_width);
            let top = frame.bottom()
                - frame.height() * VOLUME_HEIGHT_FRACTION * (bar.volume / self.max_volume) as f32;
            shapes.push(Shape::convex_polygon(
                vec![
                    egui::pos2(left, frame.bottom()),
                    egui::pos2(right, frame.bottom()),
                    egui::pos2(right, top),
                    egui::pos2(left, top),
                ],
                self.color,
                Stroke::NONE,
            ));
        }
    }

    fn initialize(&mut self, _x_range: RangeInclusive<f64>) {}

    fn color(&self) -> Color32 {
        self.color
    }

    fn geometry(&self) -> PlotGeometry<'_> {
        PlotGeometry::None
    }

    fn bounds(&self) -> PlotBounds {
        PlotBounds::NOTHING
    }

    fn base(&self) -> &PlotItemBase {
        &self.base
    }

    fn base_mut(&mut self) -> &mut PlotItemBase {
        &mut self.base
    }

    fn allow_hover(&self) -> bool {
        false
    }
}

impl PlotItem for FlatPriceBounds {
    fn shapes(&self, _ui: &egui::Ui, _transform: &PlotTransform, _shapes: &mut Vec<Shape>) {}

    fn initialize(&mut self, _x_range: RangeInclusive<f64>) {}

    fn color(&self) -> Color32 {
        Color32::TRANSPARENT
    }

    fn geometry(&self) -> PlotGeometry<'_> {
        PlotGeometry::None
    }

    fn bounds(&self) -> PlotBounds {
        let mut bounds = PlotBounds::NOTHING;
        bounds.extend_with_y(self.min_price);
        bounds.extend_with_y(self.max_price);
        bounds
    }

    fn base(&self) -> &PlotItemBase {
        &self.base
    }

    fn base_mut(&mut self) -> &mut PlotItemBase {
        &mut self.base
    }

    fn allow_hover(&self) -> bool {
        false
    }
}

fn flat_price_bounds(price: f64) -> (f64, f64) {
    let padding = (price.abs() * 0.0001).max(1e-12);
    ((price - padding).max(0.0), price + padding)
}

pub fn show(
    ui: &mut egui::Ui,
    chart_id: u64,
    feed_id: u64,
    feed: &str,
    timeframe: &str,
    price_tick_size: Option<&str>,
    snapshot: &ChartSnapshot,
    indicator_snapshot: &IndicatorSnapshot,
    logger: &AppLogger,
) {
    let bars = &snapshot.bars;
    if bars.is_empty() {
        show_waiting(ui);
        return;
    }
    let live_bar = bars.last().filter(|bar| !bar.is_final);
    let price_decimals = price_decimals_from_tick_size(price_tick_size)
        .unwrap_or_else(|| inferred_price_decimals(bars));

    let main_indicators = (indicator_snapshot.source_generation <= snapshot.generation)
        .then(|| indicator_snapshot.charts.get(&ChartKind::Main))
        .flatten()
        .and_then(|data| match data {
            ChartIndicatorData::Main(main) => Some(main),
            ChartIndicatorData::Adx(_)
            | ChartIndicatorData::Rsi(_)
            | ChartIndicatorData::Squeeze(_) => None,
        });
    let interval = shared::timeframe_seconds(timeframe);
    let fit_to_content = ui
        .horizontal(|ui| {
            if let Some(bar) = live_bar {
                let price_color = if bar.candle.is_bullish() {
                    LIME
                } else {
                    WAVE_SELL
                };
                ui.label(
                    egui::RichText::new(format!(
                        "LIVE · {}",
                        format_price(&bar.exact.close, price_decimals)
                    ))
                    .color(price_color)
                    .small()
                    .strong()
                    .monospace(),
                );
            }
            ui.label(egui::RichText::new("VOL").color(VOLUME).small().strong());
            ui.label(egui::RichText::new("EMA 55").color(EMA_55).small());
            ui.label(egui::RichText::new("EMA 200").color(EMA_200).small());
            ui.label(
                egui::RichText::new("WAVE · BB 20 ×2")
                    .color(WAVE_BAND)
                    .small(),
            );
            ui.label(
                egui::RichText::new(format!("RSI < {}", indicators::RSI_OVERSOLD))
                    .color(RSI_OVERSOLD_COLOR)
                    .small(),
            );
            ui.label(
                egui::RichText::new(format!("RSI > {}", indicators::RSI_OVERBOUGHT))
                    .color(RSI_OVERBOUGHT_COLOR)
                    .small(),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.button("Fit view")
                    .on_hover_text("Show the entire loaded history and fit the scale")
                    .clicked()
            })
            .inner
        })
        .inner;
    if fit_to_content {
        logger.info(
            Some(feed.to_owned()),
            "Chart view fitted to the loaded history",
        );
    }

    let first_visible_bar = bars.len().saturating_sub(INITIAL_VISIBLE_BARS);
    let initial_visible_bars = &bars[first_visible_bar..];
    let (x_min, x_max) = shared::x_bounds(initial_visible_bars, interval);
    let (all_x_min, all_x_max) = shared::x_bounds(bars, interval);
    let x_link = egui::Id::NULL.with(("ohlcv-time-axis", feed_id));
    let half_bar_width = interval * 0.24;
    let inverted_axis_zoom = if fit_to_content {
        None
    } else {
        reverse_axis_zoom_drag(ui, feed_id, chart_id)
    };

    let (x_min, x_max) = if fit_to_content {
        (all_x_min, all_x_max)
    } else {
        (x_min, x_max)
    };
    let latest_price = bars
        .last()
        .map(|bar| bar.candle.close)
        .filter(|price| price.is_finite() && *price > 0.0);
    let price_tag_galley = bars.last().map(|bar| {
        ui.painter().layout_no_wrap(
            format_price(&bar.exact.close, price_decimals),
            egui::FontId::monospace(theme::TEXT_MICRO),
            Color32::BLACK,
        )
    });
    let price_axis_width = price_tag_galley
        .as_ref()
        .map_or(48.0, |galley| galley.size().x + 10.0)
        .max(48.0);
    let available_chart_rect = ui.available_rect_before_wrap();
    let chart_rect = egui::Rect::from_min_size(
        available_chart_rect.min,
        egui::vec2(
            available_chart_rect.width(),
            ui.available_height().max(120.0),
        ),
    );
    let mut plot = Plot::new(("ohlcv-main", feed_id, chart_id))
        .height(ui.available_height().max(120.0))
        .default_x_bounds(x_min, x_max)
        .auto_bounds(egui::Vec2b::new(false, true))
        .link_axis(x_link, egui::Vec2b::new(true, false))
        .set_margin_fraction(egui::Vec2::new(0.05, 0.12))
        .grid_color(GRID.linear_multiply(0.1))
        .x_grid_spacer(shared::time_grid_spacer)
        .custom_x_axes(vec![shared::time_axis_hints()])
        .custom_y_axes(vec![
            shared::formatted_value_axis_hints(HPlacement::Right, move |mark, _range| {
                format_price(mark.value, price_decimals)
            })
            .min_thickness(price_axis_width),
        ])
        .show_axes(egui::Vec2b::new(true, true))
        .show_x(true)
        .allow_zoom(egui::Vec2b::new(true, true))
        .allow_drag(egui::Vec2b::new(true, true))
        .allow_scroll(egui::Vec2b::new(true, true))
        .allow_axis_zoom_drag(false)
        .allow_boxed_zoom(false);
    if fit_to_content {
        plot = plot.reset();
    }
    let plot_response = plot.show(ui, |plot_ui| {
        if let Some((axis, bounds)) = inverted_axis_zoom {
            match axis {
                Axis::X => plot_ui.set_plot_bounds_x(bounds.range_x()),
                Axis::Y => plot_ui.set_plot_bounds_y(bounds.range_y()),
            }
        }

        let bounds = plot_ui.plot_bounds();
        let x_bounds = bounds.range_x();
        let visible_bar_range = shared::visible_range(bars, &x_bounds, |bar| {
            bar.candle.timestamp_ms as f64 / 1_000.0
        });
        let visible_bars = &bars[visible_bar_range];
        let visible_min_price = visible_bars
            .iter()
            .map(|bar| bar.candle.low)
            .fold(f64::INFINITY, f64::min);
        let visible_max_price = visible_bars
            .iter()
            .map(|bar| bar.candle.high)
            .fold(f64::NEG_INFINITY, f64::max);
        if !visible_bars.is_empty() && visible_min_price == visible_max_price {
            let (min_price, max_price) = flat_price_bounds(visible_min_price);
            // Flat candles have no price range of their own; provide a small
            // invisible range so auto-bounds can still build a usable Y axis.
            plot_ui.add(FlatPriceBounds {
                base: PlotItemBase::new(format!("flat-price-bounds-{chart_id}")),
                min_price,
                max_price,
            });
        }
        let max_volume = visible_bars
            .iter()
            .map(|bar| bar.candle.volume)
            .fold(0.0, f64::max);

        // Draw volume against the plot frame instead of the price scale, so
        // zooming or panning prices cannot move the histogram away from bottom.
        if max_volume > 0.0 {
            plot_ui.add(VolumeHistogram {
                base: PlotItemBase::new(format!("volume-{chart_id}")),
                bars: visible_bars
                    .iter()
                    .map(|bar| VolumeBar {
                        time: bar.candle.timestamp_ms as f64 / 1_000.0,
                        volume: bar.candle.volume,
                    })
                    .collect(),
                max_volume,
                half_bar_width,
                color: VOLUME_BAR.linear_multiply(0.25),
            });
        }

        if let Some(wave) = main_indicators.map(|indicators| &indicators.wave) {
            let visible_point_range =
                shared::visible_range_with_neighbors(&wave.points, &x_bounds, |point| point.time);
            add_wave_fills(plot_ui, chart_id, &wave.points[visible_point_range]);
        }

        for (index, bar) in visible_bars.iter().enumerate() {
            let candle = bar.candle;
            let x = candle.timestamp_ms as f64 / 1_000.0;
            let rsi_color = main_indicators
                .and_then(|data| {
                    data.rsi
                        .binary_search_by_key(&candle.timestamp_ms, |point| point.timestamp_ms)
                        .ok()
                        .map(|index| data.rsi[index].value)
                })
                .and_then(rsi_candle_color);
            let body_color = rsi_color.unwrap_or_else(|| {
                if candle.is_bullish() {
                    Color32::BLACK
                } else {
                    Color32::WHITE
                }
            });
            let candle_edge_color = rsi_color.unwrap_or(LIME);
            let body_low = candle.open.min(candle.close);
            let body_high = candle.open.max(candle.close);

            plot_ui.line(
                Line::new(
                    format!("wick-{chart_id}-{index}"),
                    PlotPoints::from(vec![[x, candle.low], [x, candle.high]]),
                )
                .color(candle_edge_color)
                .width(1.2)
                .allow_hover(false),
            );

            if body_low == body_high {
                // Preserve the actual OHLC value instead of inventing a body
                // height that can disappear at low prices or distort auto-fit.
                plot_ui.line(
                    Line::new(
                        format!("flat-candle-{chart_id}-{index}"),
                        PlotPoints::from(vec![
                            [x - half_bar_width, body_low],
                            [x + half_bar_width, body_high],
                        ]),
                    )
                    .color(candle_edge_color)
                    .width(1.2)
                    .allow_hover(false),
                );
            } else {
                plot_ui.polygon(
                    Polygon::new(
                        format!("candle-{chart_id}-{index}"),
                        vec![
                            [x - half_bar_width, body_low],
                            [x + half_bar_width, body_low],
                            [x + half_bar_width, body_high],
                            [x - half_bar_width, body_high],
                        ],
                    )
                    .fill_color(body_color)
                    .stroke(Stroke::new(1.0, candle_edge_color))
                    .allow_hover(false),
                );
            }
        }

        // Keep the last completed indicator snapshot visible while the worker
        // calculates the newer market generation. Hiding these overlays during
        // that interval makes the chart flicker on every live update.
        if let Some(main_indicators) = main_indicators {
            let wave = &main_indicators.wave;
            let visible_wave_range =
                shared::visible_range(&wave.points, &x_bounds, |point| point.time);
            let visible_wave_points = &wave.points[visible_wave_range];
            let visible_wave_line_range =
                shared::visible_range_with_neighbors(&wave.points, &x_bounds, |point| point.time);
            let visible_wave_line_points = &wave.points[visible_wave_line_range];
            for (name, color, width, select_value) in [
                ("Wave banda superior", WAVE_BAND, 1.0, 0_usize),
                ("Wave banda inferior", WAVE_BAND, 1.0, 1_usize),
                ("Wave basis", Color32::from_gray(170), 1.3, 2_usize),
            ] {
                let points = visible_wave_line_points
                    .iter()
                    .filter_map(|point| {
                        let value = match select_value {
                            0 => point.upper_band,
                            1 => point.lower_band,
                            2 => point.basis,
                            _ => None,
                        }?;
                        Some([point.time, value])
                    })
                    .collect::<Vec<_>>();
                if !points.is_empty() {
                    plot_ui.line(
                        Line::new(name, PlotPoints::from(points))
                            .color(color)
                            .width(width)
                            .allow_hover(false),
                    );
                }
            }

            let wave_buys = visible_wave_points
                .iter()
                .filter(|point| point.buy)
                .map(|point| {
                    let offset = (point.high - point.low)
                        .max(point.low.abs() * 0.0001)
                        .max(1e-9);
                    [point.time, point.low - offset]
                })
                .collect::<Vec<_>>();
            if !wave_buys.is_empty() {
                plot_ui.points(
                    Points::new("Wave Buy", PlotPoints::from(wave_buys))
                        .shape(MarkerShape::Up)
                        .radius(8.0)
                        .color(WAVE_BUY),
                );
            }
            let wave_sells = visible_wave_points
                .iter()
                .filter(|point| point.sell)
                .map(|point| {
                    let offset = (point.high - point.low)
                        .max(point.high.abs() * 0.0001)
                        .max(1e-9);
                    [point.time, point.high + offset]
                })
                .collect::<Vec<_>>();
            if !wave_sells.is_empty() {
                plot_ui.points(
                    Points::new("Wave Sell", PlotPoints::from(wave_sells))
                        .shape(MarkerShape::Down)
                        .radius(8.0)
                        .color(WAVE_SELL),
                );
            }
            for (index, point) in visible_wave_points.iter().enumerate() {
                if point.buy {
                    let offset = (point.high - point.low)
                        .max(point.low.abs() * 0.0001)
                        .max(1e-9);
                    plot_ui.text(
                        Text::new(
                            format!("wave-buy-label-{chart_id}-{index}"),
                            PlotPoint::new(point.time, point.low - offset * 2.0),
                            "Buy",
                        )
                        .color(WAVE_BUY)
                        .anchor(egui::Align2::CENTER_TOP),
                    );
                }
                if point.sell {
                    let offset = (point.high - point.low)
                        .max(point.high.abs() * 0.0001)
                        .max(1e-9);
                    plot_ui.text(
                        Text::new(
                            format!("wave-sell-label-{chart_id}-{index}"),
                            PlotPoint::new(point.time, point.high + offset * 2.0),
                            "Sell",
                        )
                        .color(WAVE_SELL)
                        .anchor(egui::Align2::CENTER_BOTTOM),
                    );
                }
            }

            for (period, color, width, source_points) in [
                (
                    indicators::EMA_55_PERIOD,
                    EMA_55,
                    1.8,
                    main_indicators.ema_55.as_ref(),
                ),
                (
                    indicators::EMA_200_PERIOD,
                    EMA_200,
                    3.0,
                    main_indicators.ema_200.as_ref(),
                ),
            ] {
                let visible_point_range =
                    shared::visible_range(source_points, &x_bounds, |point| point[0]);
                let points = &source_points[visible_point_range];
                if points.is_empty() {
                    continue;
                }
                plot_ui.line(
                    Line::new(format!("EMA {period}"), PlotPoints::from(points.to_vec()))
                        .color(color)
                        .width(width)
                        .allow_hover(false),
                );
            }
        }

        plot_ui.response().hover_pos()
    });
    shared::show_time_tag(
        ui,
        &plot_response.transform,
        plot_response.inner,
        chart_rect,
    );
    let crosshair_price = plot_response
        .inner
        .map(|pointer| plot_response.transform.value_from_position(pointer).y)
        .filter(|price| price.is_finite());

    if let (Some(price), Some(galley)) = (latest_price, price_tag_galley) {
        let transform = &plot_response.transform;
        if transform.bounds().range_y().contains(&price) {
            let frame = transform.frame();
            let price_y = transform.position_from_point_y(price);
            let tag_height = galley.size().y + 6.0;
            let tag_center_y = price_y.clamp(
                frame.top() + tag_height * 0.5,
                frame.bottom() - tag_height * 0.5,
            );
            let axis_rect = egui::Rect::from_min_max(
                egui::pos2(frame.right(), frame.top()),
                egui::pos2(chart_rect.right(), frame.bottom()),
            )
            .intersect(ui.clip_rect());

            if axis_rect.width() > 0.0 {
                let price_line_painter = ui.painter().with_clip_rect(*frame);
                let latest_bar_x = bars.last().map(|bar| {
                    transform.position_from_point_x(
                        bar.candle.timestamp_ms as f64 / 1_000.0 + half_bar_width,
                    )
                });
                let mut dot_x = latest_bar_x.unwrap_or(frame.left()).max(frame.left());
                while dot_x <= frame.right() {
                    price_line_painter.circle_filled(egui::pos2(dot_x, price_y), 0.65, LIME);
                    dot_x += 4.0;
                }

                let tag_rect = egui::Rect::from_center_size(
                    egui::pos2(axis_rect.center().x, tag_center_y),
                    egui::vec2(axis_rect.width(), tag_height),
                );
                let axis_painter = ui.painter().with_clip_rect(axis_rect);
                axis_painter.rect_filled(tag_rect, 0.0, LIME);
                axis_painter.galley(
                    egui::Align2::CENTER_CENTER
                        .anchor_size(tag_rect.center(), galley.size())
                        .min,
                    galley,
                    Color32::BLACK,
                );
            }
        }
    }

    if let Some(price) = crosshair_price {
        let transform = &plot_response.transform;
        if transform.bounds().range_y().contains(&price) {
            let frame = transform.frame();
            let price_y = transform.position_from_point_y(price);
            let galley = ui.painter().layout_no_wrap(
                format_price(price, price_decimals),
                egui::FontId::monospace(theme::TEXT_MICRO),
                Color32::BLACK,
            );
            let tag_height = galley.size().y + 6.0;
            let tag_center_y = price_y.clamp(
                frame.top() + tag_height * 0.5,
                frame.bottom() - tag_height * 0.5,
            );
            let axis_rect = egui::Rect::from_min_max(
                egui::pos2(frame.right(), frame.top()),
                egui::pos2(chart_rect.right(), frame.bottom()),
            )
            .intersect(ui.clip_rect());

            if axis_rect.width() > 0.0 {
                let tag_rect = egui::Rect::from_center_size(
                    egui::pos2(axis_rect.center().x, tag_center_y),
                    egui::vec2(axis_rect.width(), tag_height),
                );
                let axis_painter = ui.painter().with_clip_rect(axis_rect);
                axis_painter.rect_filled(tag_rect, 0.0, Color32::from_gray(220));
                axis_painter.galley(
                    egui::Align2::CENTER_CENTER
                        .anchor_size(tag_rect.center(), galley.size())
                        .min,
                    galley,
                    Color32::BLACK,
                );
            }
        }
    }
}

fn add_wave_fills(plot_ui: &mut PlotUi<'_>, chart_id: u64, points: &[WavePoint]) {
    let channel = points
        .iter()
        .filter_map(|point| Some((point.time, point.lower_band?, point.upper_band?)))
        .collect::<Vec<_>>();
    if channel.len() > 1 {
        let xs = channel.iter().map(|point| point.0).collect::<Vec<_>>();
        let lower = channel.iter().map(|point| point.1).collect::<Vec<_>>();
        let upper = channel.iter().map(|point| point.2).collect::<Vec<_>>();
        plot_ui.add(
            FilledArea::new(format!("wave-channel-fill-{chart_id}"), &xs, &lower, &upper)
                .fill_color(Color32::from_rgba_unmultiplied(105, 105, 105, 16))
                .allow_hover(false),
        );
    }

    add_wave_squeeze_fill(plot_ui, chart_id, points, true);
    add_wave_squeeze_fill(plot_ui, chart_id, points, false);
}

fn add_wave_squeeze_fill(
    plot_ui: &mut PlotUi<'_>,
    chart_id: u64,
    points: &[WavePoint],
    is_upper: bool,
) {
    let mut run = Vec::new();
    let mut squeeze_active = None;
    let mut run_index = 0;

    for point in points {
        let boundaries = if is_upper {
            point.upper_band.zip(point.squeeze_upper)
        } else {
            point.squeeze_lower.zip(point.lower_band)
        };
        let Some((lower, upper)) = boundaries else {
            add_wave_squeeze_run(
                plot_ui,
                chart_id,
                &run,
                squeeze_active.unwrap_or(false),
                is_upper,
                run_index,
            );
            run.clear();
            squeeze_active = None;
            run_index += 1;
            continue;
        };
        if squeeze_active.is_some_and(|active| active != point.squeeze_active) {
            add_wave_squeeze_run(
                plot_ui,
                chart_id,
                &run,
                squeeze_active.unwrap_or(false),
                is_upper,
                run_index,
            );
            run_index += 1;
            run.clear();
        }
        squeeze_active = Some(point.squeeze_active);
        run.push((point.time, lower, upper));
    }

    add_wave_squeeze_run(
        plot_ui,
        chart_id,
        &run,
        squeeze_active.unwrap_or(false),
        is_upper,
        run_index,
    );
}

fn add_wave_squeeze_run(
    plot_ui: &mut PlotUi<'_>,
    chart_id: u64,
    run: &[(f64, f64, f64)],
    squeeze_active: bool,
    upper: bool,
    run_index: usize,
) {
    if run.len() < 2 {
        return;
    }

    let xs = run.iter().map(|point| point.0).collect::<Vec<_>>();
    let lower = run.iter().map(|point| point.1).collect::<Vec<_>>();
    let upper_values = run.iter().map(|point| point.2).collect::<Vec<_>>();
    let color = if squeeze_active {
        Color32::from_rgba_unmultiplied(220, 220, 220, 32)
    } else {
        Color32::from_rgba_unmultiplied(105, 105, 105, 24)
    };
    let side = if upper { "upper" } else { "lower" };
    plot_ui.add(
        FilledArea::new(
            format!("wave-squeeze-{side}-{chart_id}-{run_index}"),
            &xs,
            &lower,
            &upper_values,
        )
        .fill_color(color)
        .allow_hover(false),
    );
}

fn price_decimals_from_tick_size(tick_size: Option<&str>) -> Option<usize> {
    let tick_size = tick_size?.trim();
    if tick_size.is_empty() {
        return None;
    }

    let (mantissa, exponent) = match tick_size.find(['e', 'E']) {
        Some(index) => (
            &tick_size[..index],
            tick_size[index + 1..].parse::<i64>().ok()?,
        ),
        None => (tick_size, 0),
    };
    let mantissa = mantissa.strip_prefix('+').unwrap_or(mantissa);
    let (integer, fraction) = match mantissa.split_once('.') {
        Some((integer, fraction)) => (integer, fraction),
        None => (mantissa, ""),
    };
    let digits = format!("{integer}{fraction}");
    if digits.is_empty()
        || !digits.bytes().all(|byte| byte.is_ascii_digit())
        || digits.bytes().all(|byte| byte == b'0')
    {
        return None;
    }

    let scale = i64::try_from(fraction.trim_end_matches('0').len())
        .ok()?
        .checked_sub(exponent)?;
    let decimals = usize::try_from(scale.max(0)).ok()?;
    (decimals <= MAX_PRICE_DECIMALS).then_some(decimals)
}

fn rsi_candle_color(rsi: f64) -> Option<Color32> {
    if rsi < indicators::RSI_OVERSOLD {
        Some(RSI_OVERSOLD_COLOR)
    } else if rsi > indicators::RSI_OVERBOUGHT {
        Some(RSI_OVERBOUGHT_COLOR)
    } else {
        None
    }
}

fn inferred_price_decimals(bars: &[BarSnapshot]) -> usize {
    let observed_decimals = bars
        .iter()
        .flat_map(|bar| {
            [
                bar.exact.open.as_str(),
                bar.exact.high.as_str(),
                bar.exact.low.as_str(),
                bar.exact.close.as_str(),
            ]
        })
        .filter_map(price_decimals_from_value)
        .max()
        .unwrap_or_default();

    observed_decimals
        .max(DEFAULT_PRICE_DECIMALS)
        .min(MAX_PRICE_DECIMALS)
}

fn price_decimals_from_value(value: &str) -> Option<usize> {
    let value = format_exact_decimal(value);
    let value = value
        .strip_prefix('-')
        .or_else(|| value.strip_prefix('+'))
        .unwrap_or(&value);
    let (integer, fraction) = value.split_once('.').unwrap_or((value, ""));

    if integer.is_empty()
        || !integer.bytes().all(|byte| byte.is_ascii_digit())
        || !fraction.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }

    Some(fraction.trim_end_matches('0').len().min(MAX_PRICE_DECIMALS))
}

fn format_price(value: impl ToString, decimals: usize) -> String {
    let decimals = decimals.min(MAX_PRICE_DECIMALS);
    let expanded = format_exact_decimal(&value.to_string());
    let (sign, value) = if let Some(value) = expanded.strip_prefix('-') {
        ("-", value)
    } else if let Some(value) = expanded.strip_prefix('+') {
        ("", value)
    } else {
        ("", expanded.as_str())
    };
    let (integer, fraction) = value.split_once('.').unwrap_or((value, ""));

    if integer.is_empty()
        || !integer.bytes().all(|byte| byte.is_ascii_digit())
        || !fraction.bytes().all(|byte| byte.is_ascii_digit())
    {
        return expanded;
    }

    let retained_fraction_digits = fraction.len().min(decimals);
    let mut digits = format!(
        "{integer}{}{}",
        &fraction[..retained_fraction_digits],
        "0".repeat(decimals - retained_fraction_digits)
    )
    .into_bytes();

    if fraction
        .as_bytes()
        .get(decimals)
        .is_some_and(|digit| *digit >= b'5')
    {
        increment_decimal_digits(&mut digits);
    }

    let digits = digits.into_iter().map(char::from).collect::<String>();
    let integer_digits = digits.len().saturating_sub(decimals);
    if decimals == 0 {
        format!("{sign}{digits}")
    } else {
        format!(
            "{sign}{}.{}",
            &digits[..integer_digits],
            &digits[integer_digits..]
        )
    }
}

fn increment_decimal_digits(digits: &mut Vec<u8>) {
    for digit in digits.iter_mut().rev() {
        if *digit < b'9' {
            *digit += 1;
            return;
        }
        *digit = b'0';
    }
    digits.insert(0, b'1');
}

fn inverted_axis_zoom_factor(delta: f32) -> f32 {
    1.0 + (-0.02 * delta).clamp(-1.0, 1.0)
}

/// `egui_plot` doesn't expose an option to reverse axis-drag zoom, so handle
/// the two scale hit areas with the same behavior and an inverted delta.
fn reverse_axis_zoom_drag(
    ui: &mut egui::Ui,
    feed_id: u64,
    chart_id: u64,
) -> Option<(Axis, egui_plot::PlotBounds)> {
    let plot_id = ui.make_persistent_id(egui::IdSalt::new(("ohlcv-main", feed_id, chart_id)));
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
            ui.make_persistent_id(("ohlcv-time-axis-zoom", feed_id, chart_id)),
            egui::Sense::drag(),
        )
        .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
    let y_axis_response = ui
        .interact(
            y_axis_rect,
            ui.make_persistent_id(("ohlcv-price-axis-zoom", feed_id, chart_id)),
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

    let zoom_factor = inverted_axis_zoom_factor(delta);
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
    use egui_plot::PlotItem;

    use crate::market::{BarSnapshot, Candle, ExactOhlcv};

    use super::{
        FlatPriceBounds, PlotItemBase, RSI_OVERBOUGHT_COLOR, RSI_OVERSOLD_COLOR, flat_price_bounds,
        format_price, inferred_price_decimals, inverted_axis_zoom_factor,
        price_decimals_from_tick_size, price_decimals_from_value, rsi_candle_color,
    };

    #[test]
    fn shared_price_formatter_rounds_and_pads_exact_and_numeric_values() {
        assert_eq!(format_price("123.4500", 2), "123.45");
        assert_eq!(format_price("123.4", 2), "123.40");
        assert_eq!(format_price("1.235", 2), "1.24");
        assert_eq!(format_price("-1.235", 2), "-1.24");
        assert_eq!(format_price("9.999", 2), "10.00");
        assert_eq!(format_price(1.234, 2), "1.23");
        assert_eq!(format_price(1.0, 2), "1.00");
        assert_eq!(format_price("0.0000123000", 8), "0.00001230");
    }

    #[test]
    fn missing_tick_size_uses_precision_observed_in_ohlc_with_two_digit_floor() {
        let bar = BarSnapshot {
            timestamp_ms: 0,
            candle: Candle {
                timestamp_ms: 0,
                open: 123.0,
                high: 123.45678,
                low: 122.95,
                close: 123.4,
                volume: 1.0,
            },
            exact: ExactOhlcv {
                open: "123.0000".to_owned(),
                high: "123.4567800".to_owned(),
                low: "122.95".to_owned(),
                close: "123.4".to_owned(),
                volume: "1".to_owned(),
            },
            is_final: true,
        };
        assert_eq!(inferred_price_decimals(&[bar]), 5);

        assert_eq!(inferred_price_decimals(&[]), 2);
        assert_eq!(price_decimals_from_value("0.0000123000"), Some(7));
        assert_eq!(price_decimals_from_value("invalid"), None);
    }

    #[test]
    fn price_decimals_follow_the_effective_tick_size_scale() {
        assert_eq!(price_decimals_from_tick_size(Some("0.05000000")), Some(2));
        assert_eq!(price_decimals_from_tick_size(Some("0.00000100")), Some(6));
        assert_eq!(price_decimals_from_tick_size(Some("1.00000000")), Some(0));
        assert_eq!(price_decimals_from_tick_size(Some("1e-8")), Some(8));
        assert_eq!(price_decimals_from_tick_size(Some("0")), None);
        assert_eq!(price_decimals_from_tick_size(Some("invalid")), None);
        assert_eq!(price_decimals_from_tick_size(None), None);
    }

    #[test]
    fn axis_drag_zoom_direction_is_inverted() {
        assert!(inverted_axis_zoom_factor(10.0) < 1.0);
        assert!(inverted_axis_zoom_factor(-10.0) > 1.0);
    }

    #[test]
    fn flat_prices_get_axis_padding_without_changing_candle_values() {
        let price = 0.00000243;
        let (min_price, max_price) = flat_price_bounds(price);

        assert!(min_price < price);
        assert!(max_price > price);
        assert!((max_price - min_price - price * 0.0002).abs() < 1e-18);
        assert_eq!(flat_price_bounds(0.0), (0.0, 1e-12));

        let item = FlatPriceBounds {
            base: PlotItemBase::new("flat-bounds-test".to_owned()),
            min_price,
            max_price,
        };
        assert!(item.bounds().is_valid_y());
        assert!(!item.bounds().is_valid_x());
    }

    #[test]
    fn rsi_candle_colors_only_values_strictly_outside_thresholds() {
        assert_eq!(rsi_candle_color(32.9), Some(RSI_OVERSOLD_COLOR));
        assert_eq!(rsi_candle_color(33.0), None);
        assert_eq!(rsi_candle_color(67.0), None);
        assert_eq!(rsi_candle_color(67.1), Some(RSI_OVERBOUGHT_COLOR));
    }
}
