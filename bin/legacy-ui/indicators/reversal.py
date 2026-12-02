
import math


# Valores por defecto del indicador.
ENVELOPE_LEN = 55
ENVELOPE_MULTIPLIER = 4.0
TRAP_WINDOW = 10
SIGNAL_GAP = 10
RSI_LEN = 20
STOP_ATR_LEN = 100
STOP_MULTIPLIER = 0.5
MAX_LOOKBACK = 5000
MAX_TRADES = 500


def _ema(values, length):
    """EMA con inicialización en el primer dato, como ta.ema."""
    result = [None] * len(values)
    alpha = 2.0 / (length + 1)
    previous = None
    for index, value in enumerate(values):
        previous = value if previous is None else alpha * value + (1 - alpha) * previous
        result[index] = previous
    return result


def _rma(values, length):
    """RMA de Wilder (SMA inicial y luego suavizado de Wilder)."""
    result = [None] * len(values)
    seed = []
    previous = None
    for index, value in enumerate(values):
        if value is None:
            continue
        if previous is None:
            seed.append(value)
            if len(seed) == length:
                previous = sum(seed) / length
                result[index] = previous
        else:
            previous = ((length - 1) * previous + value) / length
            result[index] = previous
    return result


def calculate_indicators(
    candles,
    envelope_len=ENVELOPE_LEN,
    multiplier=ENVELOPE_MULTIPLIER,
    rsi_len=RSI_LEN,
    stop_atr_len=STOP_ATR_LEN,
    stop_multiplier=STOP_MULTIPLIER,
):
    """Calcula bandas, ATR de stop, RSI y EMAs según las fórmulas."""
    closes = [candle["close"] for candle in candles]
    true_ranges = []
    gains = [None]
    losses = [None]

    for index, candle in enumerate(candles):
        if index == 0:
            true_range = candle["high"] - candle["low"]
        else:
            previous_close = closes[index - 1]
            true_range = max(
                candle["high"] - candle["low"],
                abs(candle["high"] - previous_close),
                abs(candle["low"] - previous_close),
            )
            change = closes[index] - previous_close
            gains.append(max(change, 0.0))
            losses.append(max(-change, 0.0))
        true_ranges.append(true_range)

    basis = _ema(closes, envelope_len)
    envelope_atr = _rma(true_ranges, envelope_len)
    stop_atr = _rma(true_ranges, stop_atr_len)
    average_gain = _rma(gains, rsi_len)
    average_loss = _rma(losses, rsi_len)
    ema55 = _ema(closes, 55)
    ema200 = _ema(closes, 200)

    result = []
    for index, candle in enumerate(candles):
        atr = envelope_atr[index]
        stop_atr_value = stop_atr[index]
        gain = average_gain[index]
        loss = average_loss[index]
        rsi = None
        if gain is not None and loss is not None:
            rsi = 100.0 if loss == 0 else 100.0 - 100.0 / (1.0 + gain / loss)

        row = dict(candle)
        row.update(
            {
                "basis": basis[index],
                "atr": atr,
                "vola": atr,
                "atr_stop": (
                    stop_atr_value * stop_multiplier
                    if stop_atr_value is not None
                    else None
                ),
                "upper_band": (
                    basis[index] + multiplier * atr
                    if atr is not None
                    else None
                ),
                "lower_band": (
                    basis[index] - multiplier * atr
                    if atr is not None
                    else None
                ),
                "rsi": rsi,
                "rsi_bucket": (
                    max(0, min(10, math.floor(rsi / 10.0 + 0.5)))
                    if rsi is not None
                    else None
                ),
                "ema55": ema55[index],
                "ema200": ema200[index],
            }
        )
        result.append(row)
    return result


