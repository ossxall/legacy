use crate::{
    charts::{SqueezeIndicatorData, SqueezeMomentumColor, SqueezePoint, SqueezeState},
    market::{BarSnapshot, Candle, ExactOhlcv},
};

use super::{Config, DEFAULT_CONFIG, calculate, calculate_samples};

const PINE_SOURCE: &str = include_str!("../../../indicators/squeeze.pine");
const FLOAT_EPSILON: f64 = 2e-10;

#[derive(Clone, Copy)]
struct PinePoint {
    time: f64,
    value: Option<f64>,
    histogram_color: Option<SqueezeMomentumColor>,
    state: SqueezeState,
    bullish_divergence_from: Option<(usize, f64)>,
    bearish_divergence_from: Option<(usize, f64)>,
}

#[test]
fn pine_source_defaults_and_formulas_match_the_rust_indicator() {
    for source_fragment in [
        "length = input.int(20, title=\"BB Length\", minval=1)",
        "mult = input.float(2.0, title=\"BB MultFactor\")",
        "lengthKC = input.int(20, title=\"KC Length\", minval=1)",
        "multKC = input.float(1.5, title=\"KC MultFactor\")",
        "useTrueRange = input.bool(true, title=\"Use TrueRange (KC)\")",
        "pivotLeft = input.int(2, title=\"Bars to the left of the pivot\", minval=1)",
        "pivotRight = input.int(2, title=\"Bars to the right of the pivot\", minval=1)",
        "basis = ta.sma(source, length)",
        "dev = mult * ta.stdev(source, length)",
        "range = useTrueRange ? ta.tr(true) : high - low",
        "rangema = ta.sma(range, lengthKC)",
        "sqzOn = lowerBB > lowerKC and upperBB < upperKC",
        "sqzOff = lowerBB < lowerKC and upperBB > upperKC",
        "noSqz = not sqzOn and not sqzOff",
        "val = ta.linreg(",
        "ta.highest(high, lengthKC)",
        "ta.lowest(low, lengthKC)",
        "ta.sma(close, lengthKC)",
        "pivotLow = ta.pivotlow(val, pivotLeft, pivotRight)",
        "pivotHigh = ta.pivothigh(val, pivotLeft, pivotRight)",
        "currentPriceLow < previousBullPrice and pivotLow > previousBullMomentum",
        "currentPriceHigh > previousBearPrice and pivotHigh < previousBearMomentum",
        "val > nz(val[1]) ? color.lime : color.green",
        "val < nz(val[1]) ? color.red : color.maroon",
        "plot(val, color=bcolor, style=plot.style_histogram, linewidth=4)",
        "plot(0, color=scolor, style=plot.style_cross, linewidth=2)",
    ] {
        assert!(
            PINE_SOURCE.contains(source_fragment),
            "squeeze.pine no longer contains the expected formula/default: {source_fragment}"
        );
    }

    assert_eq!(DEFAULT_CONFIG.bb_length, 20);
    assert_eq!(DEFAULT_CONFIG.bb_multiplier, 2.0);
    assert_eq!(DEFAULT_CONFIG.kc_length, 20);
    assert_eq!(DEFAULT_CONFIG.kc_multiplier, 1.5);
    assert!(DEFAULT_CONFIG.use_true_range);
    assert_eq!(DEFAULT_CONFIG.pivot_left, 2);
    assert_eq!(DEFAULT_CONFIG.pivot_right, 2);

    let bars = generated_ohlc(0x5A17_2026, 1_200);
    let actual = calculate(&bars);
    assert_matches_pine(&bars, &actual, DEFAULT_CONFIG);
}

