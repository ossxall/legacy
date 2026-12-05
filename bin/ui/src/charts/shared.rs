use std::ops::{Range, RangeInclusive};

use eframe::egui::{self, RichText};

use crate::{
    market::BarSnapshot,
    theme::{self, MUTED},
};

const SECONDS_PER_DAY: i64 = 86_400;
const SECONDS_PER_WEEK: f64 = 7.0 * SECONDS_PER_DAY as f64;
const AVERAGE_SECONDS_PER_MONTH: f64 = 30.436_875 * SECONDS_PER_DAY as f64;
const AVERAGE_SECONDS_PER_YEAR: f64 = 365.242_5 * SECONDS_PER_DAY as f64;
const TARGET_TICK_SPACING_PX: f64 = 80.0;
const MAX_TIME_TICKS: usize = 2_048;

#[derive(Clone, Copy)]
struct TimeStep {
    seconds: f64,
    months: i64,
    anchor: f64,
}

const TIME_STEPS: [TimeStep; 20] = [
    TimeStep::fixed(60.0),
    TimeStep::fixed(5.0 * 60.0),
    TimeStep::fixed(15.0 * 60.0),
    TimeStep::fixed(30.0 * 60.0),
    TimeStep::fixed(3_600.0),
    TimeStep::fixed(2.0 * 3_600.0),
    TimeStep::fixed(4.0 * 3_600.0),
    TimeStep::fixed(8.0 * 3_600.0),
    TimeStep::fixed(12.0 * 3_600.0),
    TimeStep::fixed(SECONDS_PER_DAY as f64),
    TimeStep::fixed(2.0 * SECONDS_PER_DAY as f64),
    TimeStep {
        seconds: SECONDS_PER_WEEK,
        months: 0,
        anchor: 4.0 * SECONDS_PER_DAY as f64,
    },
    TimeStep {
        seconds: 2.0 * SECONDS_PER_WEEK,
        months: 0,
        anchor: 4.0 * SECONDS_PER_DAY as f64,
    },
    TimeStep::months(1),
    TimeStep::months(3),
    TimeStep::months(6),
    TimeStep::months(12),
    TimeStep::months(24),
    TimeStep::months(60),
    TimeStep::months(120),
];

impl TimeStep {
    const fn fixed(seconds: f64) -> Self {
        Self {
            seconds,
            months: 0,
            anchor: 0.0,
        }
    }

    const fn months(months: i64) -> Self {
        Self {
            seconds: months as f64 * AVERAGE_SECONDS_PER_MONTH,
            months,
            anchor: 0.0,
        }
    }
}

pub(super) fn show_waiting(ui: &mut egui::Ui) {
    ui.centered_and_justified(|ui| {
        ui.label(RichText::new("Waiting for history/live…").color(MUTED));
    });
}

