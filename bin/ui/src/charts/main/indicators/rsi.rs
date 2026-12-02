use ta_lib::Core;

use crate::{charts::RsiPoint, market::BarSnapshot};

pub(super) const RSI_PERIOD: i32 = 14;

pub(super) fn points(bars: &[BarSnapshot]) -> Vec<RsiPoint> {
    if bars.is_empty() {
        return Vec::new();
    }

    let closes = bars.iter().map(|bar| bar.candle.close).collect::<Vec<_>>();
    let mut values = vec![0.0; closes.len()];
    let Ok(range) = Core::new().rsi(0, closes.len() - 1, &closes, RSI_PERIOD, &mut values) else {
        return Vec::new();
    };

    (0..range.count)
        .map(|output_index| {
            let bar_index = range.beg_idx + output_index;
            RsiPoint {
                timestamp_ms: bars[bar_index].timestamp_ms,
                value: values[output_index],
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use crate::market::{BarSnapshot, Candle};

    use super::{RSI_PERIOD, points};

    fn bars(closes: &[f64]) -> Vec<BarSnapshot> {
        closes
            .iter()
            .enumerate()
            .map(|(index, close)| {
                let timestamp_ms = index as u64 * 60_000;
                BarSnapshot {
                    timestamp_ms,
                    candle: Candle {
                        timestamp_ms,
                        open: *close,
                        high: *close,
                        low: *close,
                        close: *close,
                        volume: 0.0,
                    },
                    is_final: true,
                }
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
}