#[test]
fn generated_ohlc_series_match_the_pine_reference_bar_by_bar() {
    let configs = [
        DEFAULT_CONFIG,
        Config {
            bb_length: 7,
            bb_multiplier: 1.75,
            kc_length: 11,
            kc_multiplier: 1.25,
            use_true_range: false,
            pivot_left: 3,
            pivot_right: 4,
        },
        Config {
            bb_length: 31,
            bb_multiplier: 2.4,
            kc_length: 9,
            kc_multiplier: 1.8,
            use_true_range: true,
            pivot_left: 1,
            pivot_right: 5,
        },
        Config {
            bb_length: 1,
            bb_multiplier: 2.0,
            kc_length: 1,
            kc_multiplier: 1.5,
            use_true_range: false,
            pivot_left: 1,
            pivot_right: 1,
        },
    ];

    let mut squeeze_states_seen = [false; 3];
    let mut histogram_colors_seen = [false; 4];
    let mut saw_bullish_divergence = false;
    let mut saw_bearish_divergence = false;
    for seed in [0x1234_5678, 0xA5A5_2020, 0xDEAD_BEEF] {
        let bars = generated_ohlc(seed, 1_200);
        for config in configs {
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
            let actual = calculate_samples(&samples, config).unwrap();
            let expected = pine_reference(&bars, config);
            assert_points_match(&bars, &actual, &expected);

            for point in &actual {
                squeeze_states_seen[match point.state {
                    SqueezeState::NoSqueeze => 0,
                    SqueezeState::On => 1,
                    SqueezeState::Off => 2,
                }] = true;
                if let Some(color) = point.histogram_color {
                    histogram_colors_seen[match color {
                        SqueezeMomentumColor::RisingPositive => 0,
                        SqueezeMomentumColor::FallingPositive => 1,
                        SqueezeMomentumColor::FallingNegative => 2,
                        SqueezeMomentumColor::RisingNegative => 3,
                    }] = true;
                }
                saw_bullish_divergence |= point.bullish_divergence_from.is_some();
                saw_bearish_divergence |= point.bearish_divergence_from.is_some();
            }
        }
    }

    assert!(
        squeeze_states_seen.into_iter().all(|seen| seen),
        "generated candles must exercise no-squeeze, squeeze-on and squeeze-off"
    );
    assert!(
        histogram_colors_seen.into_iter().all(|seen| seen),
        "generated momentum must exercise all four Pine histogram colors"
    );
    assert!(
        saw_bullish_divergence,
        "no bullish divergence was exercised"
    );
    assert!(
        saw_bearish_divergence,
        "no bearish divergence was exercised"
    );
}

fn assert_matches_pine(bars: &[BarSnapshot], actual: &SqueezeIndicatorData, config: Config) {
    assert!(
        actual.error.is_none(),
        "Rust calculation failed: {:?}",
        actual.error
    );
    let expected = pine_reference(bars, config);
    assert_points_match(bars, &actual.points, &expected);
}

fn assert_points_match(bars: &[BarSnapshot], actual: &[SqueezePoint], expected: &[PinePoint]) {
    assert_eq!(actual.len(), expected.len());

    for (index, (actual, expected)) in actual.iter().zip(expected).enumerate() {
        assert_close("timestamp", index, actual.time, expected.time);
        assert_option_close("momentum", index, actual.value, expected.value);
        assert_eq!(
            actual.histogram_color, expected.histogram_color,
            "histogram color mismatch at bar {index}"
        );
        assert_eq!(
            actual.state, expected.state,
            "squeeze state mismatch at bar {index}"
        );
        assert_divergence_matches(
            "bullish divergence",
            index,
            actual.bullish_divergence_from,
            expected.bullish_divergence_from,
            bars,
        );
        assert_divergence_matches(
            "bearish divergence",
            index,
            actual.bearish_divergence_from,
            expected.bearish_divergence_from,
            bars,
        );
    }
}

fn assert_divergence_matches(
    label: &str,
    index: usize,
    actual: Option<[f64; 2]>,
    expected: Option<(usize, f64)>,
    bars: &[BarSnapshot],
) {
    match (actual, expected) {
        (Some([actual_time, actual_value]), Some((source_index, expected_value))) => {
            let expected_time = bars[source_index].timestamp_ms as f64 / 1_000.0;
            assert_close(
                &format!("{label} start time"),
                index,
                actual_time,
                expected_time,
            );
            assert_close(
                &format!("{label} start momentum"),
                index,
                actual_value,
                expected_value,
            );
        }
        (None, None) => {}
        (actual, expected) => {
            panic!("{label} mismatch at bar {index}: Rust={actual:?}, Pine={expected:?}");
        }
    }
}

fn assert_option_close(label: &str, index: usize, actual: Option<f64>, expected: Option<f64>) {
    match (actual, expected) {
        (Some(actual), Some(expected)) => assert_close(label, index, actual, expected),
        (None, None) => {}
        (actual, expected) => {
            panic!("{label} warmup mismatch at bar {index}: Rust={actual:?}, Pine={expected:?}");
        }
    }
}

fn assert_close(label: &str, index: usize, actual: f64, expected: f64) {
    let tolerance = FLOAT_EPSILON * expected.abs().max(1.0);
    assert!(
        (actual - expected).abs() <= tolerance,
        "{label} mismatch at bar {index}: Rust={actual:.16}, Pine={expected:.16}, tolerance={tolerance:.3e}"
    );
}

