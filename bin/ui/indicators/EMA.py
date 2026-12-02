"""Cálculo de la media móvil exponencial mediante TA-Lib."""

import numpy as np
import talib


def calculate_ema(values, timeperiod=14):
    """Devuelve la EMA y usa ``None`` en los valores sin período suficiente."""
    if isinstance(timeperiod, bool) or not isinstance(timeperiod, int):
        raise ValueError("timeperiod debe ser un entero")
    if timeperiod < 2:
        raise ValueError("timeperiod debe ser mayor o igual a 2")

    prices = np.asarray(list(values), dtype=np.float64)
    if prices.ndim != 1:
        raise ValueError("values debe ser una secuencia unidimensional")
    if not np.isfinite(prices).all():
        raise ValueError("values solo puede contener números finitos")

    ema_values = talib.EMA(prices, timeperiod=timeperiod)
    return [None if np.isnan(value) else float(value) for value in ema_values]
