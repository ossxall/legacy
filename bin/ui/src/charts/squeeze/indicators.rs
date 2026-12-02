use std::sync::Arc;

use crate::{
    charts::{SqueezeIndicatorData, SqueezeMomentumColor, SqueezePoint, SqueezeState},
    market::BarSnapshot,
};

use super::{BB_LENGTH, KC_LENGTH};

const BB_MULTIPLIER: f64 = 2.0;
const KC_MULTIPLIER: f64 = 1.5;
const PIVOT_LEFT: usize = 2;
const PIVOT_RIGHT: usize = 2;

#[derive(Clone, Copy)]
struct Config {
    bb_length: usize,
    bb_multiplier: f64,
    kc_length: usize,
    kc_multiplier: f64,
    use_true_range: bool,
    pivot_left: usize,
    pivot_right: usize,
}

const DEFAULT_CONFIG: Config = Config {
    bb_length: BB_LENGTH,
    bb_multiplier: BB_MULTIPLIER,
    kc_length: KC_LENGTH,
    kc_multiplier: KC_MULTIPLIER,
    use_true_range: true,
    pivot_left: PIVOT_LEFT,
    pivot_right: PIVOT_RIGHT,
};

pub(super) fn calculate(bars: &[BarSnapshot]) -> SqueezeIndicatorData {
    if bars.is_empty() {
        return SqueezeIndicatorData::default();
    }

    let samples = bars
        .iter()
        .map(|bar| {
            (
                bar.timestamp_ms as f64 / 1_000.0,
                bar.candle.high,
                bar.candle.low,
                bar.candle.close,
            )
        })
        .collect::<Vec<_>>();

    match calculate_samples(&samples, DEFAULT_CONFIG) {
        Ok(points) => SqueezeIndicatorData {
            points: points.into(),
            error: None,
        },
        Err(error) => SqueezeIndicatorData {
            points: Arc::from([]),
            error: Some(error),
        },
    }
}

