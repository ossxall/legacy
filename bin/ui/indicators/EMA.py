"""Exponential moving average calculation using TA-Lib."""

import numpy as np
import talib


def calculate_ema(values, timeperiod=14):
    """Return the EMA and use ``None`` for values without a full period."""
    if isinstance(timeperiod, bool) or not isinstance(timeperiod, int):
        raise ValueError("timeperiod must be an integer")
    if timeperiod < 2:
        raise ValueError("timeperiod must be greater than or equal to 2")

    prices = np.asarray(list(values), dtype=np.float64)
    if prices.ndim != 1:
        raise ValueError("values must be a one-dimensional sequence")
    if not np.isfinite(prices).all():
        raise ValueError("values may only contain finite numbers")

    ema_values = talib.EMA(prices, timeperiod=timeperiod)
    return [None if np.isnan(value) else float(value) for value in ema_values]
