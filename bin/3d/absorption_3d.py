#!/usr/bin/env python3
"""Visualizador 3D de absorción estimada a partir de aggTrades de Binance.

Temporalidad fija: 5 minutos. X = nivel de precio, Y = vela UTC, Z = relieve
firmado de absorción. Rojo: compras agresivas absorbidas por oferta; verde:
ventas agresivas absorbidas por demanda.

Es una heurística basada en operaciones ejecutadas, no en el libro de órdenes:
los ticks por sí solos no permiten confirmar la liquidez pasiva que absorbió.
Comparte ticks_<SYMBOL>.db con volume_profile.py.

Instalar (si hace falta): pip install requests numpy dash plotly
Ejecutar: bin/3d/.venv/bin/python bin/3d/absorption_3d.py --symbol BTCUSDT
Abrir: http://127.0.0.1:8051
"""

import argparse
import heapq
import math
import re
import sqlite3
import threading
import time
from datetime import datetime, timezone
from pathlib import Path

import plotly.graph_objects as go
import requests
from dash import Dash, Input, Output, dcc, html

from collector_utils import (
    DB_PRUNE_ACTIVE_INTERVAL,
    DB_PRUNE_IDLE_INTERVAL,
    DB_RETENTION_MS,
    prune_old_ticks,
    wait_for_retry,
)

URL = "https://fapi.binance.com/fapi/v1/aggTrades"
BAR_MS = 5 * 60_000
HOUR_MS = 60 * 60_000
HISTORY_MS = 48 * HOUR_MS
MAX_RESUME_MS = 47 * HOUR_MS
STALE_MS = 5 * 60_000
REQUEST_PAUSE = 0.6
BUY_ABSORPTION = "#ef5350"
SELL_ABSORPTION = "#26a69a"
PRICE_COLOR = "#e0e0e0"


def now_ms():
    return int(time.time() * 1000)


class TickCollector:
    """Mantiene aggTrades recientes en la misma SQLite que volume_profile.py."""

    def __init__(self, symbol, db_path):
        self.symbol = symbol
        self.db_path = db_path
        self.db = None
        self.next_id = None
        self.last_ts = None
        self.loading = True
        self.error = None
        self.session = requests.Session()
        self.next_db_prune = 0.0

    def _get(self, **params):
        params.update(symbol=self.symbol, limit=1000)
        while True:
            response = self.session.get(URL, params=params, timeout=15)
            if response.status_code in (418, 429):
                wait_for_retry(response.headers.get("Retry-After"))
                continue
            if not response.ok:
                raise RuntimeError(f"HTTP {response.status_code}: {response.text[:200]}")
            time.sleep(REQUEST_PAUSE)
            return response.json()

    def _open_db(self):
        db = sqlite3.connect(self.db_path, timeout=30)
        try:
            db.execute("PRAGMA journal_mode=WAL")
            db.execute("PRAGMA busy_timeout=30000")
            db.execute(
                """CREATE TABLE IF NOT EXISTS ticks (
                    a INTEGER PRIMARY KEY,
                    T INTEGER NOT NULL,
                    p REAL NOT NULL,
                    q REAL NOT NULL,
                    m INTEGER NOT NULL
                )"""
            )
            db.execute("CREATE INDEX IF NOT EXISTS idx_ticks_T ON ticks (T)")
            latest = db.execute(
                "SELECT a, T FROM ticks ORDER BY a DESC LIMIT 1"
            ).fetchone()
        except Exception:
            try:
                db.close()
            except sqlite3.Error:
                pass
            raise
        self.db = db
        if latest:
            self.next_id, self.last_ts = latest[0] + 1, latest[1]

    def _close_db(self):
        db, self.db = self.db, None
        if db is not None:
            try:
                db.close()
            except sqlite3.Error:
                pass

    def _prune_db_if_due(self):
        now = time.monotonic()
        if now < self.next_db_prune:
            return
        deleted = prune_old_ticks(self.db, now_ms() - DB_RETENTION_MS)
        interval = DB_PRUNE_ACTIVE_INTERVAL if deleted else DB_PRUNE_IDLE_INTERVAL
        self.next_db_prune = time.monotonic() + interval

    def _add(self, trades):
        with self.db:
            self.db.executemany(
                "INSERT OR IGNORE INTO ticks VALUES (?, ?, ?, ?, ?)",
                [
                    (t["a"], t["T"], float(t["p"]), float(t["q"]), int(t["m"]))
                    for t in trades
                ],
            )
        self.next_id = trades[-1]["a"] + 1
        self.last_ts = trades[-1]["T"]

    def _find_start(self):
        cursor = now_ms() - HISTORY_MS
        while cursor < now_ms():
            trades = self._get(startTime=cursor, endTime=cursor + HOUR_MS - 1)
            if trades:
                self._add(trades)
                return
            cursor += HOUR_MS

    def run(self):
        while True:
            try:
                if self.db is None:
                    self._open_db()
                self._prune_db_if_due()
                if self.next_id is None or self.last_ts < now_ms() - MAX_RESUME_MS:
                    self.loading = True
                    self.next_id = None
                    self._find_start()
                    if self.next_id is None:
                        time.sleep(5)
                        continue
                trades = self._get(fromId=self.next_id)
                if trades:
                    self._add(trades)
                if len(trades) < 1000:
                    self.loading = False
                    time.sleep(2)
                self.error = None
            except sqlite3.Error as exc:
                self._close_db()
                self.error = str(exc)
                print("Error SQLite:", exc)
                time.sleep(10)
            except Exception as exc:
                self.error = str(exc)
                print("Error descargando ticks:", exc)
                time.sleep(10)

    def status(self):
        if self.error:
            return f"error: {self.error[:100]}"
        if self.loading or self.last_ts is None:
            return "cargando ticks"
        if now_ms() - self.last_ts > STALE_MS:
            return "ticks atrasados"
        return "en vivo"


