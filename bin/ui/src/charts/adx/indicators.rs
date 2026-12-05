use std::sync::Arc;

use crate::{
    charts::{AdxIndicatorData, AdxPoint},
    market::BarSnapshot,
};

use super::PERIOD;

pub(super) fn calculate(bars: &[BarSnapshot]) -> AdxIndicatorData {
    if bars.is_empty() {
        return AdxIndicatorData::default();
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

    match calculate_samples(&samples) {
        Ok(points) => AdxIndicatorData {
            points: points.into(),
            error: None,
        },
        Err(error) => AdxIndicatorData {
            points: Arc::from([]),
            error: Some(error),
        },
    }
}

fn calculate_samples(samples: &[(f64, f64, f64, f64)]) -> Result<Vec<AdxPoint>, String> {
    let mut points = samples
        .iter()
        .map(|sample| AdxPoint {
            time: sample.0,
            adx: None,
            plus_di: None,
            minus_di: None,
            downward_reversal: false,
        })
        .collect::<Vec<_>>();

    if samples.iter().any(|sample| {
        !sample.0.is_finite()
            || !sample.1.is_finite()
            || !sample.2.is_finite()
            || !sample.3.is_finite()
            || sample.1 < sample.2
    }) {
        return Err("ADX needs finite timestamps and OHLC prices, with high >= low".to_owned());
    }

    let period = PERIOD as usize;
    let first_adx_index = 2 * period - 1;
    if samples.len() <= period {
        return Ok(points);
    }

    let inv_period = 1.0 / PERIOD as f64;
    let mut previous_plus_dm = 0.0;
    let mut previous_minus_dm = 0.0;
    let mut previous_true_range = 0.0;

    // Seed Wilder's smoothed movement and true range with the first period - 1
    // changes; the next bar produces the first DI values.
    for index in 1..period {
        let (plus_dm, minus_dm) = directional_movement(samples[index - 1], samples[index]);
        previous_plus_dm += plus_dm;
        previous_minus_dm += minus_dm;
        previous_true_range += true_range(samples[index - 1], samples[index]);
    }

    let mut sum_dx = 0.0;
    let mut previous_adx = 0.0;
    for index in period..samples.len() {
        let (plus_dm, minus_dm) = directional_movement(samples[index - 1], samples[index]);
        previous_plus_dm = previous_plus_dm - previous_plus_dm * inv_period + plus_dm;
        previous_minus_dm = previous_minus_dm - previous_minus_dm * inv_period + minus_dm;
        previous_true_range = previous_true_range - previous_true_range * inv_period
            + true_range(samples[index - 1], samples[index]);

        let (plus_di, minus_di) = if previous_true_range > 0.0 {
            (
                100.0 * (previous_plus_dm / previous_true_range),
                100.0 * (previous_minus_dm / previous_true_range),
            )
        } else {
            (0.0, 0.0)
        };
        points[index].plus_di = Some(plus_di);
        points[index].minus_di = Some(minus_di);

        let di_sum = plus_di + minus_di;
        let dx = (previous_true_range > 0.0 && !is_ta_zero(di_sum))
            .then(|| 100.0 * ((plus_di - minus_di).abs() / di_sum));

        if index <= first_adx_index {
            // A zero-range or zero-DI bar contributes zero to the initial
            // average.
            sum_dx += dx.unwrap_or(0.0);
            if index == first_adx_index {
                previous_adx = sum_dx * inv_period;
                points[index].adx = Some(previous_adx);
            }
        } else {
            if let Some(dx) = dx {
                previous_adx = previous_adx - (previous_adx - dx) * inv_period;
            }
            points[index].adx = Some(previous_adx);
        }
    }

    mark_adx_downward_reversals(&mut points);
    Ok(points)
}

fn mark_adx_downward_reversals(points: &mut [AdxPoint]) {
    for index in 2..points.len() {
        let (Some(before_peak), Some(peak), Some(after_peak)) = (
            points[index - 2].adx,
            points[index - 1].adx,
            points[index].adx,
        ) else {
            continue;
        };
        if before_peak <= peak && after_peak < peak {
            points[index - 1].downward_reversal = true;
        }
    }
}

fn directional_movement(
    previous: (f64, f64, f64, f64),
    current: (f64, f64, f64, f64),
) -> (f64, f64) {
    let diff_plus = current.1 - previous.1;
    let diff_minus = previous.2 - current.2;
    let plus_dm = if diff_plus - diff_minus > 0.0 && diff_plus > 0.0 {
        diff_plus
    } else {
        0.0
    };
    let minus_dm = if diff_minus - diff_plus > 0.0 && diff_minus > 0.0 {
        diff_minus
    } else {
        0.0
    };
    (plus_dm, minus_dm)
}

fn true_range(previous: (f64, f64, f64, f64), current: (f64, f64, f64, f64)) -> f64 {
    let high_low = current.1 - current.2;
    let high_previous_close = (current.1 - previous.3).abs();
    let low_previous_close = (current.2 - previous.3).abs();
    high_low.max(high_previous_close).max(low_previous_close)
}

fn is_ta_zero(value: f64) -> bool {
    const TA_EPSILON: f64 = 1.0e-14;
    -TA_EPSILON < value && value < TA_EPSILON
}

#[cfg(test)]
mod tests {
    use ta_lib::Core;

    use super::calculate_samples;
    use crate::charts::{AdxPoint, adx::PERIOD};

    #[test]
    fn adx_and_directional_lines_start_at_their_expected_lookbacks() {
        let samples = trend_samples(80);
        let points = calculate_samples(&samples).unwrap();

        assert_eq!(points.len(), samples.len());
        assert!(
            points[..PERIOD as usize]
                .iter()
                .all(|point| point.plus_di.is_none())
        );
        assert!(
            points[..(2 * PERIOD - 1) as usize]
                .iter()
                .all(|point| point.adx.is_none())
        );
        assert!(points[PERIOD as usize].plus_di.is_some());
        assert!(points[(2 * PERIOD - 1) as usize].adx.is_some());
    }

    #[test]
    fn monotonic_rise_has_plus_di_and_maximum_adx() {
        let points = calculate_samples(&rising_samples(60)).unwrap();

        let first_di = points[PERIOD as usize];
        assert!((first_di.plus_di.unwrap() - 50.0).abs() < 1.0e-12);
        assert_eq!(first_di.minus_di, Some(0.0));

        let first_adx = points[(2 * PERIOD - 1) as usize];
        assert!((first_adx.adx.unwrap() - 100.0).abs() < 1.0e-12);
        assert_eq!(points.last().unwrap().adx, Some(100.0));
    }

    #[test]
    fn zero_true_range_produces_zero_di_and_adx_without_dividing_by_zero() {
        let samples = vec![(0.0, 10.0, 10.0, 10.0); 40];
        let points = calculate_samples(&samples).unwrap();

        assert_eq!(points[PERIOD as usize].plus_di, Some(0.0));
        assert_eq!(points[PERIOD as usize].minus_di, Some(0.0));
        assert_eq!(points[(2 * PERIOD - 1) as usize].adx, Some(0.0));
    }

    #[test]
    fn adx_and_directional_lines_match_talib() {
        let trend = trend_samples(180);
        let tiny_prices = trend
            .iter()
            .map(|(time, high, low, close)| (*time, high * 1.0e-18, low * 1.0e-18, close * 1.0e-18))
            .collect();
        let flat_range = (0..80)
            .map(|index| (index as f64, 11.0, 9.0, 10.0))
            .collect();

        for (name, samples) in [
            ("mixed trend", trend),
            ("tiny prices", tiny_prices),
            ("zero true range", vec![(0.0, 10.0, 10.0, 10.0); 80]),
            ("zero directional movement", flat_range),
        ] {
            assert_matches_talib(name, &samples);
        }
    }

    #[test]
    fn marks_downward_reversals_at_adx_peaks() {
        let mut points = [10.0, 12.0, 15.0, 15.0, 14.0, 13.0, 16.0, 14.0].map(|adx| AdxPoint {
            time: 0.0,
            adx: Some(adx),
            plus_di: None,
            minus_di: None,
            downward_reversal: false,
        });

        super::mark_adx_downward_reversals(&mut points);

        let reversals = points
            .iter()
            .enumerate()
            .filter(|(_, point)| point.downward_reversal)
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        assert_eq!(reversals, [3, 6]);
    }

    #[test]
    fn rejects_non_finite_or_inverted_price_ranges() {
        let mut samples = rising_samples(40);
        samples[2].1 = f64::NAN;
        assert!(calculate_samples(&samples).is_err());

        let mut samples = rising_samples(40);
        samples[2].1 = samples[2].2 - 1.0;
        assert!(calculate_samples(&samples).is_err());
    }

    fn trend_samples(count: usize) -> Vec<(f64, f64, f64, f64)> {
        (0..count)
            .map(|index| {
                let base = 100.0 + index as f64 * 0.4 + (index as f64 * 0.31).sin() * 1.5;
                (
                    index as f64 * 60.0,
                    base + 1.2,
                    base - 1.0,
                    base + (index as f64 * 0.17).cos() * 0.4,
                )
            })
            .collect()
    }

    fn rising_samples(count: usize) -> Vec<(f64, f64, f64, f64)> {
        (0..count)
            .map(|index| {
                let base = 100.0 + index as f64;
                (index as f64 * 60.0, base + 1.0, base - 1.0, base)
            })
            .collect()
    }

    fn assert_matches_talib(name: &str, samples: &[(f64, f64, f64, f64)]) {
        let points = calculate_samples(samples).unwrap();
        let highs = samples.iter().map(|sample| sample.1).collect::<Vec<_>>();
        let lows = samples.iter().map(|sample| sample.2).collect::<Vec<_>>();
        let closes = samples.iter().map(|sample| sample.3).collect::<Vec<_>>();
        let end_index = samples.len() - 1;
        let core = Core::new();

        let mut expected_adx = vec![0.0; samples.len()];
        let adx_range = core
            .adx(
                0,
                end_index,
                &highs,
                &lows,
                &closes,
                PERIOD,
                &mut expected_adx,
            )
            .unwrap();
        let mut expected_plus_di = vec![0.0; samples.len()];
        let plus_di_range = core
            .plus_di(
                0,
                end_index,
                &highs,
                &lows,
                &closes,
                PERIOD,
                &mut expected_plus_di,
            )
            .unwrap();
        let mut expected_minus_di = vec![0.0; samples.len()];
        let minus_di_range = core
            .minus_di(
                0,
                end_index,
                &highs,
                &lows,
                &closes,
                PERIOD,
                &mut expected_minus_di,
            )
            .unwrap();

        assert_talib_series(name, "ADX", &points, adx_range, &expected_adx, |point| {
            point.adx
        });
        assert_talib_series(
            name,
            "+DI",
            &points,
            plus_di_range,
            &expected_plus_di,
            |point| point.plus_di,
        );
        assert_talib_series(
            name,
            "-DI",
            &points,
            minus_di_range,
            &expected_minus_di,
            |point| point.minus_di,
        );
    }

    fn assert_talib_series(
        case: &str,
        indicator: &str,
        points: &[AdxPoint],
        range: ta_lib::OutRange,
        expected: &[f64],
        actual_at: impl Fn(&AdxPoint) -> Option<f64>,
    ) {
        for (bar_index, point) in points.iter().enumerate() {
            let expected_value = (range.beg_idx..range.beg_idx + range.count)
                .contains(&bar_index)
                .then(|| expected[bar_index - range.beg_idx]);
            let actual_value = actual_at(point);
            assert_eq!(
                actual_value.is_some(),
                expected_value.is_some(),
                "{case} {indicator} output presence differs at bar {bar_index}"
            );
            if let (Some(actual), Some(expected)) = (actual_value, expected_value) {
                let difference = (actual - expected).abs();
                assert!(
                    difference <= 1.0e-10,
                    "{case} {indicator} differs at bar {bar_index}: UI={actual:.17}, TA-Lib={expected:.17}, delta={difference:.3e}"
                );
            }
        }
    }
}
