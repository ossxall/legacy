use crate::{
    charts::WavePoint,
    market::{BarSnapshot, Candle, ExactOhlcv},
};

use super::{Config, calculate, calculate_with_config};

const PINE_SOURCE: &str = include_str!("../../../../indicators/wave.pine");
const FLOAT_EPSILON: f64 = 2e-10;

#[derive(Clone, Copy)]
struct PineConfig {
    bb_use_ema: bool,
    bb_filter: bool,
    squeeze_filter: bool,
    bb_length: usize,
    bb_multiplier: f64,
    fast_ema_length: usize,
    ao_fast_length: usize,
    ao_slow_length: usize,
    squeeze_length: usize,
    squeeze_threshold: f64,
}

const PINE_DEFAULTS: PineConfig = PineConfig {
    bb_use_ema: false,
    bb_filter: false,
    squeeze_filter: false,
    bb_length: 20,
    bb_multiplier: 2.0,
    fast_ema_length: 3,
    ao_fast_length: 5,
    ao_slow_length: 34,
    squeeze_length: 100,
    squeeze_threshold: 50.0,
};

#[derive(Clone, Copy)]
struct PinePoint {
    time: f64,
    high: f64,
    low: f64,
    basis: Option<f64>,
    upper: Option<f64>,
    lower: Option<f64>,
    fast_ema: Option<f64>,
    squeeze_upper: Option<f64>,
    squeeze_lower: Option<f64>,
    squeeze_pct: Option<f64>,
    squeeze_active: bool,
    buy: bool,
    sell: bool,
}

#[test]
fn pine_source_defaults_and_signal_rules_match_the_rust_indicator() {
    for source_fragment in [
        "bb_use_ema = input(false, title=\"Use EMA for Bollinger Band\")",
        "bb_filter = input(false, title=\"Filter Buy/Sell with Bollinger Bands\")",
        "sqz_filter = input(false, title=\"Flter Buy/Sell with BB squeeze\")",
        "bb_length = input(20, minval=1, title=\"Bollinger Length\")",
        "bb_mult = input(2.0, title=\"Base Multiplier\", minval=0.5, maxval=10)",
        "fast_ma_len = input(3, title=\"Fast EMA length\", minval=2)",
        "nLengthSlow = input(34, minval=1, title=\"Awesome Length Slow\")",
        "nLengthFast = input(5, minval=1, title=\"Awesome Length Fast\")",
        "sqz_length = input(100, \"BB Relative Squeeze Length\", minval=5)",
        "sqz_threshold = input(50, \"BB Squeeze Threshold %\", maxval=99, step=5)",
        "bb_basis = bb_use_ema ? ema_1 : sma_1",
        "fast_ma = ema(bb_source, fast_ma_len)",
        "dev = stdev(bb_source, bb_length)",
        "bb_upper = bb_basis + bb_dev",
        "bb_lower = bb_basis - bb_dev",
        "xSMA1_hl2 = sma(hl2, nLengthFast)",
        "xSMA2_hl2 = sma(hl2, nLengthSlow)",
        "xSMA1_SMA2 = xSMA1_hl2 - xSMA2_hl2",
        "avgspread = sma(spread, sqz_length)",
        "bb_squeeze = spread / avgspread * 100",
        "bb_offset = atr(14) * 0.5",
        "bb_sqz_upper = bb_upper + bb_offset",
        "bb_sqz_lower = bb_lower - bb_offset",
        "crossunder(fast_ma, bb_basis)",
        "crossover(fast_ma, bb_basis)",
        "abs(AO) == 2",
        "abs(AO) == 1",
        "close < bb_basis and abs(AO) == 2",
        "close > bb_basis and abs(AO) == 1",
        "not bb_filter or close > bb_lower",
        "not bb_filter or close < bb_upper",
        "not sqz_filter or bb_squeeze > sqz_threshold",
    ] {
        assert!(
            PINE_SOURCE.contains(source_fragment),
            "wave.pine no longer contains expected formula/default: {source_fragment}"
        );
    }

    let bars = generated_ohlc(0xBBA0_2020, 900);
    assert_equivalent(&bars, calculate(&bars).points.as_ref(), PINE_DEFAULTS);
}

