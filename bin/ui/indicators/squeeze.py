"""Squeeze Momentum Indicator calculation from the legacy script."""

import math


BB_LENGTH = 20
BB_MULTIPLIER = 2.0
KC_LENGTH = 20
KC_MULTIPLIER = 1.5
USE_TRUE_RANGE = True
DIVERGENCE_PIVOT_LEFT = 2
DIVERGENCE_PIVOT_RIGHT = 2


def _validate_period(value, name):
    if isinstance(value, bool) or not isinstance(value, int):
        raise ValueError(f"{name} must be an integer")
    if value < 1:
        raise ValueError(f"{name} must be greater than or equal to 1")


def _validate_multiplier(value, name):
    if isinstance(value, bool):
        raise ValueError(f"{name} must be a finite number")
    try:
        value = float(value)
    except (TypeError, ValueError) as exc:
        raise ValueError(f"{name} must be a finite number") from exc
    if not math.isfinite(value):
        raise ValueError(f"{name} must be a finite number")
    return value


def _sma(values, length):
    result = [None] * len(values)
    for index in range(length - 1, len(values)):
        window = values[index - length + 1 : index + 1]
        if all(value is not None for value in window):
            result[index] = math.fsum(window) / length
    return result


def _stdev(values, length):
    """Population standard deviation, like ``stdev`` by default."""
    result = [None] * len(values)
    for index in range(length - 1, len(values)):
        window = values[index - length + 1 : index + 1]
        mean = math.fsum(window) / length
        result[index] = math.sqrt(
            math.fsum((value - mean) ** 2 for value in window) / length
        )
    return result


def _rolling_extreme(values, length, operation):
    result = [None] * len(values)
    for index in range(length - 1, len(values)):
        window = values[index - length + 1 : index + 1]
        result[index] = operation(window)
    return result


def _linreg(values, length):
    """``linreg(values, length, 0)``: regression value at the endpoint."""
    result = [None] * len(values)
    if length == 1:
        return list(values)

    x_mean = (length - 1) / 2.0
    denominator = math.fsum((index - x_mean) ** 2 for index in range(length))
    for index in range(length - 1, len(values)):
        window = values[index - length + 1 : index + 1]
        if any(value is None for value in window):
            continue
        y_mean = math.fsum(window) / length
        slope = math.fsum(
            (x - x_mean) * (value - y_mean)
            for x, value in enumerate(window)
        ) / denominator
        result[index] = y_mean + slope * (length - 1 - x_mean)
    return result


def _mark_divergences(rows, pivot_left, pivot_right):
    """Mark regular divergences between price and momentum pivots."""
    for row in rows:
        row.update(
            {
                "bullish_divergence": False,
                "bullish_divergence_from": None,
                "bearish_divergence": False,
                "bearish_divergence_from": None,
            }
        )

    previous_low = None
    previous_high = None
    for index in range(pivot_left, len(rows) - pivot_right):
        window_start = index - pivot_left
        window_end = index + pivot_right + 1
        window = rows[window_start:window_end]
        value = rows[index]["val"]
        if value is None or any(row["val"] is None for row in window):
            continue

        left_values = [row["val"] for row in rows[window_start:index]]
        right_values = [row["val"] for row in rows[index + 1 : window_end]]

        # On ties, the first point of the plateau is kept.
        is_pivot_low = value < min(left_values) and value <= min(right_values)
        is_pivot_high = value > max(left_values) and value >= max(right_values)

        if is_pivot_low:
            # Compare price and momentum on the same pivot candle.
            price_low = rows[index]["low"]
            if (
                previous_low is not None
                and price_low < previous_low[1]
                and value > previous_low[2]
            ):
                rows[index]["bullish_divergence"] = True
                rows[index]["bullish_divergence_from"] = previous_low[0]
            previous_low = (index, price_low, value)

        if is_pivot_high:
            price_high = rows[index]["high"]
            if (
                previous_high is not None
                and price_high > previous_high[1]
                and value < previous_high[2]
            ):
                rows[index]["bearish_divergence"] = True
                rows[index]["bearish_divergence_from"] = previous_high[0]
            previous_high = (index, price_high, value)