def load_candles(db_path, start_ms):
    """Agrupa ticks en velas UTC de 5m y conserva el perfil agresor por precio."""
    candles = {}
    with sqlite3.connect(db_path, timeout=10) as db:
        db.execute("PRAGMA busy_timeout=10000")
        rows = db.execute(
            """
            SELECT (T / ?) * ? AS bucket, p, SUM(q),
                   SUM(CASE WHEN m = 0 THEN q ELSE 0 END),
                   SUM(CASE WHEN m = 1 THEN q ELSE 0 END),
                   MIN(a), MAX(a)
            FROM ticks
            WHERE T >= ?
            GROUP BY bucket, p
            ORDER BY bucket, MIN(a)
            """,
            (BAR_MS, BAR_MS, start_ms),
        )
        for bucket, price, volume, buy_volume, sell_volume, first_id, last_id in rows:
            bar = candles.setdefault(
                bucket,
                {
                    "time": bucket,
                    "open_id": None,
                    "close_id": None,
                    "open": None,
                    "close": None,
                    "high": float("-inf"),
                    "low": float("inf"),
                    "buy": 0.0,
                    "sell": 0.0,
                    "levels": [],
                },
            )
            price = float(price)
            bar["levels"].append(
                {
                    "price": price,
                    "buy": float(buy_volume or 0),
                    "sell": float(sell_volume or 0),
                    "volume": float(volume or 0),
                }
            )
            bar["high"] = max(bar["high"], price)
            bar["low"] = min(bar["low"], price)
            bar["buy"] += float(buy_volume or 0)
            bar["sell"] += float(sell_volume or 0)
            if bar["open_id"] is None or first_id < bar["open_id"]:
                bar["open_id"], bar["open"] = first_id, price
            if bar["close_id"] is None or last_id > bar["close_id"]:
                bar["close_id"], bar["close"] = last_id, price
    return [candles[key] for key in sorted(candles)]


def absorption_points(candles, price_step, min_strength=0.08, max_points=None):
    """Devuelve niveles con flujo agresor dominante y respuesta de precio débil."""
    if max_points is not None and max_points < 1:
        raise ValueError("max_points debe ser positivo")
    events = []
    top_events = []
    sequence = 0
    for bar in candles:
        buy, sell = bar["buy"], bar["sell"]
        total = buy + sell
        delta = buy - sell
        if total <= 0 or delta == 0:
            continue

        imbalance = abs(delta) / total
        body = bar["close"] - bar["open"]
        price_range = max(bar["high"] - bar["low"], price_step)
        progress = min(abs(body) / price_range, 1.0)
        direction_conflict = float(delta * body < 0)
        stall = 1.0 - progress
        strength = imbalance * max(direction_conflict, 0.35 * stall)
        if strength < min_strength:
            continue

        # Delta positivo: oferta absorbiendo compras cerca de los máximos.
        # Delta negativo: demanda absorbiendo ventas cerca de los mínimos.
        is_buy_absorption = delta > 0
        midpoint = (bar["high"] + bar["low"]) / 2
        by_level = {}
        for level in bar["levels"]:
            index = math.floor(level["price"] / price_step)
            cell = by_level.setdefault(index, [0.0, 0.0])
            cell[0] += level["buy"]
            cell[1] += level["sell"]

        for index, (level_buy, level_sell) in by_level.items():
            aggressive, passive = (
                (level_buy, level_sell)
                if is_buy_absorption
                else (level_sell, level_buy)
            )
            level_volume = aggressive + passive
            if level_volume <= 0 or aggressive <= passive:
                continue
            price = (index + 0.5) * price_step
            if is_buy_absorption and price < midpoint:
                continue
            if not is_buy_absorption and price > midpoint:
                continue
            local_imbalance = (aggressive - passive) / level_volume
            score = aggressive * local_imbalance * strength
            if score <= 0:
                continue
            event = {
                "time": bar["time"],
                "price": price,
                "score": score,
                "aggressive_volume": aggressive,
                "strength": strength,
                "kind": "buy" if is_buy_absorption else "sell",
                "delta": delta,
            }
            if max_points is None:
                events.append(event)
            else:
                item = (score, sequence, event)
                if len(top_events) < max_points:
                    heapq.heappush(top_events, item)
                elif item[:2] > top_events[0][:2]:
                    heapq.heapreplace(top_events, item)
                sequence += 1
    if max_points is not None:
        events = [item[2] for item in top_events]
    return events


