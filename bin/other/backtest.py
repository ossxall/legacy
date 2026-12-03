#!/usr/bin/env python3
"""RSI backtest for Binance USDⓈ-M BTCUSDT perpetual futures."""

from __future__ import annotations

import argparse
from datetime import datetime, timezone
from pathlib import Path
import re
import sys
from typing import Any

import pandas as pd
import requests
import vectorbt as vbt

BINANCE_FUTURES_KLINES_URL = "https://fapi.binance.com/fapi/v1/klines"
MAX_KLINES_PER_REQUEST = 1500
TIMEFRAME = "4h"
RSI_PERIOD = 10
ENTRY_RSI_THRESHOLD = 33
STOP_LOSS = 0.01
TAKE_PROFIT_LEGS = ("TP1", "TP2", "TP3")
SUPPORTED_INTERVALS = {
    "1m",
    "3m",
    "5m",
    "15m",
    "30m",
    "1h",
    "2h",
    "4h",
    "6h",
    "8h",
    "12h",
    "1d",
    "3d",
    "1w",
    "1M",
}


def parse_utc(value: str) -> datetime:
    """Parse an ISO-8601 datetime; naive values are interpreted as UTC."""
    parsed = datetime.fromisoformat(value.replace("Z", "+00:00"))
    if parsed.tzinfo is None:
        parsed = parsed.replace(tzinfo=timezone.utc)
    return parsed.astimezone(timezone.utc)


def pandas_frequency(interval: str) -> str:
    """Translate a Binance interval to a pandas/vectorbt frequency string."""
    if interval == "1M":
        return "MS"
    amount = interval[:-1]
    unit = {
        "m": "min",
        "h": "h",
        "d": "D",
        "w": "W",
    }[interval[-1]]
    return f"{amount}{unit}"


def download_klines(
    symbol: str,
    interval: str,
    start: datetime,
    end: datetime,
) -> pd.DataFrame:
    """Download closed USDⓈ-M candles using Binance's public REST endpoint."""
    if interval not in SUPPORTED_INTERVALS:
        raise ValueError(f"Intervalo no soportado: {interval}")
    if not re.fullmatch(r"[A-Z0-9]{2,30}", symbol):
        raise ValueError(f"Símbolo no válido: {symbol}")
    if start >= end:
        raise ValueError("--start debe ser anterior a --end")

    start_ms = int(start.timestamp() * 1000)
    end_ms = int(end.timestamp() * 1000)
    now_ms = int(datetime.now(timezone.utc).timestamp() * 1000)
    rows: list[list[Any]] = []
    next_start_ms = start_ms

    with requests.Session() as session:
        while next_start_ms <= end_ms:
            response = session.get(
                BINANCE_FUTURES_KLINES_URL,
                params={
                    "symbol": symbol,
                    "interval": interval,
                    "startTime": next_start_ms,
                    "endTime": end_ms,
                    "limit": MAX_KLINES_PER_REQUEST,
                },
                timeout=(5, 30),
            )
            response.raise_for_status()
            page = response.json()
            if not isinstance(page, list):
                raise RuntimeError(f"Respuesta inesperada de Binance: {page}")
            if not page:
                break

            for candle in page:
                open_ms = int(candle[0])
                close_ms = int(candle[6])
                # Ignore any candle that is still forming or outside the range.
                if start_ms <= open_ms <= end_ms and close_ms < now_ms:
                    rows.append(candle)

            last_open_ms = int(page[-1][0])
            if last_open_ms < next_start_ms:
                break
            next_start_ms = last_open_ms + 1
            if len(page) < MAX_KLINES_PER_REQUEST:
                break

    if not rows:
        raise ValueError("Binance no devolvió velas cerradas para ese rango.")

    frame = pd.DataFrame(
        {
            "open_time": [int(row[0]) for row in rows],
            "open": [float(row[1]) for row in rows],
            "high": [float(row[2]) for row in rows],
            "low": [float(row[3]) for row in rows],
            "close": [float(row[4]) for row in rows],
            "volume": [float(row[5]) for row in rows],
        }
    )
    frame["open_time"] = pd.to_datetime(frame["open_time"], unit="ms", utc=True)
    return (
        frame.drop_duplicates("open_time")
        .set_index("open_time")
        .sort_index()
    )


def calculate_rsi(close: pd.Series, period: int = 14) -> pd.Series:
    """Calculate Wilder-style RSI."""
    if period < 1:
        raise ValueError("El período del RSI debe ser positivo")

    changes = close.diff()
    average_gain = changes.clip(lower=0).ewm(
        alpha=1 / period, min_periods=period, adjust=False
    ).mean()
    average_loss = -changes.clip(upper=0).ewm(
        alpha=1 / period, min_periods=period, adjust=False
    ).mean()
    relative_strength = average_gain / average_loss
    rsi = 100 - 100 / (1 + relative_strength)
    return rsi.where(average_loss.ne(0), 100.0)


def build_signals(
    candles: pd.DataFrame,
) -> tuple[pd.Series, pd.Series]:
    """Build long entries from a confirmed 4h RSI(10) oversold signal."""
    rsi = calculate_rsi(candles["close"], period=RSI_PERIOD)
    # A candle's RSI is only known at its close, so enter on the following candle.
    long_entries = rsi.lt(ENTRY_RSI_THRESHOLD).shift(1, fill_value=False)
    return rsi, long_entries


