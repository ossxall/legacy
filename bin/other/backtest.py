#!/usr/bin/env python3
"""RSI backtest for Binance USDⓈ-M BTCUSDT perpetual futures."""

from __future__ import annotations

import argparse
from datetime import datetime, timezone
import math
from pathlib import Path
import re
import sqlite3
import sys
from typing import Any

import pandas as pd
import requests
import talib
import vectorbt as vbt

BINANCE_FUTURES_KLINES_URL = "https://fapi.binance.com/fapi/v1/klines"
MAX_KLINES_PER_REQUEST = 1500
TIMEFRAME = "1d"
RSI_PERIOD = 14
ENTRY_RSI_THRESHOLD = 20
STOP_LOSS = 0.03
TAKE_PROFIT_LEGS = ("TP1", "TP2", "TP3")
DEFAULT_CACHE_DB = Path(__file__).resolve().with_name("backtest_cache.db")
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
        return pd.DataFrame(
            columns=("open", "high", "low", "close", "volume"),
            index=pd.DatetimeIndex([], name="open_time", tz="UTC"),
        )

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


def interval_milliseconds(interval: str) -> int:
    """Return a fixed Binance interval in milliseconds for cache gap detection."""
    match = re.fullmatch(r"(\d+)([mhdw])", interval)
    if match is None:
        raise ValueError(f"No se puede calcular la duración de {interval}")
    amount = int(match.group(1))
    unit_ms = {"m": 60_000, "h": 3_600_000, "d": 86_400_000, "w": 604_800_000}
    return amount * unit_ms[match.group(2)]