#[test]
fn generated_ohlc_series_match_the_pine_reference_bar_by_bar() {
    let configurable = PineConfig {
        bb_use_ema: true,
        bb_filter: true,
        squeeze_filter: true,
        bb_length: 17,
        bb_multiplier: 1.5,
        fast_ema_length: 4,
        ao_fast_length: 7,
        ao_slow_length: 21,
        squeeze_length: 25,
        squeeze_threshold: 55.0,
    };
    let config = Config {
        use_ema_for_bb: configurable.bb_use_ema,
        bb_filter: configurable.bb_filter,
        squeeze_filter: configurable.squeeze_filter,
        bb_length: configurable.bb_length,
        bb_multiplier: configurable.bb_multiplier,
        fast_ema_length: configurable.fast_ema_length,
        ao_fast_length: configurable.ao_fast_length,
        ao_slow_length: configurable.ao_slow_length,
        squeeze_length: configurable.squeeze_length,
        squeeze_threshold: configurable.squeeze_threshold,
    };

    let mut buy_signals = 0;
    let mut sell_signals = 0;
    for seed in [0x1234_5678, 0xA5A5_2020, 0xDEAD_BEEF] {
        let bars = generated_ohlc(seed, 900);
        let points = calculate_with_config(&bars, config).points;
        assert_equivalent(&bars, points.as_ref(), configurable);
        buy_signals += points.iter().filter(|point| point.buy).count();
        sell_signals += points.iter().filter(|point| point.sell).count();
    }

    assert!(
        buy_signals > 0,
        "generated series should exercise Buy signals"
    );
    assert!(
        sell_signals > 0,
        "generated series should exercise Sell signals"
    );
}

fn assert_equivalent(bars: &[BarSnapshot], actual: &[WavePoint], config: PineConfig) {
    let expected = pine_reference(bars, config);
    assert_eq!(actual.len(), expected.len());

    for (index, (actual, expected)) in actual.iter().zip(&expected).enumerate() {
        assert_eq!(
            actual.time, expected.time,
            "timestamp mismatch at bar {index}"
        );
        assert_eq!(actual.high, expected.high, "high mismatch at bar {index}");
        assert_eq!(actual.low, expected.low, "low mismatch at bar {index}");
        assert_option_close("basis", index, actual.basis, expected.basis);
        assert_option_close("upper band", index, actual.upper_band, expected.upper);
        assert_option_close("lower band", index, actual.lower_band, expected.lower);
        assert_option_close("fast EMA", index, actual.fast_ema, expected.fast_ema);
        assert_option_close(
            "squeeze upper",
            index,
            actual.squeeze_upper,
            expected.squeeze_upper,
        );
        assert_option_close(
            "squeeze lower",
            index,
            actual.squeeze_lower,
            expected.squeeze_lower,
        );
        assert_option_close(
            "squeeze percentage",
            index,
            actual.squeeze_pct,
            expected.squeeze_pct,
        );
        assert_eq!(
            actual.squeeze_active, expected.squeeze_active,
            "squeeze state mismatch at bar {index}"
        );
        assert_eq!(actual.buy, expected.buy, "Buy mismatch at bar {index}");
        assert_eq!(actual.sell, expected.sell, "Sell mismatch at bar {index}");
    }
}

fn assert_option_close(label: &str, index: usize, actual: Option<f64>, expected: Option<f64>) {
    match (actual, expected) {
        (Some(actual), Some(expected)) => {
            let tolerance = FLOAT_EPSILON * expected.abs().max(1.0);
            assert!(
                (actual - expected).abs() <= tolerance,
                "{label} mismatch at bar {index}: Rust={actual:.16}, Pine={expected:.16}, tolerance={tolerance:.3e}"
            );
        }
        (None, None) => {}
        (actual, expected) => {
            panic!("{label} warmup mismatch at bar {index}: Rust={actual:?}, Pine={expected:?}");
        }
    }
}