/// Handle the reversed drag-to-zoom gesture on both plot axes.
pub(super) fn reverse_axis_zoom_drag(
    ui: &mut egui::Ui,
    plot_id_salt: impl egui::AsIdSalt,
    plot_height: f32,
) -> Option<(egui_plot::Axis, egui_plot::PlotBounds)> {
    let plot_id = ui.make_persistent_id(egui::IdSalt::new(plot_id_salt));
    let previous_transform = egui_plot::PlotMemory::load(ui.ctx(), plot_id)?.transform();
    let plot_rect = *previous_transform.frame();
    let available_rect = ui.available_rect_before_wrap();
    let chart_rect = egui::Rect::from_min_size(
        available_rect.min,
        egui::vec2(available_rect.width(), plot_height),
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
            plot_id.with("time-axis-zoom"),
            egui::Sense::drag(),
        )
        .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
    let y_axis_response = ui
        .interact(
            y_axis_rect,
            plot_id.with("value-axis-zoom"),
            egui::Sense::drag(),
        )
        .on_hover_cursor(egui::CursorIcon::ResizeVertical);
    let press_origin = ui.input(|input| input.pointer.press_origin())?;

    let (axis, delta, center) = if x_axis_response.dragged_by(egui::PointerButton::Primary) {
        (
            egui_plot::Axis::X,
            x_axis_response.drag_delta().x,
            egui::pos2(press_origin.x, plot_rect.center().y),
        )
    } else if y_axis_response.dragged_by(egui::PointerButton::Primary) {
        (
            egui_plot::Axis::Y,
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
        egui_plot::Axis::X => egui::vec2(zoom_factor, 1.0),
        egui_plot::Axis::Y => egui::vec2(1.0, zoom_factor),
    };
    let mut transform = previous_transform;
    transform.zoom(zoom, center);
    Some((axis, *transform.bounds()))
}

fn inverted_axis_zoom_factor(delta: f32) -> f32 {
    1.0 + (-0.02 * delta).clamp(-1.0, 1.0)
}

/// Format an axis tick using the interval chosen for the current zoom level.
pub(super) fn format_time_axis(timestamp_seconds: f64, step_seconds: f64) -> String {
    if !timestamp_seconds.is_finite() {
        return "—".to_owned();
    }

    let timestamp_seconds = timestamp_seconds.floor();
    if timestamp_seconds < i64::MIN as f64 || timestamp_seconds >= i64::MAX as f64 {
        return "—".to_owned();
    }
    let timestamp_seconds = timestamp_seconds as i64;
    let days = timestamp_seconds.div_euclid(SECONDS_PER_DAY);
    let seconds_of_day = timestamp_seconds.rem_euclid(SECONDS_PER_DAY);
    let (year, month, day) = civil_from_days(days);
    let hour = seconds_of_day / 3_600;
    let minute = seconds_of_day % 3_600 / 60;

    if step_seconds < SECONDS_PER_DAY as f64 {
        if seconds_of_day == 0 {
            format!("{day:02}/{month:02}")
        } else {
            format!("{hour:02}:{minute:02}")
        }
    } else if step_seconds < AVERAGE_SECONDS_PER_MONTH {
        format!("{day:02}/{month:02}")
    } else if step_seconds < AVERAGE_SECONDS_PER_YEAR {
        format!("{month:02}/{:02}", year.rem_euclid(100))
    } else {
        format!("{year:04}")
    }
}

/// Generate calendar-aligned ticks at roughly 80 px intervals.
pub(super) fn time_grid_spacer(input: egui_plot::GridInput) -> Vec<egui_plot::GridMark> {
    let (min, max) = input.bounds;
    if !min.is_finite() || !max.is_finite() || max < min {
        return Vec::new();
    }

    let target_step = (input.base_step_size * TARGET_TICK_SPACING_PX).max(60.0);
    let step = TIME_STEPS
        .iter()
        .find(|step| step.seconds >= target_step)
        .copied()
        .unwrap_or(TIME_STEPS[TIME_STEPS.len() - 1]);

    if step.months > 0 {
        calendar_month_ticks(min, max, step)
    } else {
        fixed_time_ticks(min, max, step)
    }
}

fn fixed_time_ticks(min: f64, max: f64, step: TimeStep) -> Vec<egui_plot::GridMark> {
    let first_index = ((min - step.anchor) / step.seconds).ceil();
    let mut value = step.anchor + first_index * step.seconds;
    if !value.is_finite() {
        return Vec::new();
    }

    let mut marks = Vec::new();
    for _ in 0..MAX_TIME_TICKS {
        if value > max {
            break;
        }
        marks.push(egui_plot::GridMark {
            value,
            step_size: step.seconds,
        });
        let next = value + step.seconds;
        if next <= value {
            break;
        }
        value = next;
    }
    marks
}

fn calendar_month_ticks(min: f64, max: f64, step: TimeStep) -> Vec<egui_plot::GridMark> {
    let Some(min_seconds) = finite_seconds(min) else {
        return Vec::new();
    };
    let Some(max_seconds) = finite_seconds(max) else {
        return Vec::new();
    };

    let min_days = min_seconds.div_euclid(SECONDS_PER_DAY);
    let (year, month, _) = civil_from_days(min_days);
    let month_index = year * 12 + month - 1;
    let mut tick_month = month_index.div_euclid(step.months) * step.months;
    let mut value = month_start_seconds(tick_month);
    if value < min {
        tick_month += step.months;
        value = month_start_seconds(tick_month);
    }

    let mut marks = Vec::new();
    for _ in 0..MAX_TIME_TICKS {
        if value > max || value > max_seconds as f64 {
            break;
        }
        marks.push(egui_plot::GridMark {
            value,
            step_size: step.seconds,
        });
        tick_month += step.months;
        let next = month_start_seconds(tick_month);
        if next <= value {
            break;
        }
        value = next;
    }
    marks
}

fn finite_seconds(value: f64) -> Option<i64> {
    if !value.is_finite() || value < i64::MIN as f64 || value >= i64::MAX as f64 {
        return None;
    }
    Some(value.floor() as i64)
}

fn month_start_seconds(month_index: i64) -> f64 {
    let year = month_index.div_euclid(12);
    let month = month_index.rem_euclid(12) + 1;
    days_from_civil(year, month, 1) as f64 * SECONDS_PER_DAY as f64
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = year - if month <= 2 { 1 } else { 0 };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let adjusted_month = month + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * adjusted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn format_time_cursor(timestamp_seconds: f64, visible_range: &RangeInclusive<f64>) -> String {
    let Some(timestamp_seconds) = finite_seconds(timestamp_seconds) else {
        return "—".to_owned();
    };
    let days = timestamp_seconds.div_euclid(SECONDS_PER_DAY);
    let seconds_of_day = timestamp_seconds.rem_euclid(SECONDS_PER_DAY);
    let (year, month, day) = civil_from_days(days);
    let hour = seconds_of_day / 3_600;
    let minute = seconds_of_day % 3_600 / 60;
    let range_seconds = (*visible_range.end() - *visible_range.start()).abs();

    if range_seconds < 60.0 {
        let second = seconds_of_day % 60;
        format!(
            "{day:02}/{month:02}/{:04} {hour:02}:{minute:02}:{second:02}",
            year
        )
    } else {
        format!("{day:02}/{month:02}/{:04} {hour:02}:{minute:02}", year)
    }
}

pub(super) fn time_axis_hints() -> egui_plot::AxisHints<'static> {
    egui_plot::AxisHints::new_x()
        .formatter(|mark, _range| format_time_axis(mark.value, mark.step_size))
        .tick_label_font(egui::FontId::monospace(theme::TEXT_MICRO))
}

pub(super) fn value_axis_hints(placement: egui_plot::HPlacement) -> egui_plot::AxisHints<'static> {
    egui_plot::AxisHints::new_y()
        .placement(placement)
        .tick_label_font(egui::FontId::proportional(theme::TEXT_MICRO))
}