def load_cached_klines(
    symbol: str,
    interval: str,
    start: datetime,
    end: datetime,
    database: Path,
) -> pd.DataFrame:
    """Load candles from SQLite and download only missing time ranges."""
    if start >= end:
        raise ValueError("--start debe ser anterior a --end")

    start_ms = int(start.timestamp() * 1000)
    end_ms = int(end.timestamp() * 1000)
    step_ms = interval_milliseconds(interval)
    first_open_ms = ((start_ms + step_ms - 1) // step_ms) * step_ms

    database.parent.mkdir(parents=True, exist_ok=True)
    with sqlite3.connect(database) as connection:
        connection.execute(
            """
            CREATE TABLE IF NOT EXISTS klines (
                symbol TEXT NOT NULL,
                interval TEXT NOT NULL,
                open_time_ms INTEGER NOT NULL,
                open REAL NOT NULL,
                high REAL NOT NULL,
                low REAL NOT NULL,
                close REAL NOT NULL,
                volume REAL NOT NULL,
                PRIMARY KEY (symbol, interval, open_time_ms)
            )
            """
        )
        cached_times = [
            row[0]
            for row in connection.execute(
                """
                SELECT open_time_ms FROM klines
                WHERE symbol = ? AND interval = ?
                  AND open_time_ms BETWEEN ? AND ?
                ORDER BY open_time_ms
                """,
                (symbol, interval, first_open_ms, end_ms),
            )
        ]

        # Fetch only gaps between cached candles, plus any uncached range at either end.
        missing_ranges: list[tuple[int, int]] = []
        next_open_ms = first_open_ms
        for cached_open_ms in cached_times:
            if cached_open_ms > next_open_ms:
                missing_ranges.append((next_open_ms, cached_open_ms - 1))
            next_open_ms = max(next_open_ms, cached_open_ms + step_ms)
        if next_open_ms <= end_ms:
            missing_ranges.append((next_open_ms, end_ms))

        for gap_start_ms, gap_end_ms in missing_ranges:
            gap = download_klines(
                symbol,
                interval,
                datetime.fromtimestamp(gap_start_ms / 1000, tz=timezone.utc),
                datetime.fromtimestamp(gap_end_ms / 1000, tz=timezone.utc),
            )
            if gap.empty:
                continue
            gap_rows = [
                (
                    symbol,
                    interval,
                    int(open_time.value // 1_000_000),
                    row.open,
                    row.high,
                    row.low,
                    row.close,
                    row.volume,
                )
                for open_time, row in gap.iterrows()
            ]
            connection.executemany(
                """
                INSERT OR REPLACE INTO klines
                    (symbol, interval, open_time_ms, open, high, low, close, volume)
                VALUES (?, ?, ?, ?, ?, ?, ?, ?)
                """,
                gap_rows,
            )
            connection.commit()

        rows = connection.execute(
            """
            SELECT open_time_ms, open, high, low, close, volume FROM klines
            WHERE symbol = ? AND interval = ?
              AND open_time_ms BETWEEN ? AND ?
            ORDER BY open_time_ms
            """,
            (symbol, interval, first_open_ms, end_ms),
        ).fetchall()

    if not rows:
        raise ValueError("Binance no devolvió velas cerradas para ese rango.")

    frame = pd.DataFrame(
        rows, columns=("open_time_ms", "open", "high", "low", "close", "volume")
    )
    frame["open_time"] = pd.to_datetime(frame["open_time_ms"], unit="ms", utc=True)
    return frame.drop(columns="open_time_ms").set_index("open_time")


def calculate_rsi(close: pd.Series, period: int = RSI_PERIOD) -> pd.Series:
    """Calculate RSI with TA-Lib."""
    if period < 1:
        raise ValueError("El período del RSI debe ser positivo")

    values = talib.RSI(close.to_numpy(dtype="float64"), timeperiod=period)
    return pd.Series(values, index=close.index, name="rsi")


def build_signals(
    candles: pd.DataFrame,
) -> tuple[pd.Series, pd.Series]:
    """Enter long on the candle after 4h RSI(14) reaches 10 or lower."""
    rsi = calculate_rsi(candles["close"], period=RSI_PERIOD)
    # A candle's RSI is only known at its close, so enter on the following candle.
    long_entries = rsi.le(ENTRY_RSI_THRESHOLD).shift(1, fill_value=False)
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
            "Backtest long RSI(14) 4h en BTCUSDT USDⓈ-M de Binance "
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
    parser.add_argument(
        "--cache-db",
        type=Path,
        default=DEFAULT_CACHE_DB,
        help=f"Base SQLite de velas (por defecto: {DEFAULT_CACHE_DB})",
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
    take_profits_pct = (args.tp1, args.tp2, args.tp3)
    if not all(math.isfinite(target) for target in take_profits_pct) or not (
        0 < args.tp1 < args.tp2 < args.tp3
    ):
        raise ValueError("--tp1, --tp2 y --tp3 deben ser positivos y crecientes")

    start = parse_utc(args.start)
    end = parse_utc(args.end) if args.end else datetime.now(timezone.utc)
    symbol = args.symbol.upper()

    print(
        f"Leyendo {symbol} {TIMEFRAME} desde SQLite y descargando velas faltantes "
        "de Binance..."
    )
    candles = load_cached_klines(
        symbol, TIMEFRAME, start, end, args.cache_db
    )
    rsi, long_entries = build_signals(candles)
    portfolio = create_portfolio(
        candles,
        long_entries,
        cash=args.cash,
        exposure=args.exposure,
        fee=args.fee,
        slippage=args.slippage,
        frequency=pandas_frequency(TIMEFRAME),
        take_profits=tuple(target / 100 for target in take_profits_pct),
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
        f"Entrada: RSI({RSI_PERIOD}) {TIMEFRAME} <= {ENTRY_RSI_THRESHOLD}; "
        f"stop-loss: -{STOP_LOSS:.0%}; "
        f"TP1/TP2/TP3: {args.tp1:g}%/{args.tp2:g}%/{args.tp3:g}% "
        f"(1/3 de la posición cada uno); exposición total: {args.exposure:.0%}"
    )
    print(f"Resultados CSV: {args.output}")
    print(f"Cache SQLite: {args.cache_db}")
    print("\nEstadísticas vectorbt:")
    print(portfolio.stats(group_by=True).to_string())
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except (requests.RequestException, sqlite3.Error, ValueError, RuntimeError) as error:
        print(f"Error: {error}", file=sys.stderr)
        raise SystemExit(1) from error