fn calculate_samples(
    samples: &[(f64, f64, f64, f64)],
    config: Config,
) -> Result<Vec<SqueezePoint>, String> {
    let mut points = samples
        .iter()
        .map(|sample| SqueezePoint {
            time: sample.0,
            value: None,
            histogram_color: None,
            state: SqueezeState::NoSqueeze,
            bullish_divergence_from: None,
            bearish_divergence_from: None,
        })
        .collect::<Vec<_>>();

    if config.bb_length == 0
        || config.kc_length == 0
        || config.pivot_left == 0
        || config.pivot_right == 0
        || !config.bb_multiplier.is_finite()
        || !config.kc_multiplier.is_finite()
    {
        return Err(
            "Los periodos de Squeeze deben ser positivos y los multiplicadores finitos".to_owned(),
        );
    }

    if samples.iter().any(|sample| {
        !sample.0.is_finite()
            || !sample.1.is_finite()
            || !sample.2.is_finite()
            || !sample.3.is_finite()
            || sample.1 < sample.2
    }) {
        return Err(
            "Squeeze necesita timestamps y precios OHLC finitos, con high >= low".to_owned(),
        );
    }

    let closes = samples.iter().map(|sample| sample.3).collect::<Vec<_>>();
    let highs = samples.iter().map(|sample| sample.1).collect::<Vec<_>>();
    let lows = samples.iter().map(|sample| sample.2).collect::<Vec<_>>();

    // Bollinger Bands use the population standard deviation, matching ta.stdev.
    let basis = sma(&closes, config.bb_length);
    let deviation = stdev(&closes, config.bb_length);
    let upper_bb = basis
        .iter()
        .zip(&deviation)
        .map(|(basis, deviation)| {
            basis.map(|basis| basis + deviation.unwrap_or_default() * config.bb_multiplier)
        })
        .collect::<Vec<_>>();
    let lower_bb = basis
        .iter()
        .zip(&deviation)
        .map(|(basis, deviation)| {
            basis.map(|basis| basis - deviation.unwrap_or_default() * config.bb_multiplier)
        })
        .collect::<Vec<_>>();

    let ranges = samples
        .iter()
        .enumerate()
        .map(|(index, sample)| {
            if config.use_true_range && index > 0 {
                let previous_close = samples[index - 1].3;
                (sample.1 - sample.2)
                    .max((sample.1 - previous_close).abs())
                    .max((sample.2 - previous_close).abs())
            } else {
                sample.1 - sample.2
            }
        })
        .collect::<Vec<_>>();
    let kc_basis = sma(&closes, config.kc_length);
    let range_mean = sma(&ranges, config.kc_length);
    let upper_kc = kc_basis
        .iter()
        .zip(&range_mean)
        .map(|(basis, range)| {
            basis
                .zip(*range)
                .map(|(basis, range)| basis + range * config.kc_multiplier)
        })
        .collect::<Vec<_>>();
    let lower_kc = kc_basis
        .iter()
        .zip(&range_mean)
        .map(|(basis, range)| {
            basis
                .zip(*range)
                .map(|(basis, range)| basis - range * config.kc_multiplier)
        })
        .collect::<Vec<_>>();

    for index in 0..samples.len() {
        let is_squeeze_on = match (
            lower_bb[index],
            upper_bb[index],
            lower_kc[index],
            upper_kc[index],
        ) {
            (Some(bb_lower), Some(bb_upper), Some(kc_lower), Some(kc_upper)) => {
                bb_lower > kc_lower && bb_upper < kc_upper
            }
            _ => false,
        };
        let is_squeeze_off = match (
            lower_bb[index],
            upper_bb[index],
            lower_kc[index],
            upper_kc[index],
        ) {
            (Some(bb_lower), Some(bb_upper), Some(kc_lower), Some(kc_upper)) => {
                bb_lower < kc_lower && bb_upper > kc_upper
            }
            _ => false,
        };
        points[index].state = if is_squeeze_on {
            SqueezeState::On
        } else if is_squeeze_off {
            SqueezeState::Off
        } else {
            SqueezeState::NoSqueeze
        };
    }

    // LazyBear momentum: close minus the average of the rolling price
    // midpoint and the KC moving average, then linreg(..., KC length, 0).
    let highest = rolling_extreme(&highs, config.kc_length, f64::max);
    let lowest = rolling_extreme(&lows, config.kc_length, f64::min);
    let momentum_source = (0..samples.len())
        .map(|index| {
            highest[index].zip(lowest[index]).zip(kc_basis[index]).map(
                |((highest, lowest), average_close)| {
                    closes[index] - ((highest + lowest) / 2.0 + average_close) / 2.0
                },
            )
        })
        .collect::<Vec<_>>();
    let values = linreg(&momentum_source, config.kc_length);

    for (index, point) in points.iter_mut().enumerate() {
        let Some(value) = values[index] else {
            continue;
        };
        let previous_value = index
            .checked_sub(1)
            .and_then(|previous| values[previous])
            .unwrap_or(0.0);
        point.value = Some(value);
        point.histogram_color = Some(classify_momentum(value, previous_value));
    }

    mark_divergences(
        &mut points,
        &highs,
        &lows,
        config.pivot_left,
        config.pivot_right,
    );
    Ok(points)
}

fn classify_momentum(value: f64, previous_value: f64) -> SqueezeMomentumColor {
    if value > 0.0 {
        if value > previous_value {
            SqueezeMomentumColor::RisingPositive
        } else {
            SqueezeMomentumColor::FallingPositive
        }
    } else if value < previous_value {
        SqueezeMomentumColor::FallingNegative
    } else {
        SqueezeMomentumColor::RisingNegative
    }
}

fn sma(values: &[f64], length: usize) -> Vec<Option<f64>> {
    let mut result = vec![None; values.len()];
    if length == 0 {
        return result;
    }

    let mut sum = 0.0;
    for (index, value) in values.iter().copied().enumerate() {
        sum += value;
        if index >= length {
            sum -= values[index - length];
        }
        if index + 1 >= length {
            result[index] = Some(sum / length as f64);
        }
    }
    result
}

fn stdev(values: &[f64], length: usize) -> Vec<Option<f64>> {
    let means = sma(values, length);
    values
        .iter()
        .enumerate()
        .map(|(index, _)| {
            let mean = means[index]?;
            let start = index + 1 - length;
            let variance = values[start..=index]
                .iter()
                .map(|value| (value - mean).powi(2))
                .sum::<f64>()
                / length as f64;
            Some(variance.max(0.0).sqrt())
        })
        .collect()
}