pub(super) fn formatted_value_axis_hints<'a>(
    placement: egui_plot::HPlacement,
    formatter: impl Fn(egui_plot::GridMark, &RangeInclusive<f64>) -> String + 'a,
) -> egui_plot::AxisHints<'a> {
    egui_plot::AxisHints::new_y()
        .formatter(formatter)
        .placement(placement)
        .tick_label_font(egui::FontId::proportional(theme::TEXT_MICRO))
}

/// Draw the timestamp under the crosshair in the plot's horizontal time axis.
pub(super) fn show_time_tag(
    ui: &mut egui::Ui,
    transform: &egui_plot::PlotTransform,
    pointer: Option<egui::Pos2>,
    chart_rect: egui::Rect,
) {
    let Some(pointer) = pointer else {
        return;
    };
    let frame = *transform.frame();
    if !frame.contains(pointer) {
        return;
    }

    let axis_rect = egui::Rect::from_min_max(
        egui::pos2(frame.left(), frame.bottom()),
        egui::pos2(frame.right(), chart_rect.bottom()),
    )
    .intersect(ui.clip_rect());
    if axis_rect.width() <= 0.0 || axis_rect.height() <= 0.0 {
        return;
    }

    let timestamp = transform.value_from_position(pointer).x;
    let label = format_time_cursor(timestamp, &transform.bounds().range_x());
    let galley = ui.painter().layout_no_wrap(
        label,
        egui::FontId::monospace(theme::TEXT_MICRO),
        egui::Color32::BLACK,
    );
    let tag_size = egui::vec2(
        (galley.size().x + 10.0).min(axis_rect.width()),
        galley.size().y + 6.0,
    );
    let half_width = tag_size.x * 0.5;
    let center_x = pointer.x.clamp(
        axis_rect.left() + half_width,
        axis_rect.right() - half_width,
    );
    let tag_rect =
        egui::Rect::from_center_size(egui::pos2(center_x, axis_rect.center().y), tag_size);
    let painter = ui.painter().with_clip_rect(axis_rect);
    painter.rect_filled(tag_rect, 0.0, egui::Color32::from_gray(220));
    painter.galley(
        egui::Align2::CENTER_CENTER
            .anchor_size(tag_rect.center(), galley.size())
            .min,
        galley,
        egui::Color32::BLACK,
    );
}

