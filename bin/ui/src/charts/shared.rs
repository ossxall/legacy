use std::ops::{Range, RangeInclusive};

use eframe::egui::{self, RichText};

use crate::{
    market::BarSnapshot,
    theme::{self, MUTED},
};

const SECONDS_PER_DAY: i64 = 86_400;

pub(super) fn show_waiting(ui: &mut egui::Ui) {
    ui.centered_and_justified(|ui| {
        ui.label(RichText::new("Waiting for history/live…").color(MUTED));
    });
}

/// Format Unix timestamps for chart axes in UTC, choosing detail based on the
/// visible range so labels stay compact when zoomed out.
pub(super) fn format_time_axis(
    timestamp_seconds: f64,
    visible_range: &RangeInclusive<f64>,
) -> String {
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
    let range_seconds = (*visible_range.end() - *visible_range.start()).abs();

    if range_seconds <= 2.0 * SECONDS_PER_DAY as f64 {
        format!("{day:02}/{month:02} {hour:02}:{minute:02}")
    } else if range_seconds <= 365.0 * SECONDS_PER_DAY as f64 {
        format!("{day:02}/{month:02}/{:02}", year.rem_euclid(100))
    } else if range_seconds <= 5.0 * 365.0 * SECONDS_PER_DAY as f64 {
        format!("{month:02}/{:02}", year.rem_euclid(100))
    } else {
        format!("{year:04}")
    }
}

pub(super) fn time_axis_hints() -> egui_plot::AxisHints<'static> {
    egui_plot::AxisHints::new_x()
        .formatter(|mark, range| format_time_axis(mark.value, range))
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
    let label = format_time_axis(timestamp, &transform.bounds().range_x());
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
    use super::{format_time_axis, visible_range, visible_range_with_neighbors};

    #[test]
    fn time_axis_formats_utc_dates_with_range_appropriate_detail() {
        let leap_day = 1_709_164_800.0; // 2024-02-29 00:00 UTC
        assert_eq!(
            format_time_axis(leap_day + 13.0 * 3_600.0 + 5.0 * 60.0, &(0.0..=86_400.0)),
            "29/02 13:05"
        );
        assert_eq!(
            format_time_axis(leap_day, &(0.0..=3.0 * 86_400.0)),
            "29/02/24"
        );
        assert_eq!(
            format_time_axis(leap_day, &(0.0..=2.0 * 365.0 * 86_400.0)),
            "02/24"
        );
        assert_eq!(
            format_time_axis(leap_day, &(0.0..=6.0 * 365.0 * 86_400.0)),
            "2024"
        );
    }

    #[test]
    fn time_axis_handles_epoch_and_invalid_timestamps() {
        assert_eq!(format_time_axis(0.0, &(0.0..=1.0)), "01/01 00:00");
        assert_eq!(format_time_axis(f64::NAN, &(0.0..=1.0)), "—");
        assert_eq!(format_time_axis(f64::INFINITY, &(0.0..=1.0)), "—");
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
