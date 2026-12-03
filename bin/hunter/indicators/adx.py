"""Native ADX calculation and its directional lines using Wilder smoothing."""

import math


DEFAULT_TIMEPERIOD = 14
ADX_KEY_LEVEL = 20.0
MIN_TIMEPERIOD = 2
MAX_TIMEPERIOD = 100_000
TA_ZERO_EPSILON = 1e-14


def calculate_adx(candles, timeperiod=DEFAULT_TIMEPERIOD):
    """Return candles enriched with ADX, +DI, -DI, and downward reversals."""
    if (
        isinstance(timeperiod, bool)
        or not isinstance(timeperiod, int)
        or not MIN_TIMEPERIOD <= timeperiod <= MAX_TIMEPERIOD
    ):
        raise ValueError(
            f"timeperiod must be an integer between {MIN_TIMEPERIOD} and {MAX_TIMEPERIOD}"
        )

    candles = list(candles)
    rows = []
    prices = []
    for index, candle in enumerate(candles):
        try:
            high = float(candle["high"])
            low = float(candle["low"])
            close = float(candle["close"])
        except (KeyError, TypeError, ValueError) as exc:
            raise ValueError(
                f"Candle {index}: valid high, low, and close prices are required"
            ) from exc

        if not all(math.isfinite(value) for value in (high, low, close)) or high < low:
            raise ValueError(
                f"Candle {index}: high, low, and close must be finite and high >= low"
            )

        row = dict(candle)
        row.update(
            {
                "adx": None,
                "plus_di": None,
                "minus_di": None,
                "downward_reversal": False,
                "downward_reversal_above_keylevel": False,
            }
        )
        rows.append(row)
        prices.append((high, low, close))

    period = timeperiod
    first_adx_index = 2 * period - 1
    if len(prices) <= period:
        return rows

    inverse_period = 1.0 / period
    previous_plus_dm = 0.0
    previous_minus_dm = 0.0
    previous_true_range = 0.0

    for index in range(1, period):
        previous = prices[index - 1]
        current = prices[index]
        plus_dm, minus_dm = _directional_movement(previous, current)
        previous_plus_dm += plus_dm
        previous_minus_dm += minus_dm
        previous_true_range += _true_range(previous, current)

    sum_dx = 0.0
    previous_adx = 0.0
    for index in range(period, len(prices)):
        previous = prices[index - 1]
        current = prices[index]
        plus_dm, minus_dm = _directional_movement(previous, current)
        previous_plus_dm = (
            previous_plus_dm - previous_plus_dm * inverse_period + plus_dm
        )
        previous_minus_dm = (
            previous_minus_dm - previous_minus_dm * inverse_period + minus_dm
        )
        previous_true_range = (
            previous_true_range
            - previous_true_range * inverse_period
            + _true_range(previous, current)
        )

        if previous_true_range > 0.0:
            plus_di = 100.0 * (previous_plus_dm / previous_true_range)
            minus_di = 100.0 * (previous_minus_dm / previous_true_range)
        else:
            plus_di = 0.0
            minus_di = 0.0

        rows[index]["plus_di"] = plus_di
        rows[index]["minus_di"] = minus_di

        di_sum = plus_di + minus_di
        dx = None
        if previous_true_range > 0.0 and not _is_ta_zero(di_sum):
            dx = 100.0 * (abs(plus_di - minus_di) / di_sum)

        if index <= first_adx_index:
            sum_dx += dx if dx is not None else 0.0
            if index == first_adx_index:
                previous_adx = sum_dx * inverse_period
                rows[index]["adx"] = previous_adx
        else:
            if dx is not None:
                previous_adx = previous_adx - (previous_adx - dx) * inverse_period
            rows[index]["adx"] = previous_adx

    _mark_downward_reversals(rows)
    return rows


def _directional_movement(previous, current):
    diff_plus = current[0] - previous[0]
    diff_minus = previous[1] - current[1]
    plus_dm = diff_plus if diff_plus - diff_minus > 0.0 and diff_plus > 0.0 else 0.0
    minus_dm = (
        diff_minus if diff_minus - diff_plus > 0.0 and diff_minus > 0.0 else 0.0
    )
    return plus_dm, minus_dm


def _true_range(previous, current):
    return max(
        current[0] - current[1],
        abs(current[0] - previous[2]),
        abs(current[1] - previous[2]),
    )


def _is_ta_zero(value):
    return -TA_ZERO_EPSILON < value < TA_ZERO_EPSILON


def _mark_downward_reversals(rows):
    for index in range(2, len(rows)):
        before_peak = rows[index - 2]["adx"]
        peak = rows[index - 1]["adx"]
        after_peak = rows[index]["adx"]
        if (
            before_peak is not None
            and peak is not None
            and after_peak is not None
            and before_peak <= peak
            and after_peak < peak
        ):
            rows[index - 1]["downward_reversal"] = True
            if peak > ADX_KEY_LEVEL:
                rows[index - 1]["downward_reversal_above_keylevel"] = True
