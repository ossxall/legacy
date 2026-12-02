#!/usr/bin/env python3
"""Dashboard 3D de precio relativo usando aggTrades de Binance USDⓈ-M.

Los aggTrades se descargan del endpoint de USDⓈ-M Futures y se guardan en la
SQLite compartida ticks_<SYMBOL>.db de ../. El precio y el volumen se agrupan
en velas UTC de 5 minutos para calcular los indicadores.
El panel OHLCV usa de fondo un heatmap con el puntaje barato menos el caro.

Ejes: X = z-score, Y = percentil móvil de 24 h, Z = RSI(14).
Color: número de condiciones de precio relativamente barato (0-5).
Tamaño: volumen relativo frente a las 20 velas anteriores.

La API de aggTrades permite recuperar aproximadamente las últimas 48 horas;
por eso el percentil y la referencia de soporte usan esa ventana disponible,
no un año de datos. Las métricas son heurísticas, no una recomendación.

Ejecutar: python bin/3d/cheap/cheap.py --symbol BTCUSDT
Abrir:    http://127.0.0.1:8052
Instalar: pip install requests numpy dash plotly
"""

import argparse
import math
import re
import sqlite3
import sys
import threading
import time
from datetime import datetime, timezone
from pathlib import Path

import numpy as np
import plotly.graph_objects as go
import requests
from dash import Dash, Input, Output, dcc, html
from plotly.subplots import make_subplots

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from collector_utils import (  # noqa: E402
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

WINDOW_PERCENTILE = 288  # 24 h de velas de 5 minutos
WINDOW_ZSCORE = 50
WINDOW_VOLUME = 20
RSI_PERIOD = 14
SUPPORT_EXCLUDE = 20  # no considerar las últimas 100 min al medir soporte

Z_THRESHOLD = -2.0
PERCENTILE_THRESHOLD = 15.0
RSI_THRESHOLD = 30.0
RELATIVE_VOLUME_THRESHOLD = 1.5
LOWER_WICK_THRESHOLD = 0.35
SELL_SHARE_THRESHOLD = 0.60
SIGNAL_SCORE_THRESHOLD = 3
CHEAP_ZONE_COLOR = "#26a69a"
EXPENSIVE_COLOR = "#ef5350"
LAST_COLOR = "#ff9f43"


def now_ms():
    return int(time.time() * 1000)


def load_bars(db_path, start_ms):
    """Agrega los ticks guardados a velas de 5m, incluyendo el lado agresor."""
    with sqlite3.connect(db_path, timeout=10) as db:
        db.execute("PRAGMA busy_timeout=10000")
        return _load_bars_from_connection(db, start_ms)


class TickCollector:
    """Descarga aggTrades, conserva el historial y publica velas recientes."""

    def __init__(self, symbol, db_path):
        self.symbol = symbol
        self.db_path = db_path
        self.db = None
        self.bars = {}
        self.lock = threading.Lock()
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
            db.execute("BEGIN")
            latest = db.execute(
                "SELECT a, T FROM ticks ORDER BY a DESC LIMIT 1"
            ).fetchone()
            bars = _load_bars_from_connection(db, now_ms() - HISTORY_MS)
            db.commit()
        except Exception:
            try:
                db.rollback()
            finally:
                db.close()
            raise

        self.db = db
        with self.lock:
            self.bars = {bar["time"]: bar for bar in bars}
            self.next_id = latest[0] + 1 if latest else None
            self.last_ts = latest[1] if latest else None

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
        # Avanzar el cursor solo después de persistir los datos.
        with self.db:
            self.db.executemany(
                "INSERT OR IGNORE INTO ticks VALUES (?, ?, ?, ?, ?)",
                [
                    (t["a"], t["T"], float(t["p"]), float(t["q"]), int(t["m"]))
                    for t in trades
                ],
            )
        with self.lock:
            for trade in trades:
                bucket = trade["T"] // BAR_MS * BAR_MS
                price, quantity = float(trade["p"]), float(trade["q"])
                bar = self.bars.setdefault(
                    bucket,
                    {
                        "time": bucket,
                        "open_id": None,
                        "close_id": None,
                        "open": None,
                        "close": None,
                        "high": float("-inf"),
                        "low": float("inf"),
                        "volume": 0.0,
                        "buy": 0.0,
                        "sell": 0.0,
                    },
                )
                bar["high"] = max(bar["high"], price)
                bar["low"] = min(bar["low"], price)
                bar["volume"] += quantity
                if trade["m"]:
                    bar["sell"] += quantity
                else:
                    bar["buy"] += quantity
                if bar["open_id"] is None or trade["a"] < bar["open_id"]:
                    bar["open_id"], bar["open"] = trade["a"], price
                if bar["close_id"] is None or trade["a"] > bar["close_id"]:
                    bar["close_id"], bar["close"] = trade["a"], price
            cutoff = (now_ms() - HISTORY_MS) // BAR_MS * BAR_MS
            for bucket in [key for key in self.bars if key < cutoff]:
                del self.bars[bucket]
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
                print("Error descargando aggTrades:", exc)
                time.sleep(10)

    def snapshot(self, start_ms):
        with self.lock:
            return [
                dict(bar)
                for bucket, bar in sorted(self.bars.items())
                if bucket >= start_ms
            ]

    def status(self):
        if self.error:
            return f"error: {self.error[:100]}"
        if self.loading or self.last_ts is None:
            return "cargando historial"
        if now_ms() - self.last_ts > STALE_MS:
            return "aggTrades atrasados"
        return "en vivo"


def _load_bars_from_connection(db, start_ms):
    """Agrega velas usando una conexión SQLite ya abierta."""
    bars = {}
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
    for bucket, price, volume, buy, sell, first_id, last_id in rows:
        bar = bars.setdefault(
            bucket,
            {
                "time": bucket,
                "open_id": None,
                "close_id": None,
                "open": None,
                "close": None,
                "high": float("-inf"),
                "low": float("inf"),
                "volume": 0.0,
                "buy": 0.0,
                "sell": 0.0,
            },
        )
        price = float(price)
        bar["high"] = max(bar["high"], price)
        bar["low"] = min(bar["low"], price)
        bar["volume"] += float(volume or 0)
        bar["buy"] += float(buy or 0)
        bar["sell"] += float(sell or 0)
        if bar["open_id"] is None or first_id < bar["open_id"]:
            bar["open_id"], bar["open"] = first_id, price
        if bar["close_id"] is None or last_id > bar["close_id"]:
            bar["close_id"], bar["close"] = last_id, price
    return [bars[key] for key in sorted(bars)]


def calculate_indicators(bars):
    """Calcula condiciones heurísticas de barato sobre las velas de aggTrades."""
    if not bars:
        return []

    close = np.asarray([bar["close"] for bar in bars], dtype=float)
    high = np.asarray([bar["high"] for bar in bars], dtype=float)
    low = np.asarray([bar["low"] for bar in bars], dtype=float)
    volume = np.asarray([bar["volume"] for bar in bars], dtype=float)
    buy = np.asarray([bar["buy"] for bar in bars], dtype=float)
    sell = np.asarray([bar["sell"] for bar in bars], dtype=float)
    count = len(bars)

    zscore = np.full(count, np.nan)
    percentile = np.full(count, np.nan)
    relative_volume = np.full(count, np.nan)
    rsi = np.full(count, np.nan)
    atr = np.full(count, np.nan)

    for index in range(count):
        start = index - WINDOW_ZSCORE + 1
        if start >= 0:
            window = close[start:index + 1]
            deviation = float(window.std())
            if deviation > 0:
                zscore[index] = (close[index] - float(window.mean())) / deviation

        start = index - WINDOW_PERCENTILE + 1
        if start >= 0:
            window = close[start:index + 1]
            percentile[index] = 100.0 * np.count_nonzero(window <= close[index]) / len(window)
        volume_start = index - WINDOW_VOLUME
        if volume_start >= 0:
            average_volume = float(volume[volume_start:index].mean())
            if average_volume > 0:
                relative_volume[index] = volume[index] / average_volume

    # RSI y ATR de Wilder, con inicialización a partir de las primeras 14 velas.
    if count > RSI_PERIOD:
        changes = np.diff(close)
        gains = np.maximum(changes, 0)
        losses = np.maximum(-changes, 0)
        avg_gain = float(gains[:RSI_PERIOD].mean())
        avg_loss = float(losses[:RSI_PERIOD].mean())
        rsi[RSI_PERIOD] = _rsi_value(avg_gain, avg_loss)
        for index in range(RSI_PERIOD + 1, count):
            avg_gain = ((RSI_PERIOD - 1) * avg_gain + gains[index - 1]) / RSI_PERIOD
            avg_loss = ((RSI_PERIOD - 1) * avg_loss + losses[index - 1]) / RSI_PERIOD
            rsi[index] = _rsi_value(avg_gain, avg_loss)

    previous_close = np.concatenate(([close[0]], close[:-1]))
    true_range = np.maximum.reduce(
        (high - low, np.abs(high - previous_close), np.abs(low - previous_close))
    )
    if count >= RSI_PERIOD:
        atr[RSI_PERIOD - 1] = float(true_range[:RSI_PERIOD].mean())
        for index in range(RSI_PERIOD, count):
            atr[index] = (
                (RSI_PERIOD - 1) * atr[index - 1] + true_range[index]
            ) / RSI_PERIOD

    result = []
    for index, bar in enumerate(bars):
        support_end = index - SUPPORT_EXCLUDE
        support_start = support_end - WINDOW_PERCENTILE
        if support_start < 0:
            continue
        if not all(
            math.isfinite(value)
            for value in (zscore[index], percentile[index], relative_volume[index],
                          rsi[index], atr[index])
        ):
            continue

        wick_range = max(high[index] - low[index], 1e-12)
        lower_wick = (min(bar["open"], bar["close"]) - low[index]) / wick_range
        upper_wick = (high[index] - max(bar["open"], bar["close"])) / wick_range
        total_aggression = buy[index] + sell[index]
        sell_share = sell[index] / total_aggression if total_aggression else 0.0
        buy_share = buy[index] / total_aggression if total_aggression else 0.0
        support = float(low[support_start:support_end].min())
        resistance = float(high[support_start:support_end].max())
        capitulation = (
            relative_volume[index] > RELATIVE_VOLUME_THRESHOLD
            and sell_share > SELL_SHARE_THRESHOLD
            and lower_wick > LOWER_WICK_THRESHOLD
        )
        buying_exhaustion = (
            relative_volume[index] > RELATIVE_VOLUME_THRESHOLD
            and buy_share > SELL_SHARE_THRESHOLD
            and upper_wick > LOWER_WICK_THRESHOLD
        )
        near_support = close[index] <= support + atr[index]
        near_resistance = close[index] >= resistance - atr[index]
        score = (
            int(percentile[index] < PERCENTILE_THRESHOLD)
            + int(zscore[index] < Z_THRESHOLD)
            + int(rsi[index] < RSI_THRESHOLD)
            + int(capitulation)
            + int(near_support)
        )
        expensive_score = (
            int(percentile[index] > 100 - PERCENTILE_THRESHOLD)
            + int(zscore[index] > -Z_THRESHOLD)
            + int(rsi[index] > 100 - RSI_THRESHOLD)
            + int(buying_exhaustion)
            + int(near_resistance)
        )
        point = dict(bar)
        point.update(
            zscore=float(zscore[index]),
            percentile=float(percentile[index]),
            rsi=float(rsi[index]),
            relative_volume=float(relative_volume[index]),
            sell_share=float(sell_share),
            buy_share=float(buy_share),
            capitulation=bool(capitulation),
            buying_exhaustion=bool(buying_exhaustion),
            near_support=bool(near_support),
            near_resistance=bool(near_resistance),
            score=score,
            expensive_score=expensive_score,
        )
        result.append(point)
    return result


def _rsi_value(avg_gain, avg_loss):
    if avg_loss == 0:
        return 50.0 if avg_gain == 0 else 100.0
    return 100.0 - 100.0 / (1.0 + avg_gain / avg_loss)


def _cheap_zone():
    """Caja translúcida que marca los tres umbrales visuales principales."""
    vertices = [
        (-4, 0, 0), (Z_THRESHOLD, 0, 0),
        (Z_THRESHOLD, PERCENTILE_THRESHOLD, 0), (-4, PERCENTILE_THRESHOLD, 0),
        (-4, 0, RSI_THRESHOLD), (Z_THRESHOLD, 0, RSI_THRESHOLD),
        (Z_THRESHOLD, PERCENTILE_THRESHOLD, RSI_THRESHOLD),
        (-4, PERCENTILE_THRESHOLD, RSI_THRESHOLD),
    ]
    faces = (
        (0, 1, 2), (0, 2, 3), (4, 5, 6), (4, 6, 7),
        (0, 1, 5), (0, 5, 4), (3, 2, 6), (3, 6, 7),
        (1, 2, 6), (1, 6, 5), (0, 3, 7), (0, 7, 4),
    )
    return go.Mesh3d(
        x=[vertex[0] for vertex in vertices],
        y=[vertex[1] for vertex in vertices],
        z=[vertex[2] for vertex in vertices],
        i=[face[0] for face in faces],
        j=[face[1] for face in faces],
        k=[face[2] for face in faces],
        color="#9ca3af",
        opacity=0.08,
        name="Zona barata",
        hoverinfo="skip",
        showscale=False,
    )


def create_figure(bars, args, status):
    figure = go.Figure()
    figure.update_layout(
        template="plotly_dark",
        uirevision="cheap-aggtrades",
        height=850,
        margin=dict(l=0, r=0, t=75, b=20),
        legend=dict(x=0.01, y=0.98),
    )
    points = calculate_indicators(bars)
    if not points:
        minimum_bars = WINDOW_PERCENTILE + SUPPORT_EXCLUDE + 1
        warmup = (
            f" · calentamiento {len(bars)}/{minimum_bars} velas de 5m "
            "(≈25 h 45 min)"
            if len(bars) < minimum_bars
            else " · indicadores aún no disponibles"
        )
        figure.update_layout(
            title=(
                f"{args.symbol} · precio barato 3D · aggTrades USDⓈ-M · "
                f"{status}{warmup}"
            ),
            scene=dict(
                xaxis_title="Z-score frente a SMA (más bajo = más barato)",
                yaxis_title="Percentil móvil de 24 h",
                zaxis_title="RSI(14)",
            ),
        )
        return figure

    figure.add_trace(_cheap_zone())
    x = [max(-4.0, min(4.0, point["zscore"])) for point in points]
    y = [point["percentile"] for point in points]
    z = [point["rsi"] for point in points]
    sizes = [max(5, min(24, 5 + point["relative_volume"] * 3)) for point in points]
    labels = [
        datetime.fromtimestamp(point["time"] / 1000, timezone.utc).strftime(
            "%Y-%m-%d %H:%M"
        )
        for point in points
    ]
    customdata = [
        [
            label, point["close"], point["volume"], point["relative_volume"],
            point["buy"] - point["sell"], point["score"], point["sell_share"],
        ]
        for label, point in zip(labels, points)
    ]
    scatter = go.Scatter3d(
        x=x,
        y=y,
        z=z,
        mode="markers",
        name="Velas 5m",
        customdata=customdata,
        marker=dict(
            size=sizes,
            color=[point["score"] for point in points],
            colorscale=[
                [0.0, "#cbd5e1"], [0.2, "#7dd3fc"], [0.4, "#38bdf8"],
                [0.6, "#2dd4bf"], [0.8, "#fbbf24"], [1.0, "#f97316"],
            ],
            cmin=0,
            cmax=5,
            opacity=0.78,
            colorbar=dict(
                title="Condiciones<br>baratas",
                tickmode="array",
                tickvals=[0, 1, 2, 3, 4, 5],
            ),
            line=dict(width=0),
        ),
        hovertemplate=(
            "%{customdata[0]} UTC<br>Cierre %{customdata[1]:,.2f} USDT"
            "<br>Z-score %{x:.2f}<br>Percentil 24h %{y:.1f}"
            "<br>RSI(14) %{z:.1f}<br>Volumen %{customdata[2]:,.3f} BTC"
            "<br>Vol. relativo %{customdata[3]:.2f}"
            "<br>Delta agresor %{customdata[4]:+.3f} BTC"
            "<br>Ventas agresivas %{customdata[6]:.0%}"
            "<br>Puntaje %{customdata[5]}/5<extra></extra>"
        ),
    )
    figure.add_trace(scatter)

    strong = [
        index for index, point in enumerate(points)
        if point["score"] >= SIGNAL_SCORE_THRESHOLD
    ]
    if strong:
        figure.add_trace(
            go.Scatter3d(
                x=[x[index] for index in strong],
                y=[y[index] for index in strong],
                z=[z[index] for index in strong],
                mode="markers",
                name=f"Puntaje ≥ {SIGNAL_SCORE_THRESHOLD} ({len(strong)})",
                marker=dict(
                    size=[sizes[index] + 5 for index in strong],
                    symbol="circle-open",
                    color="#f8fafc",
                    line=dict(color="#f8fafc", width=1.5),
                ),
                hoverinfo="skip",
            )
        )

    latest = points[-1]
    figure.add_trace(
        go.Scatter3d(
            x=[x[-1]],
            y=[y[-1]],
            z=[z[-1]],
            mode="markers",
            name=f"Última vela · {latest['score']}/5",
            marker=dict(
                size=13,
                symbol="diamond",
                color=LAST_COLOR,
                line=dict(color="white", width=1.5),
            ),
            customdata=[customdata[-1]],
            hovertemplate=(
                "Última vela %{customdata[0]} UTC<br>"
                "Cierre %{customdata[1]:,.2f} USDT"
                "<br>Z-score %{x:.2f}<br>Percentil %{y:.1f}"
                "<br>RSI %{z:.1f}<br>Puntaje %{customdata[5]}/5<extra></extra>"
            ),
        )
    )

    figure.update_layout(
        title=(
            f"{args.symbol} · precio relativamente barato · "
            f"aggTrades USDⓈ-M · velas 5m · {status}"
            f"<br><sup>Cierre {latest['close']:,.2f} USDT · "
            f"puntaje {latest['score']}/5 · percentil y soporte sobre 24 h</sup>"
        ),
        scene=dict(
            xaxis_title="Z-score frente a SMA(50) · ← más barato",
            yaxis_title="Percentil móvil de 24 h · ← más barato",
            zaxis_title="RSI(14) · ↓ más sobrevendido",
            xaxis=dict(range=[-4, 4]),
            yaxis=dict(range=[0, 100]),
            zaxis=dict(range=[0, 100]),
            aspectratio=dict(x=1.0, y=1.25, z=0.9),
            camera=dict(eye=dict(x=1.7, y=-1.5, z=0.9)),
        ),
    )
    return figure


def create_ohlcv_figure(bars, args, status):
    """Renderiza OHLCV de 5m con heatmap de las señales del gráfico 3D."""
    figure = make_subplots(
        rows=2,
        cols=1,
        shared_xaxes=True,
        vertical_spacing=0.035,
        row_heights=[0.72, 0.28],
        subplot_titles=("OHLC · 5 minutos", "Volumen (BTC)"),
    )
    figure.update_layout(
        template="plotly_dark",
        uirevision="cheap-ohlcv",
        height=680,
        margin=dict(l=65, r=25, t=80, b=35),
        hovermode="x unified",
        legend=dict(orientation="h", x=0.01, y=1.08),
        title=(
            f"{args.symbol} · OHLCV 5m · fondo 3D: cara ← → barata · {status}"
        ),
    )
    figure.update_yaxes(title_text="Precio (USDT)", row=1, col=1)
    figure.update_yaxes(title_text="Volumen (BTC)", rangemode="tozero", row=2, col=1)
    figure.update_xaxes(title_text="Hora (UTC)", row=2, col=1)
    if not bars:
        return figure

    times = [
        datetime.fromtimestamp(bar["time"] / 1000, timezone.utc)
        for bar in bars
    ]
    points = calculate_indicators(bars)
    points_by_time = {point["time"]: point for point in points}
    signed_scores = [
        (
            points_by_time[bar["time"]]["score"]
            - points_by_time[bar["time"]]["expensive_score"]
            if bar["time"] in points_by_time
            else None
        )
        for bar in bars
    ]
    price_low = min(bar["low"] for bar in bars)
    price_high = max(bar["high"] for bar in bars)
    if price_high <= price_low:
        padding = max(abs(price_high) * 1e-5, 1e-6)
    else:
        padding = (price_high - price_low) * 0.02
    price_range = [price_low - padding, price_high + padding]
    price_levels = np.linspace(price_range[0], price_range[1], 40)
    heatmap_values = [signed_scores for _ in price_levels]
    figure.add_trace(
        go.Heatmap(
            x=times,
            y=price_levels,
            z=heatmap_values,
            zmin=-5,
            zmax=5,
            colorscale=[
                [0.0, "rgba(239,83,80,0.82)"],
                [0.25, "rgba(127,50,59,0.58)"],
                [0.5, "rgba(17,24,39,0.0)"],
                [0.75, "rgba(30,112,101,0.58)"],
                [1.0, "rgba(38,166,154,0.82)"],
            ],
            opacity=0.62,
            showscale=True,
            colorbar=dict(
                title="Señal 3D",
                tickmode="array",
                tickvals=[-5, 0, 5],
                ticktext=["Cara", "Neutral", "Barata"],
            ),
            hoverinfo="skip",
            name="Heatmap de señales 3D",
            xgap=0,
            ygap=0,
            zsmooth=False,
        ),
        row=1,
        col=1,
    )
    figure.update_yaxes(range=price_range, row=1, col=1)

    up = [bar["close"] >= bar["open"] for bar in bars]
    volume_colors = [
        CHEAP_ZONE_COLOR if rising else EXPENSIVE_COLOR for rising in up
    ]
    figure.add_trace(
        go.Candlestick(
            x=times,
            open=[bar["open"] for bar in bars],
            high=[bar["high"] for bar in bars],
            low=[bar["low"] for bar in bars],
            close=[bar["close"] for bar in bars],
            name="BTCUSDT",
            increasing=dict(line=dict(color=CHEAP_ZONE_COLOR), fillcolor=CHEAP_ZONE_COLOR),
            decreasing=dict(line=dict(color=EXPENSIVE_COLOR), fillcolor=EXPENSIVE_COLOR),
            showlegend=False,
        ),
        row=1,
        col=1,
    )
    figure.add_trace(
        go.Bar(
            x=times,
            y=[bar["volume"] for bar in bars],
            name="Volumen",
            marker_color=volume_colors,
            hovertemplate=(
                "%{x|%Y-%m-%d %H:%M} UTC"
                "<br>Volumen %{y:.3f} BTC<extra></extra>"
            ),
        ),
        row=2,
        col=1,
    )
    figure.update_xaxes(rangeslider_visible=False, row=1, col=1)
    return figure


def main():
    parser = argparse.ArgumentParser(
        description="Dashboard 3D de precio barato con aggTrades USDⓈ-M"
    )
    parser.add_argument("--symbol", default="BTCUSDT", help="símbolo del contrato USDⓈ-M")
    parser.add_argument("--port", type=int, default=8052)
    parser.add_argument("--refresh", type=int, default=15, help="refresco en segundos")
    parser.add_argument(
        "--db",
        help="SQLite compartida (por defecto ../ticks_<SYMBOL>.db)",
    )
    args = parser.parse_args()
    if not 1 <= args.refresh <= 3600:
        parser.error("--refresh debe estar entre 1 y 3600 segundos")
    if not 1 <= args.port <= 65535:
        parser.error("--port debe estar entre 1 y 65535")
    args.symbol = args.symbol.upper()
    if not re.fullmatch(r"[A-Z0-9]{1,30}", args.symbol):
        parser.error("--symbol solo puede contener letras ASCII y números")

    db_path = args.db or Path(__file__).resolve().parents[1] / f"ticks_{args.symbol}.db"
    collector = TickCollector(args.symbol, db_path)
    threading.Thread(target=collector.run, daemon=True).start()

    app = Dash(__name__)
    app.title = f"{args.symbol} · Precio barato 3D"
    app.layout = html.Div(
        [
            dcc.Graph(
                id="cheap-chart",
                config={"displaylogo": False, "responsive": True},
            ),
            dcc.Graph(
                id="cheap-ohlcv",
                config={"displaylogo": False, "responsive": True},
            ),
            html.Div(
                "Heurística retrospectiva basada en operaciones ejecutadas; "
                "no representa profundidad del libro ni predice el precio.",
                style={"color": "#9ca3af", "padding": "0 1rem 1rem"},
            ),
            dcc.Interval(id="clock", interval=args.refresh * 1000),
        ],
        style={"backgroundColor": "#111", "minHeight": "100vh"},
    )

    @app.callback(
        Output("cheap-chart", "figure"),
        Output("cheap-ohlcv", "figure"),
        Input("clock", "n_intervals"),
    )
    def update(_):
        end_ms = now_ms()
        bars = collector.snapshot(end_ms - HISTORY_MS)
        status = collector.status()
        if collector.loading and bars:
            status += f" · {len(bars)} velas recuperadas"
        return (
            create_figure(bars, args, status),
            create_ohlcv_figure(bars, args, status),
        )

    app.run(port=args.port, debug=False)


if __name__ == "__main__":
    main()