/// Convert days since the Unix epoch to a proleptic Gregorian date.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let shifted_days = days + 719_468;
    let era = if shifted_days >= 0 {
        shifted_days
    } else {
        shifted_days - 146_096
    } / 146_097;
    let day_of_era = shifted_days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    year += if month <= 2 { 1 } else { 0 };
    (year, month, day)
}

pub(super) fn timeframe_seconds(timeframe: &str) -> f64 {
    match timeframe {
        "1m" => 60.0,
        "3m" => 180.0,
        "5m" => 300.0,
        "15m" => 900.0,
        "30m" => 1_800.0,
        "1h" => 3_600.0,
        "2h" => 7_200.0,
        "4h" => 14_400.0,
        "6h" => 21_600.0,
        "8h" => 28_800.0,
        "12h" => 43_200.0,
        "1d" => 86_400.0,
        "3d" => 259_200.0,
        "1w" => 604_800.0,
        _ => 60.0,
    }
}

pub(super) fn x_bounds(bars: &[BarSnapshot], interval: f64) -> (f64, f64) {
    let x_min = bars[0].timestamp_ms as f64 / 1_000.0 - interval * 0.75;
    let x_max = bars[bars.len() - 1].timestamp_ms as f64 / 1_000.0 + interval * 0.75;
    (x_min, x_max.max(x_min + interval))
}

/// Find the inclusive range of sorted points whose x coordinates are visible.
pub(super) fn visible_range<T>(
    points: &[T],
    x_bounds: &RangeInclusive<f64>,
    x: impl Fn(&T) -> f64,
) -> Range<usize> {
    let start = points.partition_point(|point| x(point) < *x_bounds.start());
    let end = points.partition_point(|point| x(point) <= *x_bounds.end());
    start..end
}

/// Include one adjacent point on each side so lines and filled areas can be
/// clipped at the plot bounds instead of ending at the first visible sample.
pub(super) fn visible_range_with_neighbors<T>(
    points: &[T],
    x_bounds: &RangeInclusive<f64>,
    x: impl Fn(&T) -> f64,
) -> Range<usize> {
    let visible = visible_range(points, x_bounds, &x);
    visible.start.saturating_sub(1)..(visible.end + 1).min(points.len())
}

#[cfg(test)]
mod tests {
    use super::{
        AVERAGE_SECONDS_PER_MONTH, SECONDS_PER_DAY, calendar_month_ticks, format_time_axis,
        inverted_axis_zoom_factor, time_grid_spacer, visible_range, visible_range_with_neighbors,
    };
    use egui_plot::GridInput;

    #[test]
    fn axis_drag_zoom_direction_is_inverted() {
        assert!(inverted_axis_zoom_factor(10.0) < 1.0);
        assert!(inverted_axis_zoom_factor(-10.0) > 1.0);
    }

