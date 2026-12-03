use std::collections::VecDeque;

use crate::{
    charts::{WaveIndicatorData, WavePoint},
    market::BarSnapshot,
};

#[cfg(test)]
#[path = "wave_property_tests.rs"]
mod property_tests;

const BB_LENGTH: usize = 20;
const BB_MULTIPLIER: f64 = 2.0;
const FAST_EMA_LENGTH: usize = 3;
const AO_FAST_LENGTH: usize = 5;
const AO_SLOW_LENGTH: usize = 34;
const SQUEEZE_LENGTH: usize = 100;
const SQUEEZE_THRESHOLD: f64 = 50.0;
const ATR_LENGTH: usize = 14;

const USE_EMA_FOR_BB: bool = false;
const BB_FILTER: bool = false;
const SQUEEZE_FILTER: bool = false;

pub(super) fn calculate(bars: &[BarSnapshot]) -> WaveIndicatorData {
    calculate_with_config(
        bars,
        Config {
            bb_length: BB_LENGTH,
            bb_multiplier: BB_MULTIPLIER,
            use_ema_for_bb: USE_EMA_FOR_BB,
            bb_filter: BB_FILTER,
            fast_ema_length: FAST_EMA_LENGTH,
            ao_fast_length: AO_FAST_LENGTH,
            ao_slow_length: AO_SLOW_LENGTH,
            squeeze_length: SQUEEZE_LENGTH,
            squeeze_threshold: SQUEEZE_THRESHOLD,
            squeeze_filter: SQUEEZE_FILTER,
        },
    )
}

#[derive(Clone, Copy)]
struct Config {
    bb_length: usize,
    bb_multiplier: f64,
    use_ema_for_bb: bool,
    bb_filter: bool,
    fast_ema_length: usize,
    ao_fast_length: usize,
    ao_slow_length: usize,
    squeeze_length: usize,
    squeeze_threshold: f64,
    squeeze_filter: bool,
}

fn calculate_with_config(bars: &[BarSnapshot], config: Config) -> WaveIndicatorData {
    if bars.is_empty() {
        return WaveIndicatorData::default();
    }

    let closes = bars.iter().map(|bar| bar.candle.close).collect::<Vec<_>>();
    let hl2 = bars
        .iter()
        .map(|bar| (bar.candle.high + bar.candle.low) * 0.5)
        .collect::<Vec<_>>();

    let bb_sma = sma(&closes, config.bb_length);
    let bb_ema = ema(&closes, config.bb_length);
    let basis = if config.use_ema_for_bb {
        bb_ema
    } else {
        bb_sma
    };
    let fast_ema = ema(&closes, config.fast_ema_length);
    let deviation = stdev(&closes, config.bb_length);
    let upper_band = basis
        .iter()
        .zip(&deviation)
        .map(|(basis, deviation)| {
            basis
                .zip(*deviation)
                .map(|(basis, deviation)| basis + config.bb_multiplier * deviation)
        })
        .collect::<Vec<_>>();
    let lower_band = basis
        .iter()
        .zip(&deviation)
        .map(|(basis, deviation)| {
            basis
                .zip(*deviation)
                .map(|(basis, deviation)| basis - config.bb_multiplier * deviation)
        })
        .collect::<Vec<_>>();

    let ao_fast = sma(&hl2, config.ao_fast_length);
    let ao_slow = sma(&hl2, config.ao_slow_length);
    let ao = ao_fast
        .iter()
        .zip(&ao_slow)
        .map(|(fast, slow)| fast.zip(*slow).map(|(fast, slow)| fast - slow))
        .collect::<Vec<_>>();
    let ao_direction = ao_directions(&ao);

    let spread = upper_band
        .iter()
        .zip(&lower_band)
        .map(|(upper, lower)| upper.zip(*lower).map(|(upper, lower)| upper - lower))
        .collect::<Vec<_>>();
    let average_spread = sma_optional(&spread, config.squeeze_length);
    let squeeze_pct = spread
        .iter()
        .zip(&average_spread)
        .map(|(spread, average)| {
            spread
                .zip(*average)
                .filter(|(_, average)| *average > 0.0)
                .map(|(spread, average)| spread / average * 100.0)
        })
        .collect::<Vec<_>>();

    let true_ranges = bars
        .iter()
        .enumerate()
        .map(|(index, bar)| {
            let candle = bar.candle;
            let high_low = candle.high - candle.low;
            if index == 0 {
                high_low
            } else {
                let previous_close = bars[index - 1].candle.close;
                high_low
                    .max((candle.high - previous_close).abs())
                    .max((candle.low - previous_close).abs())
            }
        })
        .collect::<Vec<_>>();
    let atr = rma(&true_ranges, ATR_LENGTH);

    let squeeze_upper = upper_band
        .iter()
        .zip(&atr)
        .map(|(upper, atr)| upper.zip(*atr).map(|(upper, atr)| upper + atr * 0.5))
        .collect::<Vec<_>>();
    let squeeze_lower = lower_band
        .iter()
        .zip(&atr)
        .map(|(lower, atr)| lower.zip(*atr).map(|(lower, atr)| lower - atr * 0.5))
        .collect::<Vec<_>>();

    let points = bars
        .iter()
        .enumerate()
        .map(|(index, bar)| {
            let close = bar.candle.close;
            let buy = index > 0
                && crossover(
                    fast_ema[index - 1],
                    fast_ema[index],
                    basis[index - 1],
                    basis[index],
                )
                && basis[index].is_some_and(|basis| close > basis)
                && ao_direction[index].is_some_and(|direction| direction.abs() == 1)
                && (!config.bb_filter || upper_band[index].is_some_and(|upper| close < upper))
                && (!config.squeeze_filter
                    || squeeze_pct[index].is_some_and(|value| value > config.squeeze_threshold));
            let sell = index > 0
                && crossunder(
                    fast_ema[index - 1],
                    fast_ema[index],
                    basis[index - 1],
                    basis[index],
                )
                && basis[index].is_some_and(|basis| close < basis)
                && ao_direction[index].is_some_and(|direction| direction.abs() == 2)
                && (!config.bb_filter || lower_band[index].is_some_and(|lower| close > lower))
                && (!config.squeeze_filter
                    || squeeze_pct[index].is_some_and(|value| value > config.squeeze_threshold));

            WavePoint {
                time: bar.candle.timestamp_ms as f64 / 1_000.0,
                high: bar.candle.high,
                low: bar.candle.low,
                basis: basis[index],
                upper_band: upper_band[index],
                lower_band: lower_band[index],
                fast_ema: fast_ema[index],
                squeeze_upper: squeeze_upper[index],
                squeeze_lower: squeeze_lower[index],
                squeeze_pct: squeeze_pct[index],
                squeeze_active: squeeze_pct[index]
                    .is_some_and(|value| value > config.squeeze_threshold),
                buy,
                sell,
            }
        })
        .collect::<Vec<_>>();

    WaveIndicatorData {
        points: points.into(),
    }
}