def absorption_surface(candles, events, price_bins):
    """Interpola los eventos como un relieve firmado sobre tiempo y precio."""
    low = min(bar["low"] for bar in candles)
    high = max(bar["high"] for bar in candles)
    if high <= low:
        padding = max(abs(high) * 1e-8, 1e-8)
        low, high = low - padding, high + padding

    prices = [
        low + (high - low) * index / (price_bins - 1)
        for index in range(price_bins)
    ]
    surface = [[0.0] * price_bins for _ in candles]
    time_indices = {bar["time"]: index for index, bar in enumerate(candles)}

    # Suavizado gaussiano local para que los niveles se lean como crestas y valles,
    # sin ocultar la intensidad original del flujo que generó cada evento.
    for event in events:
        row = time_indices.get(event["time"])
        if row is None:
            continue
        column = round((event["price"] - low) / (high - low) * (price_bins - 1))
        sign = 1.0 if event["kind"] == "sell" else -1.0
        for row_offset in range(-1, 2):
            target_row = row + row_offset
            if not 0 <= target_row < len(candles):
                continue
            for column_offset in range(-3, 4):
                target_column = column + column_offset
                if not 0 <= target_column < price_bins:
                    continue
                distance = (row_offset / 0.8) ** 2 + (column_offset / 1.5) ** 2
                weight = math.exp(-0.5 * distance)
                surface[target_row][target_column] += sign * event["score"] * weight

    return prices, surface


def create_figure(candles, args, status):
    fig = go.Figure()
    fig.update_layout(
        template="plotly_dark",
        uirevision="absorption-5m",
        height=850,
        margin=dict(l=0, r=0, t=65, b=0),
        legend=dict(x=0.01, y=0.99),
    )
    if not candles:
        fig.update_layout(title=f"{args.symbol} · absorción 3D · 5m · {status}")
        fig.update_layout(
            scene=dict(
                xaxis_title="Precio",
                yaxis_title="Hora (UTC)",
                zaxis_title="Intensidad firmada de absorción",
            )
        )
        return fig

    low = min(bar["low"] for bar in candles)
    high = max(bar["high"] for bar in candles)
    auto_step = max((high - low) / args.price_bins, abs(high) * 1e-8, 1e-8)
    price_step = args.price_step or auto_step
    events = absorption_points(
        candles, price_step, args.min_strength, args.max_points
    )

    close_times = [
        datetime.fromtimestamp(bar["time"] / 1000, timezone.utc).strftime(
            "%Y-%m-%d %H:%M"
        )
        for bar in candles
    ]
    prices, relief = absorption_surface(candles, events, args.price_bins)
    max_relief = max(
        (abs(value) for row in relief for value in row),
        default=0.0,
    )
    color_limit = max(max_relief, 1e-9)
    contour_step = color_limit / 5
    fig.add_trace(
        go.Surface(
            x=prices,
            y=close_times,
            z=relief,
            name="Superficie de absorción",
            colorscale=[
                [0.0, BUY_ABSORPTION],
                [0.46, "#71343a"],
                [0.5, "#111820"],
                [0.54, "#245345"],
                [1.0, SELL_ABSORPTION],
            ],
            cmin=-color_limit,
            cmax=color_limit,
            showscale=True,
            colorbar=dict(
                title="Relieve<br>firmado",
                tickmode="array",
                tickvals=[-color_limit, 0, color_limit],
                ticktext=["Oferta", "Neutral", "Demanda"],
            ),
            contours=dict(
                z=dict(
                    show=True,
                    usecolormap=False,
                    color="#dcdcdc",
                    width=1,
                    project=dict(z=True),
                    start=-color_limit,
                    end=color_limit,
                    size=contour_step,
                )
            ),
            hovertemplate=(
                "Precio %{x:.8g}<br>Vela UTC %{y}"
                "<br>Relieve firmado %{z:.5g}<extra></extra>"
            ),
        )
    )
    fig.add_trace(
        go.Scatter3d(
            x=[bar["close"] for bar in candles],
            y=close_times,
            z=[0.0] * len(candles),
            mode="lines",
            name="Cierre 5m",
            line=dict(color=PRICE_COLOR, width=3),
            hovertemplate="Cierre %{x:.8g}<br>%{y} UTC<extra></extra>",
        )
    )
    fig.update_layout(
        title=(
            f"{args.symbol} · superficie topográfica de absorción · "
            f"velas de 5m · últimas {args.hours:g} h · {status} · "
            f"{len(events)} niveles"
            f"<br><sup>Paso de precio {price_step:.8g} · "
            "intensidad heurística, no profundidad del libro</sup>"
        ),
        scene=dict(
            xaxis_title="Precio",
            yaxis_title="Hora (UTC)",
            zaxis_title="Intensidad firmada de absorción",
            aspectratio=dict(x=1.0, y=1.6, z=0.9),
            camera=dict(eye=dict(x=1.8, y=-1.4, z=0.8)),
        ),
    )
    return fig