fn pine_reference(bars: &[BarSnapshot], config: PineConfig) -> Vec<PinePoint> {
    let closes = bars
        .iter()
        .map(|bar| Some(bar.candle.close))
        .collect::<Vec<_>>();
    let hl2 = bars
        .iter()
        .map(|bar| Some((bar.candle.high + bar.candle.low) * 0.5))
        .collect::<Vec<_>>();

    let bb_sma = pine_sma(&closes, config.bb_length);
    let bb_ema = pine_ema(&closes, config.bb_length);
    let basis = if config.bb_use_ema { bb_ema } else { bb_sma };
    let fast_ema = pine_ema(&closes, config.fast_ema_length);
    let deviation = pine_stdev(&closes, config.bb_length);
    let upper = basis
        .iter()
        .zip(&deviation)
        .map(|(basis, deviation)| match (basis, deviation) {
            (Some(basis), Some(deviation)) => Some(basis + config.bb_multiplier * deviation),
            _ => None,
        })
        .collect::<Vec<_>>();
    let lower = basis
        .iter()
        .zip(&deviation)
        .map(|(basis, deviation)| match (basis, deviation) {
            (Some(basis), Some(deviation)) => Some(basis - config.bb_multiplier * deviation),
            _ => None,
        })
        .collect::<Vec<_>>();

    let ao_fast = pine_sma(&hl2, config.ao_fast_length);
    let ao_slow = pine_sma(&hl2, config.ao_slow_length);
    let ao = ao_fast
        .iter()
        .zip(&ao_slow)
        .map(|(fast, slow)| match (fast, slow) {
            (Some(fast), Some(slow)) => Some(fast - slow),
            _ => None,
        })
        .collect::<Vec<_>>();
    let mut ao_direction = vec![None; bars.len()];
    let mut previous_ao = None;
    for (index, value) in ao.iter().copied().enumerate() {
        if let Some(value) = value {
            let is_rising = match previous_ao {
                Some(previous) => value > previous,
                None => false,
            };
            ao_direction[index] = Some(if value >= 0.0 {
                if is_rising { 1_i8 } else { 2_i8 }
            } else if is_rising {
                -1_i8
            } else {
                -2_i8
            });
            previous_ao = Some(value);
        }
    }

    let spread = upper
        .iter()
        .zip(&lower)
        .map(|(upper, lower)| match (upper, lower) {
            (Some(upper), Some(lower)) => Some(upper - lower),
            _ => None,
        })
        .collect::<Vec<_>>();
    let average_spread = pine_sma(&spread, config.squeeze_length);
    let squeeze_pct = spread
        .iter()
        .zip(&average_spread)
        .map(|(spread, average)| match (spread, average) {
            (Some(spread), Some(average)) if *average > 0.0 => Some(spread / average * 100.0),
            _ => None,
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
        .map(Some)
        .collect::<Vec<_>>();
    let atr = pine_rma(&true_ranges, 14);
    let squeeze_upper = upper
        .iter()
        .zip(&atr)
        .map(|(upper, atr)| match (upper, atr) {
            (Some(upper), Some(atr)) => Some(upper + atr * 0.5),
            _ => None,
        })
        .collect::<Vec<_>>();
    let squeeze_lower = lower
        .iter()
        .zip(&atr)
        .map(|(lower, atr)| match (lower, atr) {
            (Some(lower), Some(atr)) => Some(lower - atr * 0.5),
            _ => None,
        })
        .collect::<Vec<_>>();

    bars.iter()
        .enumerate()
        .map(|(index, bar)| {
            let close = bar.candle.close;
            let buy = index > 0
                && pine_crossover(
                    fast_ema[index - 1],
                    fast_ema[index],
                    basis[index - 1],
                    basis[index],
                )
                && basis[index].is_some_and(|basis| close > basis)
                && ao_direction[index].is_some_and(|direction| direction.abs() == 1)
                && (!config.bb_filter || upper[index].is_some_and(|upper| close < upper))
                && (!config.squeeze_filter
                    || squeeze_pct[index].is_some_and(|value| value > config.squeeze_threshold));
            let sell = index > 0
                && pine_crossunder(
                    fast_ema[index - 1],
                    fast_ema[index],
                    basis[index - 1],
                    basis[index],
                )
                && basis[index].is_some_and(|basis| close < basis)
                && ao_direction[index].is_some_and(|direction| direction.abs() == 2)
                && (!config.bb_filter || lower[index].is_some_and(|lower| close > lower))
                && (!config.squeeze_filter
                    || squeeze_pct[index].is_some_and(|value| value > config.squeeze_threshold));

            PinePoint {
                time: bar.candle.timestamp_ms as f64 / 1_000.0,
                high: bar.candle.high,
                low: bar.candle.low,
                basis: basis[index],
                upper: upper[index],
                lower: lower[index],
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
        .collect()
}

// Reference implementations below deliberately use direct window scans rather
// than the production sliding-window helpers.
fn pine_sma(values: &[Option<f64>], length: usize) -> Vec<Option<f64>> {
    let mut result = vec![None; values.len()];
    if length == 0 {
        return result;
    }

    for (index, result_value) in result.iter_mut().enumerate() {
        let samples = values[..=index]
            .iter()
            .rev()
            .filter_map(|value| *value)
            .take(length)
            .collect::<Vec<_>>();
        if samples.len() == length {
            *result_value = Some(samples.iter().sum::<f64>() / length as f64);
        }
    }
    result
}

fn pine_stdev(values: &[Option<f64>], length: usize) -> Vec<Option<f64>> {
    let mut result = vec![None; values.len()];
    if length == 0 {
        return result;
    }

    for (index, result_value) in result.iter_mut().enumerate() {
        let samples = values[..=index]
            .iter()
            .rev()
            .filter_map(|value| *value)
            .take(length)
            .collect::<Vec<_>>();
        if samples.len() != length {
            continue;
        }
        let mean = samples.iter().sum::<f64>() / length as f64;
        let population_variance = samples
            .iter()
            .map(|value| (value - mean).powi(2))
            .sum::<f64>()
            / length as f64;
        *result_value = Some(population_variance.sqrt());
    }
    result
}

fn pine_ema(values: &[Option<f64>], length: usize) -> Vec<Option<f64>> {
    let mut result = vec![None; values.len()];
    if length == 0 {
        return result;
    }
    let alpha = 2.0 / (length as f64 + 1.0);
    let mut previous = None;
    for (index, value) in values.iter().copied().enumerate() {
        if let Some(value) = value {
            let current =
                previous.map_or(value, |previous| alpha * value + (1.0 - alpha) * previous);
            result[index] = Some(current);
            previous = Some(current);
        }
    }
    result
}

fn pine_rma(values: &[Option<f64>], length: usize) -> Vec<Option<f64>> {
    let mut result = vec![None; values.len()];
    if length == 0 {
        return result;
    }
    let mut seed = Vec::with_capacity(length);
    let mut previous = None;
    for (index, value) in values.iter().copied().enumerate() {
        let Some(value) = value else {
            continue;
        };
        if let Some(previous_value) = previous {
            let current = ((length - 1) as f64 * previous_value + value) / length as f64;
            result[index] = Some(current);
            previous = Some(current);
        } else {
            seed.push(value);
            if seed.len() == length {
                let initial = seed.iter().sum::<f64>() / length as f64;
                result[index] = Some(initial);
                previous = Some(initial);
            }
        }
    }
    result
}

fn pine_crossover(
    previous_fast: Option<f64>,
    fast: Option<f64>,
    previous_basis: Option<f64>,
    basis: Option<f64>,
) -> bool {
    match (previous_fast, fast, previous_basis, basis) {
        (Some(previous_fast), Some(fast), Some(previous_basis), Some(basis)) => {
            fast > basis && previous_fast <= previous_basis
        }
        _ => false,
    }
}

fn pine_crossunder(
    previous_fast: Option<f64>,
    fast: Option<f64>,
    previous_basis: Option<f64>,
    basis: Option<f64>,
) -> bool {
    match (previous_fast, fast, previous_basis, basis) {
        (Some(previous_fast), Some(fast), Some(previous_basis), Some(basis)) => {
            fast < basis && previous_fast >= previous_basis
        }
        _ => false,
    }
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
