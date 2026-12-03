use ta_lib::Core;

use crate::{charts::RsiPoint, market::BarSnapshot};

pub(super) const RSI_PERIOD: i32 = 14;
const PIVOT_LEFT: usize = 2;
const PIVOT_RIGHT: usize = 2;

pub(super) fn points(bars: &[BarSnapshot]) -> Vec<RsiPoint> {
    if bars.is_empty() {
        return Vec::new();
    }

    let closes = bars.iter().map(|bar| bar.candle.close).collect::<Vec<_>>();
    let mut values = vec![0.0; closes.len()];
    let Ok(range) = Core::new().rsi(0, closes.len() - 1, &closes, RSI_PERIOD, &mut values) else {
        return Vec::new();
    };

    let mut points = (0..range.count)
        .map(|output_index| {
            let bar_index = range.beg_idx + output_index;
            RsiPoint {
                timestamp_ms: bars[bar_index].timestamp_ms,
                value: values[output_index],
                bullish_divergence_from: None,
                bearish_divergence_from: None,
            }
        })
        .collect::<Vec<_>>();
    mark_divergences(&mut points, bars);
    points
}

fn mark_divergences(points: &mut [RsiPoint], bars: &[BarSnapshot]) {
    let mut previous_low: Option<(u64, f64, f64)> = None;
    let mut previous_high: Option<(u64, f64, f64)> = None;
    if points.len() <= PIVOT_LEFT + PIVOT_RIGHT {
        return;
    }

    for index in PIVOT_LEFT..(points.len() - PIVOT_RIGHT) {
        let point = points[index];
        let window_start = index - PIVOT_LEFT;
        let window_end = index + PIVOT_RIGHT + 1;
        let left = &points[window_start..index];
        let right = &points[index + 1..window_end];
        let is_pivot_low = left.iter().all(|other| point.value < other.value)
            && right.iter().all(|other| point.value <= other.value);
        let is_pivot_high = left.iter().all(|other| point.value > other.value)
            && right.iter().all(|other| point.value >= other.value);
        if !is_pivot_low && !is_pivot_high {
            continue;
        }

        let Ok(bar_index) = bars.binary_search_by_key(&point.timestamp_ms, |bar| bar.timestamp_ms)
        else {
            continue;
        };
        let candle = bars[bar_index].candle;
        if is_pivot_low {
            if let Some((previous_timestamp, previous_price, previous_value)) = previous_low
                && candle.low < previous_price
                && point.value > previous_value
            {
                points[index].bullish_divergence_from =
                    Some([previous_timestamp as f64 / 1_000.0, previous_value]);
            }
            previous_low = Some((point.timestamp_ms, candle.low, point.value));
        }

        if is_pivot_high {
            if let Some((previous_timestamp, previous_price, previous_value)) = previous_high
                && candle.high > previous_price
                && point.value < previous_value
            {
                points[index].bearish_divergence_from =
                    Some([previous_timestamp as f64 / 1_000.0, previous_value]);
            }
            previous_high = Some((point.timestamp_ms, candle.high, point.value));
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::market::{BarSnapshot, Candle, ExactOhlcv};

    use super::{RSI_PERIOD, mark_divergences, points};
    use crate::charts::RsiPoint;

    fn bars(closes: &[f64]) -> Vec<BarSnapshot> {
        closes
            .iter()
            .enumerate()
            .map(|(index, close)| {
                let timestamp_ms = index as u64 * 60_000;
                let candle = Candle {
                    timestamp_ms,
                    open: *close,
                    high: *close,
                    low: *close,
                    close: *close,
                    volume: 0.0,
                };
                BarSnapshot {
                    timestamp_ms,
                    candle,
                    exact: ExactOhlcv::from_candle(candle),
                    is_final: true,
                }
            })
            .collect()
    }

    fn rsi_points(values: &[f64]) -> Vec<RsiPoint> {
        values
            .iter()
            .enumerate()
            .map(|(index, value)| RsiPoint {
                timestamp_ms: index as u64 * 60_000,
                value: *value,
                bullish_divergence_from: None,
                bearish_divergence_from: None,
            })
            .collect()
    }

    #[test]
    fn rsi_points_align_with_talib_lookback_and_candle_timestamps() {
        let closes = (0..20)
            .map(|value| 100.0 + value as f64)
            .collect::<Vec<_>>();
        let bars = bars(&closes);
        let result = points(&bars);

        assert_eq!(result.len(), closes.len() - RSI_PERIOD as usize);
        assert_eq!(
            result[0].timestamp_ms,
            bars[RSI_PERIOD as usize].candle.timestamp_ms
        );
        assert!(result.iter().all(|point| point.value == 100.0));
    }

    #[test]
    fn rsi_tracks_overbought_and_oversold_talib_values() {
        let mut closes = (0..20)
            .map(|value| 100.0 + value as f64)
            .collect::<Vec<_>>();
        closes.extend((0..30).map(|step| 119.0 - step as f64));

        let result = points(&bars(&closes));
        assert!(
            result
                .iter()
                .any(|point| { point.value > super::super::RSI_OVERBOUGHT })
        );
        assert!(
            result
                .iter()
                .any(|point| { point.value < super::super::RSI_OVERSOLD })
        );
    }

    #[test]
    fn rsi_has_no_points_before_talib_lookback() {
        let bars = bars(&[10.0; RSI_PERIOD as usize]);
        assert!(points(&bars).is_empty());
        assert!(points(&[]).is_empty());
    }

    #[test]
    fn marks_regular_bullish_and_bearish_divergences_on_rsi_pivots() {
        let mut bullish_points = rsi_points(&[
            60.0, 50.0, 30.0, 50.0, 60.0, 55.0, 45.0, 35.0, 45.0, 55.0, 50.0,
        ]);
        let mut bullish_bars = bars(&[100.0; 11]);
        bullish_bars[2].candle.low = 90.0;
        bullish_bars[7].candle.low = 80.0;
        mark_divergences(&mut bullish_points, &bullish_bars);
        assert_eq!(
            bullish_points[7].bullish_divergence_from,
            Some([120.0, 30.0])
        );
        assert_eq!(bullish_points[7].bearish_divergence_from, None);

        let mut bearish_points = rsi_points(&[
            40.0, 50.0, 70.0, 50.0, 40.0, 45.0, 55.0, 65.0, 55.0, 45.0, 50.0,
        ]);
        let mut bearish_bars = bars(&[100.0; 11]);
        bearish_bars[2].candle.high = 110.0;
        bearish_bars[7].candle.high = 120.0;
        mark_divergences(&mut bearish_points, &bearish_bars);
        assert_eq!(
            bearish_points[7].bearish_divergence_from,
            Some([120.0, 70.0])
        );
        assert_eq!(bearish_points[7].bullish_divergence_from, None);
    }

    #[test]
    fn divergence_requires_price_and_rsi_to_move_in_opposite_directions() {
        let mut points = rsi_points(&[
            60.0, 50.0, 30.0, 50.0, 60.0, 55.0, 45.0, 35.0, 45.0, 55.0, 50.0,
        ]);
        let mut bars = bars(&[100.0; 11]);
        bars[2].candle.low = 90.0;
        bars[7].candle.low = 95.0;
        mark_divergences(&mut points, &bars);
        assert_eq!(points[7].bullish_divergence_from, None);
    }
}