fn crossover(
    previous_left: Option<f64>,
    left: Option<f64>,
    previous_right: Option<f64>,
    right: Option<f64>,
) -> bool {
    matches!(
        (previous_left, left, previous_right, right),
        (Some(previous_left), Some(left), Some(previous_right), Some(right))
            if left > right && previous_left <= previous_right
    )
}

fn crossunder(
    previous_left: Option<f64>,
    left: Option<f64>,
    previous_right: Option<f64>,
    right: Option<f64>,
) -> bool {
    matches!(
        (previous_left, left, previous_right, right),
        (Some(previous_left), Some(left), Some(previous_right), Some(right))
            if left < right && previous_left >= previous_right
    )
}

fn ao_directions(ao: &[Option<f64>]) -> Vec<Option<i8>> {
    let mut previous_ao = None;
    ao.iter()
        .map(|value| {
            let direction = value.map(|value| {
                // In the Pine ternary, a missing previous AO compares false.
                let rising = previous_ao.is_some_and(|previous| value > previous);
                if value >= 0.0 {
                    if rising { 1 } else { 2 }
                } else if rising {
                    -1
                } else {
                    -2
                }
            });
            if let Some(value) = value {
                previous_ao = Some(*value);
            }
            direction
        })
        .collect()
}

fn sma(values: &[f64], length: usize) -> Vec<Option<f64>> {
    sma_optional(
        &values.iter().copied().map(Some).collect::<Vec<_>>(),
        length,
    )
}

fn sma_optional(values: &[Option<f64>], length: usize) -> Vec<Option<f64>> {
    let mut result = vec![None; values.len()];
    if length == 0 {
        return result;
    }

    let mut window = VecDeque::with_capacity(length);
    let mut sum = 0.0;
    for (index, value) in values.iter().copied().enumerate() {
        if let Some(value) = value {
            window.push_back(value);
            sum += value;
        }
        if window.len() > length {
            sum -= window.pop_front().unwrap_or_default();
        }
        if window.len() == length {
            result[index] = Some(sum / length as f64);
        }
    }
    result
}