def main():
    parser = argparse.ArgumentParser(
        description="Absorción estimada 3D con ticks y temporalidad fija de 5m"
    )
    parser.add_argument("--symbol", default="BTCUSDT")
    parser.add_argument("--hours", type=float, default=24, help="historial visible")
    parser.add_argument(
        "--price-bins", type=int, default=80, help="franjas de precio automáticas"
    )
    parser.add_argument(
        "--price-step",
        type=float,
        default=0,
        help="paso de precio explícito; por defecto se calcula automáticamente",
    )
    parser.add_argument(
        "--min-strength",
        type=float,
        default=0.08,
        help="fuerza mínima de absorción, entre 0 y 1",
    )
    parser.add_argument("--max-points", type=int, default=12000)
    parser.add_argument("--refresh", type=int, default=15, help="refresco en segundos")
    parser.add_argument("--port", type=int, default=8051)
    parser.add_argument("--db", help="SQLite compartida (por defecto ticks_<SYMBOL>.db)")
    args = parser.parse_args()
    if not 0 < args.hours <= 48:
        parser.error("--hours debe estar entre 0 y 48")
    if args.price_bins < 2 or args.price_bins > 500:
        parser.error("--price-bins debe estar entre 2 y 500")
    if not math.isfinite(args.price_step) or args.price_step < 0:
        parser.error("--price-step debe ser un número finito no negativo")
    if not 0 <= args.min_strength <= 1 or args.max_points < 1:
        parser.error("--min-strength debe estar entre 0 y 1 y --max-points debe ser positivo")
    if args.max_points > 100_000:
        parser.error("--max-points no puede superar 100000")
    if not 1 <= args.refresh <= 3600:
        parser.error("--refresh debe estar entre 1 y 3600 segundos")
    if not 1 <= args.port <= 65535:
        parser.error("--port debe estar entre 1 y 65535")

    args.symbol = args.symbol.upper()
    if not re.fullmatch(r"[A-Z0-9]{1,30}", args.symbol):
        parser.error("--symbol solo puede contener letras ASCII y números")
    db_path = args.db or Path(__file__).resolve().parent / f"ticks_{args.symbol}.db"
    collector = TickCollector(args.symbol, db_path)
    threading.Thread(target=collector.run, daemon=True).start()

    app = Dash(__name__)
    app.layout = html.Div(
        [
            dcc.Graph(id="absorption"),
            dcc.Interval(id="clock", interval=args.refresh * 1000),
        ],
        style={"backgroundColor": "#111", "minHeight": "100vh"},
    )

    @app.callback(Output("absorption", "figure"), Input("clock", "n_intervals"))
    def update(_):
        try:
            candles = load_candles(db_path, now_ms() - args.hours * HOUR_MS)
            return create_figure(candles, args, collector.status())
        except sqlite3.Error as exc:
            return create_figure([], args, f"error SQLite: {str(exc)[:100]}")

    app.run(port=args.port, debug=False)


if __name__ == "__main__":
    main()