fn rolling_extreme(
    values: &[f64],
    length: usize,
    operation: fn(f64, f64) -> f64,
) -> Vec<Option<f64>> {
    values
        .iter()
        .enumerate()
        .map(|(index, _)| {
            if index + 1 < length {
                None
            } else {
                let start = index + 1 - length;
                Some(
                    values[start..=index]
                        .iter()
                        .copied()
                        .reduce(operation)
                        .expect("a full rolling window is non-empty"),
                )
            }
        })
        .collect()
}

fn linreg(values: &[Option<f64>], length: usize) -> Vec<Option<f64>> {
    let mut result = vec![None; values.len()];
    if length == 0 {
        return result;
    }
    if length == 1 {
        return values.to_vec();
    }

    let x_mean = (length - 1) as f64 / 2.0;
    let denominator = (0..length)
        .map(|index| (index as f64 - x_mean).powi(2))
        .sum::<f64>();
    for index in (length - 1)..values.len() {
        let start = index + 1 - length;
        let window = &values[start..=index];
        if window.iter().any(Option::is_none) {
            continue;
        }
        let y_mean = window.iter().map(|value| value.unwrap()).sum::<f64>() / length as f64;
        let slope = window
            .iter()
            .enumerate()
            .map(|(x, value)| (x as f64 - x_mean) * (value.unwrap() - y_mean))
            .sum::<f64>()
            / denominator;
        result[index] = Some(y_mean + slope * (length - 1) as f64 - slope * x_mean);
    }
    result
}

fn mark_divergences(
    points: &mut [SqueezePoint],
    highs: &[f64],
    lows: &[f64],
    pivot_left: usize,
    pivot_right: usize,
) {
    let mut previous_low: Option<(usize, f64, f64)> = None;
    let mut previous_high: Option<(usize, f64, f64)> = None;
    if points.len() <= pivot_left + pivot_right {
        return;
    }

    for index in pivot_left..(points.len() - pivot_right) {
        let Some(value) = points[index].value else {
            continue;
        };
        let window_start = index - pivot_left;
        let window_end = index + pivot_right + 1;
        let window = &points[window_start..window_end];
        if window.iter().any(|point| point.value.is_none()) {
            continue;
        }

        let left = &points[window_start..index];
        let right = &points[index + 1..window_end];
        let is_pivot_low = left
            .iter()
            .filter_map(|point| point.value)
            .all(|left_value| value < left_value)
            && right
                .iter()
                .filter_map(|point| point.value)
                .all(|right_value| value <= right_value);
        let is_pivot_high = left
            .iter()
            .filter_map(|point| point.value)
            .all(|left_value| value > left_value)
            && right
                .iter()
                .filter_map(|point| point.value)
                .all(|right_value| value >= right_value);

        if is_pivot_low {
            if let Some((previous_index, previous_price, previous_value)) = previous_low
                && lows[index] < previous_price
                && value > previous_value
            {
                points[index].bullish_divergence_from =
                    Some([points[previous_index].time, previous_value]);
            }
            previous_low = Some((index, lows[index], value));
        }

        if is_pivot_high {
            if let Some((previous_index, previous_price, previous_value)) = previous_high
                && highs[index] > previous_price
                && value < previous_value
            {
                points[index].bearish_divergence_from =
                    Some([points[previous_index].time, previous_value]);
            }
            previous_high = Some((index, highs[index], value));
        }
    }
}

#[cfg(test)]
#[path = "property_tests.rs"]
mod property_tests;

#[cfg(test)]
mod tests {
    use super::{Config, calculate_samples, classify_momentum, mark_divergences};
    use crate::charts::{SqueezeMomentumColor, SqueezePoint, SqueezeState};

    const TEST_CONFIG: Config = Config {
        bb_length: 2,
        bb_multiplier: 2.0,
        kc_length: 2,
        kc_multiplier: 1.5,
        use_true_range: false,
        pivot_left: 1,
        pivot_right: 1,
    };