fn stdev(values: &[f64], length: usize) -> Vec<Option<f64>> {
    let mut result = vec![None; values.len()];
    if length == 0 || values.len() < length {
        return result;
    }

    for index in (length - 1)..values.len() {
        let window = &values[index + 1 - length..=index];
        let mean = window.iter().sum::<f64>() / length as f64;
        let variance = window
            .iter()
            .map(|value| {
                let difference = value - mean;
                difference * difference
            })
            .sum::<f64>()
            / length as f64;
        result[index] = Some(variance.sqrt());
    }
    result
}

fn ema(values: &[f64], length: usize) -> Vec<Option<f64>> {
    let mut result = vec![None; values.len()];
    if length == 0 {
        return result;
    }
    let Some((&first, remaining)) = values.split_first() else {
        return result;
    };

    let alpha = 2.0 / (length as f64 + 1.0);
    let mut previous = first;
    result[0] = Some(previous);
    for (index, value) in remaining.iter().copied().enumerate() {
        previous += alpha * (value - previous);
        result[index + 1] = Some(previous);
    }
    result
}

fn rma(values: &[f64], length: usize) -> Vec<Option<f64>> {
    let mut result = vec![None; values.len()];
    if length == 0 || values.len() < length {
        return result;
    }

    let mut previous = values[..length].iter().sum::<f64>() / length as f64;
    result[length - 1] = Some(previous);
    for (index, value) in values.iter().copied().enumerate().skip(length) {
        previous = ((length - 1) as f64 * previous + value) / length as f64;
        result[index] = Some(previous);
    }
    result
}

#[cfg(test)]
mod tests {
    use crate::market::{BarSnapshot, Candle, ExactOhlcv};

    use super::{Config, calculate, calculate_with_config};

    fn bar(index: usize, price: f64) -> BarSnapshot {
        let candle = Candle {
            timestamp_ms: index as u64 * 60_000,
            open: price,
            high: price,
            low: price,
            close: price,
            volume: 1.0,
        };
        BarSnapshot {
            timestamp_ms: index as u64 * 60_000,
            candle,
            exact: ExactOhlcv::from_candle(candle),
            is_final: true,
        }
    }

    fn short_config() -> Config {
        Config {
            bb_length: 2,
            bb_multiplier: 2.0,
            use_ema_for_bb: false,
            bb_filter: false,
            fast_ema_length: 2,
            ao_fast_length: 1,
            ao_slow_length: 2,
            squeeze_length: 2,
            squeeze_threshold: 50.0,
            squeeze_filter: false,
        }
    }

    #[test]
    fn default_bollinger_bands_and_ao_respect_the_pine_warmups() {
        let bars = (0..130)
            .map(|index| bar(index, 100.0 + index as f64))
            .collect::<Vec<_>>();

        let points = calculate(&bars).points;

        assert_eq!(points.len(), bars.len());
        assert_eq!(points[18].basis, None);
        assert_eq!(points[19].basis, Some(109.5));
        let expected_deviation = 33.25_f64.sqrt();
        assert!(
            (points[19].upper_band.unwrap() - (109.5 + 2.0 * expected_deviation)).abs() < 1e-10
        );
        assert_eq!(
            points[19].lower_band,
            Some(109.5 - 2.0 * expected_deviation)
        );
        assert!((points[19].fast_ema.unwrap() - 118.0).abs() < 1e-5);
        assert_eq!(points[117].squeeze_pct, None);
        assert!(points[118].squeeze_pct.is_some());
        assert!(points[19].squeeze_upper.is_some());
    }

    #[test]
    fn buy_and_sell_signals_require_the_cross_and_awesome_direction() {
        let bars = [10.0, 10.0, 12.0, 10.0]
            .into_iter()
            .enumerate()
            .map(|(index, price)| bar(index, price))
            .collect::<Vec<_>>();

        let points = calculate_with_config(&bars, short_config()).points;

        assert!(points[2].buy);
        assert!(points[3].sell);
        assert!(points[..2].iter().all(|point| !point.buy && !point.sell));
    }

    #[test]
    fn optional_band_filter_rejects_a_close_outside_the_outer_band() {
        let bars = [10.0, 10.0, 12.0, 10.0]
            .into_iter()
            .enumerate()
            .map(|(index, price)| bar(index, price))
            .collect::<Vec<_>>();
        let mut config = short_config();
        config.bb_multiplier = 0.5;
        config.bb_filter = true;

        let points = calculate_with_config(&bars, config).points;

        assert!(!points[2].buy);
    }

    #[test]
    fn empty_input_returns_no_points() {
        assert!(calculate(&[]).points.is_empty());
    }
}