def simulate_trades(rows, max_lookback=MAX_LOOKBACK, max_trades=MAX_TRADES):
    """Replica entradas, stops, objetivos y contadores de probabilidad."""
    bull_total = [0] * 11
    bull_wins = [0] * 11
    bear_total = [0] * 11
    bear_wins = [0] * 11
    trades = []
    active = {"bull": None, "bear": None}
    total_entries = 0
    last_signal_bar = -1000

    def open_trade(side, index, row, bucket, probability):
        nonlocal total_entries
        recent_rows = rows[max(0, index - 1) : index + 1]
        stop_distance = row["atr_stop"]
        stop = None
        if stop_distance is not None:
            if side == "bull":
                stop = min(item["low"] for item in recent_rows) - stop_distance
            else:
                stop = max(item["high"] for item in recent_rows) + stop_distance

        trade = {
            "trade_id": len(trades) + 1,
            "side": side,
            "entry_time": row.get("timestamp", ""),
            "entry_time_ms": row.get("timestamp_ms", ""),
            "entry_bar": index,
            "entry_price": row["close"],
            "target": row["basis"],
            "stop": stop,
            "rsi": row["rsi"],
            "rsi_bucket": bucket,
            "win_probability_pct": probability,
            "result": "open",
            "exit_time": "",
            "exit_time_ms": "",
            "exit_price": "",
            "exit_reason": "",
            "bars_held": "",
        }
        trades.append(trade)
        active[side] = trade
        total_entries += 1
        row[f"{side}_entry"] = 1
        row[f"{side}_trade_id"] = trade["trade_id"]

    for index, row in enumerate(rows):
        row.update(
            {
                "bull_entry": 0,
                "bear_entry": 0,
                "bull_trade_id": "",
                "bear_trade_id": "",
                "bull_active": 0,
                "bear_active": 0,
                "bull_exit": "",
                "bear_exit": "",
            }
        )
        if row["bull_trap"] or row["bear_trap"]:
            last_signal_bar = index

        #  calcula este permiso una vez al inicio de cada vela.
        allowed_by_limits = (
            len(rows) - 1 - index <= max_lookback and total_entries < max_trades
        )

        if row["bull_trap"] and active["bull"] is None and allowed_by_limits:
            bucket = row["rsi_bucket"]
            attempts = bull_total[bucket]
            probability = (
                math.floor(bull_wins[bucket] / attempts * 100.0 + 0.5)
                if attempts
                else ""
            )
            open_trade("bull", index, row, bucket, probability)

        # En, los cierres se habilitan cuando bar_index-last_signal_bar > 1.
        bull_trade = active["bull"]
        if bull_trade is not None and index - last_signal_bar > 1:
            if bull_trade["target"] is not None and row["high"] >= bull_trade["target"]:
                bull_trade.update(
                    result="win",
                    exit_time=row.get("timestamp", ""),
                    exit_time_ms=row.get("timestamp_ms", ""),
                    exit_price=bull_trade["target"],
                    exit_reason="target",
                    bars_held=index - bull_trade["entry_bar"],
                )
                bull_total[bull_trade["rsi_bucket"]] += 1
                bull_wins[bull_trade["rsi_bucket"]] += 1
                row["bull_exit"] = "win"
                active["bull"] = None
            elif bull_trade["stop"] is not None and row["low"] < bull_trade["stop"]:
                bull_trade.update(
                    result="loss",
                    exit_time=row.get("timestamp", ""),
                    exit_time_ms=row.get("timestamp_ms", ""),
                    exit_price=bull_trade["stop"],
                    exit_reason="stop",
                    bars_held=index - bull_trade["entry_bar"],
                )
                bull_total[bull_trade["rsi_bucket"]] += 1
                row["bull_exit"] = "loss"
                active["bull"] = None

        if row["bear_trap"] and active["bear"] is None and allowed_by_limits:
            bucket = row["rsi_bucket"]
            attempts = bear_total[bucket]
            probability = (
                math.floor(bear_wins[bucket] / attempts * 100.0 + 0.5)
                if attempts
                else ""
            )
            open_trade("bear", index, row, bucket, probability)

        bear_trade = active["bear"]
        if bear_trade is not None and index - last_signal_bar > 1:
            if bear_trade["target"] is not None and row["low"] <= bear_trade["target"]:
                bear_trade.update(
                    result="win",
                    exit_time=row.get("timestamp", ""),
                    exit_time_ms=row.get("timestamp_ms", ""),
                    exit_price=bear_trade["target"],
                    exit_reason="target",
                    bars_held=index - bear_trade["entry_bar"],
                )
                bear_total[bear_trade["rsi_bucket"]] += 1
                bear_wins[bear_trade["rsi_bucket"]] += 1
                row["bear_exit"] = "win"
                active["bear"] = None
            elif bear_trade["stop"] is not None and row["high"] > bear_trade["stop"]:
                bear_trade.update(
                    result="loss",
                    exit_time=row.get("timestamp", ""),
                    exit_time_ms=row.get("timestamp_ms", ""),
                    exit_price=bear_trade["stop"],
                    exit_reason="stop",
                    bars_held=index - bear_trade["entry_bar"],
                )
                bear_total[bear_trade["rsi_bucket"]] += 1
                row["bear_exit"] = "loss"
                active["bear"] = None

        row["bull_active"] = int(active["bull"] is not None)
        row["bear_active"] = int(active["bear"] is not None)

    return trades


def find_traps(rows, trap_window=TRAP_WINDOW, signal_gap=SIGNAL_GAP):
    """Replica trampas y cooldown; la ventana cuenta cierres consecutivos fuera."""
    above_count = 0
    below_count = 0
    last_signal_bar = -1000

    for index, row in enumerate(rows):
        upper = row["upper_band"]
        lower = row["lower_band"]
        raw_bear = False
        raw_bull = False

        if index > 0 and upper is not None and lower is not None:
            previous_close = rows[index - 1]["close"]
            if row["close"] < upper:
                if (
                    row["high"] > upper
                    and previous_close < upper
                    and above_count <= trap_window
                ):
                    raw_bear = True
                elif previous_close > upper and above_count <= trap_window:
                    raw_bear = True

            if row["close"] > lower:
                if (
                    row["low"] < lower
                    and previous_close > lower
                    and below_count <= trap_window
                ):
                    raw_bull = True
                elif previous_close < lower and below_count <= trap_window:
                    raw_bull = True

        # Los contadores se actualizan después de comprobar [1], .
        above_count = (
            above_count + 1 if upper is not None and row["close"] > upper else 0
        )
        below_count = (
            below_count + 1 if lower is not None and row["close"] < lower else 0
        )

        can_fire = index - last_signal_bar >= signal_gap
        bear_trap = raw_bear and can_fire
        bull_trap = raw_bull and can_fire
        if bull_trap or bear_trap:
            last_signal_bar = index

        row["raw_bear_trap"] = int(raw_bear)
        row["raw_bull_trap"] = int(raw_bull)
        row["bear_trap"] = int(bear_trap)
        row["bull_trap"] = int(bull_trap)
    return rows