    #[test]
    fn time_axis_formats_ticks_at_their_calendar_scale() {
        let leap_day = 1_709_164_800.0; // 2024-02-29 00:00 UTC
        assert_eq!(
            format_time_axis(leap_day + 13.0 * 3_600.0 + 5.0 * 60.0, 3_600.0),
            "13:05"
        );
        assert_eq!(format_time_axis(leap_day, 3_600.0), "29/02");
        assert_eq!(format_time_axis(leap_day, SECONDS_PER_DAY as f64), "29/02");
        assert_eq!(
            format_time_axis(leap_day, 3.0 * AVERAGE_SECONDS_PER_MONTH),
            "02/24"
        );
        assert_eq!(
            format_time_axis(leap_day, 12.0 * AVERAGE_SECONDS_PER_MONTH),
            "2024"
        );
    }

    #[test]
    fn time_axis_handles_epoch_and_invalid_timestamps() {
        assert_eq!(format_time_axis(0.0, 3_600.0), "01/01");
        assert_eq!(format_time_axis(f64::NAN, 3_600.0), "—");
        assert_eq!(format_time_axis(f64::INFINITY, 3_600.0), "—");
    }

    #[test]
    fn time_grid_uses_calendar_month_boundaries_when_zoomed_out() {
        let start = 1_704_067_200.0; // 2024-01-01 UTC
        let end = 1_711_929_600.0; // 2024-04-01 UTC
        let marks = calendar_month_ticks(start, end, super::TimeStep::months(1));
        assert_eq!(marks.len(), 4);
        assert_eq!(marks.first().map(|mark| mark.value), Some(start));
        assert_eq!(marks.last().map(|mark| mark.value), Some(end));
    }

    #[test]
    fn time_grid_spacer_keeps_ticks_reasonably_spaced() {
        let marks = time_grid_spacer(GridInput {
            bounds: (0.0, 86_400.0),
            base_step_size: 60.0 / 80.0,
        });
        assert!(!marks.is_empty());
        assert!(marks.iter().all(|mark| mark.step_size >= 60.0));
    }

    #[test]
    fn visible_range_includes_points_on_both_bounds() {
        let points = [(1.0, "first"), (2.0, "middle"), (3.0, "last")];

        assert_eq!(visible_range(&points, &(1.0..=3.0), |point| point.0), 0..3);
        assert_eq!(visible_range(&points, &(1.5..=2.5), |point| point.0), 1..2);
    }

    #[test]
    fn visible_range_handles_ranges_outside_the_data_and_empty_data() {
        let points = [(1.0, "first"), (2.0, "last")];

        assert_eq!(visible_range(&points, &(-2.0..=0.0), |point| point.0), 0..0);
        assert_eq!(visible_range(&points, &(3.0..=4.0), |point| point.0), 2..2);
        assert_eq!(
            visible_range::<(f64, &str)>(&[], &(1.0..=2.0), |point| point.0),
            0..0
        );
    }

    #[test]
    fn visible_range_with_neighbors_keeps_crossing_segments() {
        let points = [
            (1.0, "first"),
            (2.0, "second"),
            (3.0, "third"),
            (4.0, "last"),
        ];

        assert_eq!(
            visible_range_with_neighbors(&points, &(1.5..=2.5), |point| point.0),
            0..3
        );
        assert_eq!(
            visible_range_with_neighbors(&points, &(1.5..=1.9), |point| point.0),
            0..2
        );
        assert_eq!(
            visible_range_with_neighbors(&points, &(-2.0..=0.0), |point| point.0),
            0..1
        );
        assert_eq!(
            visible_range_with_neighbors(&points, &(5.0..=6.0), |point| point.0),
            3..4
        );
        assert_eq!(
            visible_range_with_neighbors::<(f64, &str)>(&[], &(1.0..=2.0), |point| point.0),
            0..0
        );
    }
}