def calculate_indicators(
    candles,
    length=BB_LENGTH,
    mult=BB_MULTIPLIER,
    length_kc=KC_LENGTH,
    mult_kc=KC_MULTIPLIER,
    use_true_range=USE_TRUE_RANGE,
    pivot_left=DIVERGENCE_PIVOT_LEFT,
    pivot_right=DIVERGENCE_PIVOT_RIGHT,
):
    """Add BB/KC bands, momentum, and divergences to OHLC candles.

    ``mult`` controls the Bollinger deviation and ``mult_kc`` the Keltner
    channel width. Pivots are confirmed ``pivot_right`` candles later, and the
    divergence is marked on the pivot candle, comparing price and momentum
    on that same candle.
    """
    _validate_period(length, "length")
    _validate_period(length_kc, "length_kc")
    _validate_period(pivot_left, "pivot_left")
    _validate_period(pivot_right, "pivot_right")
    mult = _validate_multiplier(mult, "mult")
    mult_kc = _validate_multiplier(mult_kc, "mult_kc")
    if not isinstance(use_true_range, bool):
        raise ValueError("use_true_range must be a boolean")

    rows = []
    closes = []
    highs = []
    lows = []
    for index, candle in enumerate(candles):
        try:
            close = float(candle["close"])
            high = float(candle["high"])
            low = float(candle["low"])
        except (KeyError, TypeError, ValueError) as exc:
            raise ValueError(f"candle {index}: numeric high, low, and close are required") from exc
        if not all(math.isfinite(value) for value in (close, high, low)):
            raise ValueError(f"candle {index}: high, low, and close must be finite")
        closes.append(close)
        highs.append(high)
        lows.append(low)
        rows.append(dict(candle))

    # Bollinger Bands.
    basis = _sma(closes, length)
    deviation = _stdev(closes, length)
    dev = [value * mult if value is not None else None for value in deviation]
    upper_bb = [
        center + spread if center is not None else None
        for center, spread in zip(basis, dev)
    ]
    lower_bb = [
        center - spread if center is not None else None
        for center, spread in zip(basis, dev)
    ]

    # Keltner Channels.
    true_ranges = []
    for index, (high, low) in enumerate(zip(highs, lows)):
        if not use_true_range or index == 0:
            true_ranges.append(high - low)
        else:
            previous_close = closes[index - 1]
            true_ranges.append(
                max(
                    high - low,
                    abs(high - previous_close),
                    abs(low - previous_close),
                )
            )
    ranges = true_ranges if use_true_range else [
        high - low for high, low in zip(highs, lows)
    ]
    ma = _sma(closes, length_kc)
    rangema = _sma(ranges, length_kc)
    upper_kc = [
        center + average_range * mult_kc
        if center is not None and average_range is not None
        else None
        for center, average_range in zip(ma, rangema)
    ]
    lower_kc = [
        center - average_range * mult_kc
        if center is not None and average_range is not None
        else None
        for center, average_range in zip(ma, rangema)
    ]

    sqz_on = []
    sqz_off = []
    no_sqz = []
    for bb_lower, bb_upper, kc_lower, kc_upper in zip(
        lower_bb, upper_bb, lower_kc, upper_kc
    ):
        bands_ready = all(
            value is not None for value in (bb_lower, bb_upper, kc_lower, kc_upper)
        )
        on = (
            bb_lower > kc_lower and bb_upper < kc_upper
            if bands_ready
            else None
        )
        off = (
            bb_lower < kc_lower and bb_upper > kc_upper
            if bands_ready
            else None
        )
        sqz_on.append(on)
        sqz_off.append(off)
        no_sqz.append(not on and not off if bands_ready else None)

    # Momentum source in the original:
    # close - avg(avg(highest(high), lowest(low)), sma(close)).
    highest = _rolling_extreme(highs, length_kc, max)
    lowest = _rolling_extreme(lows, length_kc, min)
    momentum_source = []
    for close, high_value, low_value, average_close in zip(
        closes, highest, lowest, ma
    ):
        if high_value is None or low_value is None or average_close is None:
            momentum_source.append(None)
        else:
            midpoint = (high_value + low_value) / 2.0
            momentum_source.append(close - (midpoint + average_close) / 2.0)
    values = _linreg(momentum_source, length_kc)

    for index, row in enumerate(rows):
        value = values[index]
        previous_value = values[index - 1] if index > 0 else None
        previous_value = previous_value if previous_value is not None else 0.0
        if value is None:
            # Pine's nested ternaries treat an ``na`` condition as false, so
            # both comparisons fall through to the final color.
            bar_color = "maroon"
        elif value > 0:
            bar_color = "lime" if value > previous_value else "green"
        else:
            bar_color = "red" if value < previous_value else "maroon"

        # Pine's ternary also takes the false branch for an ``na`` condition.
        squeeze_color = (
            "blue"
            if no_sqz[index] is True
            else "black"
            if sqz_on[index] is True
            else "gray"
        )
        row.update(
            {
                "basis": basis[index],
                "dev": dev[index],
                "upper_bb": upper_bb[index],
                "lower_bb": lower_bb[index],
                "ma": ma[index],
                "range": ranges[index],
                "rangema": rangema[index],
                "upper_kc": upper_kc[index],
                "lower_kc": lower_kc[index],
                "sqz_on": sqz_on[index],
                "sqz_off": sqz_off[index],
                "no_sqz": no_sqz[index],
                "val": value,
                "bcolor": bar_color,
                "scolor": squeeze_color,
            }
        )
    _mark_divergences(rows, pivot_left, pivot_right)
    return rows


def calculate_squeeze(
    candles,
    length=BB_LENGTH,
    mult=BB_MULTIPLIER,
    length_kc=KC_LENGTH,
    mult_kc=KC_MULTIPLIER,
    use_true_range=USE_TRUE_RANGE,
    pivot_left=DIVERGENCE_PIVOT_LEFT,
    pivot_right=DIVERGENCE_PIVOT_RIGHT,
):
    """Explicit alternative name for :func:`calculate_indicators`."""
    return calculate_indicators(
        candles,
        length=length,
        mult=mult,
        length_kc=length_kc,
        mult_kc=mult_kc,
        use_true_range=use_true_range,
        pivot_left=pivot_left,
        pivot_right=pivot_right,
    )