    #[test]
    fn momentum_uses_the_keltner_lookback_and_endpoint_linear_regression() {
        let samples = [
            (0.0, 12.0, 8.0, 10.0),
            (60.0, 14.0, 8.0, 12.0),
            (120.0, 18.0, 14.0, 16.0),
        ];

        let points = calculate_samples(&samples, TEST_CONFIG).unwrap();

        assert_eq!(points[0].value, None);
        assert_eq!(points[1].value, None);
        assert_eq!(points[2].value, Some(2.5));
        assert_eq!(
            points[2].histogram_color,
            Some(SqueezeMomentumColor::RisingPositive)
        );
    }

    #[test]
    fn histogram_colors_match_the_pine_momentum_rules() {
        let values = [1.0, 2.0, 1.5, -1.0, -2.0, -1.5];
        let colors = values
            .iter()
            .enumerate()
            .map(|(index, value)| {
                let previous = index.checked_sub(1).map(|i| values[i]).unwrap_or(0.0);
                classify_momentum(*value, previous)
            })
            .collect::<Vec<_>>();

        assert_eq!(
            colors,
            [
                SqueezeMomentumColor::RisingPositive,
                SqueezeMomentumColor::RisingPositive,
                SqueezeMomentumColor::FallingPositive,
                SqueezeMomentumColor::FallingNegative,
                SqueezeMomentumColor::FallingNegative,
                SqueezeMomentumColor::RisingNegative,
            ]
        );
    }

    #[test]
    fn identifies_squeeze_on_and_squeeze_off_from_the_band_relationship() {
        let squeeze_on = [(0.0, 12.0, 8.0, 10.0), (60.0, 12.0, 8.0, 10.0)];
        let squeeze_off = [(0.0, 11.0, 9.0, 10.0), (60.0, 21.0, 19.0, 20.0)];

        assert_eq!(
            calculate_samples(&squeeze_on, TEST_CONFIG).unwrap()[1].state,
            SqueezeState::On
        );
        assert_eq!(
            calculate_samples(&squeeze_off, TEST_CONFIG).unwrap()[1].state,
            SqueezeState::Off
        );
    }

    #[test]
    fn marks_regular_bullish_and_bearish_divergences_at_the_pivot_bar() {
        let mut bullish = divergence_points(&[0.0, -2.0, -1.0, -1.5, -1.0]);
        let lows = [10.0, 8.0, 10.0, 6.0, 10.0];
        let highs = [11.0; 5];
        mark_divergences(&mut bullish, &highs, &lows, 1, 1);
        assert_eq!(bullish[3].bullish_divergence_from, Some([1.0, -2.0]));

        let mut bearish = divergence_points(&[0.0, 5.0, 3.0, 4.0, 2.0]);
        let highs = [10.0, 12.0, 10.0, 15.0, 10.0];
        let lows = [9.0; 5];
        mark_divergences(&mut bearish, &highs, &lows, 1, 1);
        assert_eq!(bearish[3].bearish_divergence_from, Some([1.0, 5.0]));
    }

    #[test]
    fn divergence_comparison_uses_price_at_the_momentum_pivot() {
        let mut points = divergence_points(&[0.0, -2.0, -1.0, -1.5, -1.0]);
        let lows = [10.0, 8.0, 5.0, 9.0, 4.0];
        mark_divergences(&mut points, &[11.0; 5], &lows, 1, 1);

        assert_eq!(points[3].bullish_divergence_from, None);
    }

    #[test]
    fn rejects_non_finite_prices_and_inverted_ranges() {
        let mut samples = [(0.0, 12.0, 8.0, 10.0); 3];
        samples[1].1 = f64::NAN;
        assert!(calculate_samples(&samples, TEST_CONFIG).is_err());

        let mut samples = [(0.0, 12.0, 8.0, 10.0); 3];
        samples[1].2 = 15.0;
        assert!(calculate_samples(&samples, TEST_CONFIG).is_err());
    }

    fn divergence_points(values: &[f64]) -> Vec<SqueezePoint> {
        values
            .iter()
            .enumerate()
            .map(|(index, value)| SqueezePoint {
                time: index as f64,
                value: Some(*value),
                histogram_color: None,
                state: SqueezeState::NoSqueeze,
                bullish_divergence_from: None,
                bearish_divergence_from: None,
            })
            .collect()
    }
}