def create_portfolio(
    candles: pd.DataFrame,
    signals: pd.Series,
    *,
    cash: float,
    exposure: float,
    fee: float,
    slippage: float,
    frequency: str,
    take_profits: tuple[float, float, float],
) -> vbt.Portfolio:
    """Backtest three equal position portions, each with its own TP and shared SL."""
    close = pd.concat(
        [candles["close"].rename(leg) for leg in TAKE_PROFIT_LEGS], axis=1
    )
    open_ = pd.concat(
        [candles["open"].rename(leg) for leg in TAKE_PROFIT_LEGS], axis=1
    )
    high = pd.concat(
        [candles["high"].rename(leg) for leg in TAKE_PROFIT_LEGS], axis=1
    )
    low = pd.concat(
        [candles["low"].rename(leg) for leg in TAKE_PROFIT_LEGS], axis=1
    )
    entries = pd.concat(
        [signals.rename(leg) for leg in TAKE_PROFIT_LEGS], axis=1
    )
    return vbt.Portfolio.from_signals(
        close,
        entries=entries,
        open=open_,
        high=high,
        low=low,
        size=exposure,
        size_type="percent",
        direction="longonly",
        sl_stop=STOP_LOSS,
        tp_stop=take_profits,
        fees=fee,
        slippage=slippage,
        # Each TP leg manages one third of the total starting capital.
        init_cash=cash / len(TAKE_PROFIT_LEGS),
        freq=frequency,
    )


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description=(
            "Backtest long RSI(10) 4h en BTCUSDT USDⓈ-M de Binance "
            "con vectorbt."
        )
    )
    parser.add_argument("--symbol", default="BTCUSDT", help="Símbolo USDⓈ-M")
    parser.add_argument(
        "--start",
        default="2024-01-01",
        help="Inicio UTC ISO-8601 (por defecto: 2024-01-01)",
    )
    parser.add_argument(
        "--end",
        help="Fin UTC ISO-8601; por defecto, ahora",
    )
    parser.add_argument(
        "--cash", type=float, default=10_000.0, help="Capital inicial en USDT"
    )
    parser.add_argument(
        "--exposure",
        type=float,
        default=0.95,
        help=(
            "Porcentaje del capital disponible por entrada, entre 0 y 1 "
            "(por defecto: 0.95)"
        ),
    )
    parser.add_argument(
        "--fee",
        type=float,
        default=0.0005,
        help="Comisión por orden como fracción (por defecto: 0.0005 = 5 bps)",
    )
    parser.add_argument(
        "--slippage",
        type=float,
        default=0.0002,
        help="Deslizamiento por orden como fracción (por defecto: 2 bps)",
    )
    parser.add_argument(
        "--tp1",
        type=float,
        default=1.0,
        help="Take profit de TP1 en porcentaje (por defecto: 1)",
    )
    parser.add_argument(
        "--tp2",
        type=float,
        default=2.0,
        help="Take profit de TP2 en porcentaje (por defecto: 2)",
    )
    parser.add_argument(
        "--tp3",
        type=float,
        default=3.0,
        help="Take profit de TP3 en porcentaje (por defecto: 3)",
    )
    parser.add_argument(
        "--output",
        type=Path,
        default=Path("backtest_results.csv"),
        help="CSV de velas, señales y equity",
    )
    return parser


def main() -> int:
    args = build_parser().parse_args()
    if args.cash <= 0:
        raise ValueError("--cash debe ser positivo")
    if not 0 < args.exposure <= 1:
        raise ValueError("--exposure debe estar entre 0 y 1 (sin apalancamiento)")
    if args.fee < 0 or args.slippage < 0:
        raise ValueError("--fee y --slippage no pueden ser negativos")
    if not 0 < args.tp1 < args.tp2 < args.tp3:
        raise ValueError("--tp1, --tp2 y --tp3 deben ser positivos y crecientes")

    start = parse_utc(args.start)
    end = parse_utc(args.end) if args.end else datetime.now(timezone.utc)
    symbol = args.symbol.upper()

    print(f"Descargando {symbol} {TIMEFRAME} USDⓈ-M desde Binance...")
    candles = download_klines(symbol, TIMEFRAME, start, end)
    rsi, long_entries = build_signals(candles)
    portfolio = create_portfolio(
        candles,
        long_entries,
        cash=args.cash,
        exposure=args.exposure,
        fee=args.fee,
        slippage=args.slippage,
        frequency=pandas_frequency(TIMEFRAME),
        take_profits=(args.tp1 / 100, args.tp2 / 100, args.tp3 / 100),
    )

    result = candles.copy()
    result["rsi_4h"] = rsi
    result["long_entry"] = long_entries
    result["equity"] = portfolio.value(group_by=True)

    args.output.parent.mkdir(parents=True, exist_ok=True)
    result.to_csv(args.output, index_label="open_time")

    print(
        f"Velas {TIMEFRAME}: {len(candles):,} "
        f"({candles.index[0]} — {candles.index[-1]})"
    )
    print(
        f"Entrada: RSI({RSI_PERIOD}) {TIMEFRAME} < {ENTRY_RSI_THRESHOLD}; "
        f"stop-loss: -{STOP_LOSS:.0%}; "
        f"TP1/TP2/TP3: {args.tp1:g}%/{args.tp2:g}%/{args.tp3:g}% "
        "(1/3 de la posición cada uno); exposición total: {args.exposure:.0%}"
    )
    print(f"Resultados CSV: {args.output}")
    print("\nEstadísticas vectorbt:")
    print(portfolio.stats(group_by=True).to_string())
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except (requests.RequestException, ValueError, RuntimeError) as error:
        print(f"Error: {error}", file=sys.stderr)
        raise SystemExit(1) from error