fn pine_reference(bars: &[BarSnapshot], config: Config) -> Vec<PinePoint> {
    let closes = bars
        .iter()
        .map(|bar| Some(bar.candle.close))
        .collect::<Vec<_>>();
    let highs = bars
        .iter()
        .map(|bar| Some(bar.candle.high))
        .collect::<Vec<_>>();
    let lows = bars
        .iter()
        .map(|bar| Some(bar.candle.low))
        .collect::<Vec<_>>();

    let basis = pine_sma(&closes, config.bb_length);
    let deviation = pine_stdev(&closes, config.bb_length);
    let upper_bb = basis
        .iter()
        .zip(&deviation)
        .map(|(basis, deviation)| match (basis, deviation) {
            (Some(basis), Some(deviation)) => Some(basis + config.bb_multiplier * deviation),
            _ => None,
        })
        .collect::<Vec<_>>();
    let lower_bb = basis
        .iter()
        .zip(&deviation)
        .map(|(basis, deviation)| match (basis, deviation) {
            (Some(basis), Some(deviation)) => Some(basis - config.bb_multiplier * deviation),
            _ => None,
        })
        .collect::<Vec<_>>();

    let ranges = bars
        .iter()
        .enumerate()
        .map(|(index, bar)| {
            let candle = bar.candle;
            let high_low = candle.high - candle.low;
            if config.use_true_range && index > 0 {
                let previous_close = bars[index - 1].candle.close;
                high_low
                    .max((candle.high - previous_close).abs())
                    .max((candle.low - previous_close).abs())
            } else {
                high_low
            }
        })
        .map(Some)
        .collect::<Vec<_>>();
    let kc_basis = pine_sma(&closes, config.kc_length);
    let range_mean = pine_sma(&ranges, config.kc_length);
    let upper_kc = kc_basis
        .iter()
        .zip(&range_mean)
        .map(|(basis, range)| match (basis, range) {
            (Some(basis), Some(range)) => Some(basis + range * config.kc_multiplier),
            _ => None,
        })
        .collect::<Vec<_>>();
    let lower_kc = kc_basis
        .iter()
        .zip(&range_mean)
        .map(|(basis, range)| match (basis, range) {
            (Some(basis), Some(range)) => Some(basis - range * config.kc_multiplier),
            _ => None,
        })
        .collect::<Vec<_>>();

    let squeeze_states = (0..bars.len())
        .map(|index| {
            let is_on = match (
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
            let is_off = match (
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
            if is_on {
                SqueezeState::On
            } else if is_off {
                SqueezeState::Off
            } else {
                SqueezeState::NoSqueeze
            }
        })
        .collect::<Vec<_>>();

    let highest = pine_rolling_extreme(&highs, config.kc_length, f64::max);
    let lowest = pine_rolling_extreme(&lows, config.kc_length, f64::min);
    let source = (0..bars.len())
        .map(
            |index| match (highest[index], lowest[index], kc_basis[index]) {
                (Some(highest), Some(lowest), Some(average_close)) => {
                    let midpoint = (highest + lowest) / 2.0;
                    Some(bars[index].candle.close - (midpoint + average_close) / 2.0)
                }
                _ => None,
            },
        )
        .collect::<Vec<_>>();
    let values = pine_linreg(&source, config.kc_length);
    let mut points = bars
        .iter()
        .enumerate()
        .map(|(index, bar)| {
            let value = values[index];
            let previous = index
                .checked_sub(1)
                .and_then(|previous| values[previous])
                .unwrap_or(0.0);
            PinePoint {
                time: bar.timestamp_ms as f64 / 1_000.0,
                value,
                histogram_color: value.map(|value| {
                    let rising = value > previous;
                    if value > 0.0 {
                        if rising {
                            SqueezeMomentumColor::RisingPositive
                        } else {
                            SqueezeMomentumColor::FallingPositive
                        }
                    } else if value < previous {
                        SqueezeMomentumColor::FallingNegative
                    } else {
                        SqueezeMomentumColor::RisingNegative
                    }
                }),
                state: squeeze_states[index],
                bullish_divergence_from: None,
                bearish_divergence_from: None,
            }
        })
        .collect::<Vec<_>>();

    pine_mark_divergences(&mut points, bars, config.pivot_left, config.pivot_right);
    points
}

fn pine_mark_divergences(
    points: &mut [PinePoint],
    bars: &[BarSnapshot],
    pivot_left: usize,
    pivot_right: usize,
) {
    let mut previous_low: Option<(usize, f64)> = None;
    let mut previous_high: Option<(usize, f64)> = None;

    for index in pivot_left..points.len().saturating_sub(pivot_right) {
        let Some(value) = points[index].value else {
            continue;
        };
        let start = index - pivot_left;
        let end = index + pivot_right + 1;
        let window = &points[start..end];
        if window.iter().any(|point| point.value.is_none()) {
            continue;
        }
        let left = points[start..index]
            .iter()
            .filter_map(|point| point.value)
            .collect::<Vec<_>>();
        let right = points[index + 1..end]
            .iter()
            .filter_map(|point| point.value)
            .collect::<Vec<_>>();
        let is_pivot_low = value < left.iter().copied().fold(f64::INFINITY, f64::min)
            && value <= right.iter().copied().fold(f64::INFINITY, f64::min);
        let is_pivot_high = value > left.iter().copied().fold(f64::NEG_INFINITY, f64::max)
            && value >= right.iter().copied().fold(f64::NEG_INFINITY, f64::max);

        if is_pivot_low {
            let current_price = bars[index].candle.low;
            if let Some((previous_index, previous_value)) = previous_low
                && current_price < bars[previous_index].candle.low
                && value > previous_value
            {
                points[index].bullish_divergence_from = Some((previous_index, previous_value));
            }
            previous_low = Some((index, value));
        }

        if is_pivot_high {
            let current_price = bars[index].candle.high;
            if let Some((previous_index, previous_value)) = previous_high
                && current_price > bars[previous_index].candle.high
                && value < previous_value
            {
                points[index].bearish_divergence_from = Some((previous_index, previous_value));
            }
            previous_high = Some((index, value));
        }
    }
}

// The Pine reference uses direct window scans instead of the Rust
// implementation's rolling sums and shared calculation helpers.
fn pine_sma(values: &[Option<f64>], length: usize) -> Vec<Option<f64>> {
    (0..values.len())
        .map(|index| {
            let Some(start) = (index + 1).checked_sub(length) else {
                return None;
            };
            let window = &values[start..=index];
            if window.iter().any(Option::is_none) {
                return None;
            }
            Some(window.iter().map(|value| value.unwrap()).sum::<f64>() / length as f64)
        })
        .collect()
}

fn pine_stdev(values: &[Option<f64>], length: usize) -> Vec<Option<f64>> {
    (0..values.len())
        .map(|index| {
            let start = (index + 1).checked_sub(length)?;
            let window = &values[start..=index];
            if window.iter().any(Option::is_none) {
                return None;
            }
            let mean = window.iter().map(|value| value.unwrap()).sum::<f64>() / length as f64;
            let variance = window
                .iter()
                .map(|value| (value.unwrap() - mean).powi(2))
                .sum::<f64>()
                / length as f64;
            Some(variance.sqrt())
        })
        .collect()
}

fn pine_rolling_extreme(
    values: &[Option<f64>],
    length: usize,
    operation: fn(f64, f64) -> f64,
) -> Vec<Option<f64>> {
    (0..values.len())
        .map(|index| {
            let start = (index + 1).checked_sub(length)?;
            values[start..=index]
                .iter()
                .copied()
                .collect::<Option<Vec<_>>>()?
                .into_iter()
                .reduce(operation)
        })
        .collect()
}

fn pine_linreg(values: &[Option<f64>], length: usize) -> Vec<Option<f64>> {
    (0..values.len())
        .map(|index| {
            let start = (index + 1).checked_sub(length)?;
            let window = values[start..=index]
                .iter()
                .copied()
                .collect::<Option<Vec<_>>>()?;
            if length == 1 {
                return window.first().copied();
            }

            let n = length as f64;
            let sum_x = (0..length).map(|x| x as f64).sum::<f64>();
            let sum_x_squared = (0..length).map(|x| (x as f64).powi(2)).sum::<f64>();
            let sum_y = window.iter().sum::<f64>();
            let sum_xy = window
                .iter()
                .enumerate()
                .map(|(x, y)| x as f64 * y)
                .sum::<f64>();
            let slope = (n * sum_xy - sum_x * sum_y) / (n * sum_x_squared - sum_x.powi(2));
            let intercept = (sum_y - slope * sum_x) / n;
            Some(intercept + slope * (length - 1) as f64)
        })
        .collect()
}

fn generated_ohlc(seed: u64, count: usize) -> Vec<BarSnapshot> {
    let mut state = seed.max(1);
    let mut close = 100.0 + (seed % 37) as f64;
    let mut bars = Vec::with_capacity(count);

    for index in 0..count {
        let drift = match (index / 72 + seed as usize % 4) % 4 {
            0 => 0.28,
            1 => -0.31,
            2 => 0.08,
            _ => -0.04,
        };
        let noise = (next_unit(&mut state) - 0.5) * 1.3;
        close = (close + drift + noise + (index as f64 * 0.17).sin() * 0.12).max(5.0);
        let high = close + next_unit(&mut state) * 1.4 + 0.05;
        let low = close - next_unit(&mut state) * 1.4 - 0.05;
        let timestamp_ms = index as u64 * 60_000;
        let candle = Candle {
            timestamp_ms,
            open: close,
            high,
            low,
            close,
            volume: 1.0 + next_unit(&mut state) * 100.0,
        };
        bars.push(BarSnapshot {
            timestamp_ms,
            candle,
            exact: ExactOhlcv::from_candle(candle),
            is_final: true,
        });
    }
    bars
}

fn next_unit(state: &mut u64) -> f64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    ((*state >> 11) as f64) / ((1_u64 << 53) as f64)
}
