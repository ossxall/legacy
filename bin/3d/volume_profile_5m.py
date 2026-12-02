#!/usr/bin/env python3
"""Perfil de volumen 3D por velas de 5 minutos, a partir de aggTrades.

Comparte el recolector y ticks_<SYMBOL>.db con absorption_3d.py.
X = precio, Y = vela UTC de 5m, Z = volumen en el activo base.

Ejecutar: python volume_profile_5m.py --symbol BTCUSDT
Abrir:    http://127.0.0.1:8052
"""

import argparse
import re
import sqlite3
import threading
from datetime import datetime, timezone
from pathlib import Path

import numpy as np
import plotly.graph_objects as go
from dash import Dash, Input, Output, dcc, html
from plotly.subplots import make_subplots

from absorption_3d import BAR_MS, HOUR_MS, TickCollector, load_candles, now_ms


def value_area(profile, prices, fraction=0.70):
    """Calcula POC, VAH y VAL expandiendo desde el nivel de mayor volumen."""
    poc_index = int(np.argmax(profile))
    low_index = high_index = poc_index
    accumulated = profile[poc_index]
    target = profile.sum() * fraction
    while accumulated < target and (
        low_index > 0 or high_index < len(profile) - 1
    ):
        below = profile[low_index - 1] if low_index > 0 else -1
        above = profile[high_index + 1] if high_index < len(profile) - 1 else -1
        if above >= below:
            high_index += 1
            accumulated += above
        else:
            low_index -= 1
            accumulated += below
    return prices[poc_index], prices[high_index], prices[low_index]


def volume_surface(candles, start_ms, end_ms, price_bins):
    """Genera una matriz [velas de 5m x niveles de precio] de volumen."""
    if not candles:
        return None

    low = min(bar["low"] for bar in candles)
    high = max(bar["high"] for bar in candles)
    if high <= low:
        padding = max(abs(high) * 1e-8, 1e-8)
        low, high = low - padding, high + padding

    edges = np.linspace(low, high, price_bins + 1)
    prices = (edges[:-1] + edges[1:]) / 2
    first_bar = start_ms // BAR_MS * BAR_MS
    last_bar = end_ms // BAR_MS * BAR_MS
    times = list(range(first_bar, last_bar + BAR_MS, BAR_MS))
    candles_by_time = {bar["time"]: bar for bar in candles}
    surface = np.zeros((len(times), price_bins), dtype=float)

    for row, timestamp in enumerate(times):
        bar = candles_by_time.get(timestamp)
        if bar is None:
            continue
        level_prices = [level["price"] for level in bar["levels"]]
        level_volumes = [level["volume"] for level in bar["levels"]]
        surface[row], _ = np.histogram(
            level_prices, bins=edges, weights=level_volumes
        )

    return times, prices, surface


def time_labels(times):
    return [
        datetime.fromtimestamp(timestamp / 1000, timezone.utc).strftime(
            "%Y-%m-%d %H:%M"
        )
        for timestamp in times
    ]


def create_figure(candles, args, status, start_ms=None, end_ms=None):
    figure = go.Figure()
    figure.update_layout(
        template="plotly_dark",
        uirevision="volume-profile-5m",
        height=850,
        margin=dict(l=0, r=0, t=65, b=0),
        legend=dict(x=0.01, y=0.99),
    )
    if not candles:
        figure.update_layout(
            title=f"{args.symbol} · perfil de volumen 3D · 5m · {status}",
            scene=dict(
                xaxis_title="Precio",
                yaxis_title="Hora (UTC)",
                zaxis_title="Volumen",
            ),
        )
        return figure

    end_ms = now_ms() if end_ms is None else end_ms
    start_ms = (
        end_ms - args.hours * HOUR_MS if start_ms is None else start_ms
    )
    result = volume_surface(candles, start_ms, end_ms, args.price_bins)
    times, prices, surface = result
    labels = time_labels(times)
    profile = surface.sum(axis=0)
    poc, vah, val = value_area(profile, prices)

    figure.add_trace(
        go.Surface(
            x=prices,
            y=labels,
            z=surface,
            name="Perfil de volumen 5m",
            colorscale="Viridis",
            showscale=True,
            colorbar=dict(title="Volumen"),
            hovertemplate=(
                "Precio %{x:.8g}<br>Vela UTC %{y}"
                "<br>Volumen %{z:,.5g}<extra></extra>"
            ),
        )
    )

    for name, level, color in (
        ("POC", poc, "#ef5350"),
        ("VAH", vah, "#ffb74d"),
        ("VAL", val, "#ffb74d"),
    ):
        figure.add_trace(
            go.Scatter3d(
                x=[level, level],
                y=[labels[0], labels[-1]],
                z=[0, 0],
                mode="lines",
                name=f"{name} {level:.8g}",
                line=dict(color=color, width=7),
                hovertemplate=f"{name} {level:.8g}<extra></extra>",
            )
        )

    close_times = [bar["time"] for bar in candles]
    close_labels = time_labels(close_times)
    figure.add_trace(
        go.Scatter3d(
            x=[bar["close"] for bar in candles],
            y=close_labels,
            z=[0] * len(candles),
            mode="lines",
            name="Cierre 5m",
            line=dict(color="#e0e0e0", width=3),
            hovertemplate="Cierre %{x:.8g}<br>%{y} UTC<extra></extra>",
        )
    )

    figure.update_layout(
        title=(
            f"{args.symbol} · perfil de volumen por vela de 5m · "
            f"últimas {args.hours:g} h · {status} · "
            f"POC {poc:.8g} | VAH {vah:.8g} | VAL {val:.8g}"
        ),
        scene=dict(
            xaxis_title="Precio",
            yaxis_title="Hora (UTC)",
            zaxis_title="Volumen (activo base)",
            aspectratio=dict(x=1.0, y=1.6, z=0.9),
            camera=dict(eye=dict(x=1.8, y=-1.4, z=0.8)),
        ),
    )
    return figure


def create_panel(candles, symbol, status):
    """Panel temporal de cierres, VWAP acumulado y delta acumulado."""
    figure = make_subplots(
        rows=2,
        cols=1,
        shared_xaxes=True,
        vertical_spacing=0.12,
        row_heights=[0.65, 0.35],
        subplot_titles=("Precio de cierre y VWAP acumulado · 5m", "Delta acumulado"),
    )
    figure.update_layout(
        template="plotly_dark",
        uirevision="volume-profile-5m-panel",
        height=450,
        margin=dict(l=70, r=20, t=55, b=35),
        title=f"{symbol} · {status}",
        showlegend=True,
        legend=dict(orientation="h", x=0, y=1.12),
    )
    if not candles:
        return figure

    labels = time_labels([bar["time"] for bar in candles])
    closes = [bar["close"] for bar in candles]
    volumes = [sum(level["volume"] for level in bar["levels"]) for bar in candles]
    price_volumes = [
        sum(level["price"] * level["volume"] for level in bar["levels"])
        for bar in candles
    ]
    cumulative_volume = np.cumsum(volumes)
    cumulative_vwap = np.divide(
        np.cumsum(price_volumes),
        cumulative_volume,
        out=np.asarray(closes, dtype=float).copy(),
        where=cumulative_volume > 0,
    )
    cumulative_delta = np.cumsum(
        [bar["buy"] - bar["sell"] for bar in candles]
    )

    figure.add_trace(
        go.Scatter(x=labels, y=closes, name="Cierre", line=dict(color="white")),
        row=1,
        col=1,
    )
    figure.add_trace(
        go.Scatter(
            x=labels,
            y=cumulative_vwap,
            name="VWAP",
            line=dict(color="orange"),
        ),
        row=1,
        col=1,
    )
    figure.add_trace(
        go.Scatter(
            x=labels,
            y=cumulative_delta,
            name="Delta acumulado",
            line=dict(color="#42a5f5"),
        ),
        row=2,
        col=1,
    )
    figure.update_yaxes(title_text="Precio", row=1, col=1)
    figure.update_yaxes(title_text="Delta", row=2, col=1)
    return figure


def main():
    parser = argparse.ArgumentParser(
        description="Perfil de volumen 3D agregado por velas de 5 minutos"
    )
    parser.add_argument("--symbol", default="BTCUSDT")
    parser.add_argument("--hours", type=float, default=24, help="historial visible")
    parser.add_argument(
        "--price-bins", type=int, default=80, help="niveles de precio"
    )
    parser.add_argument("--refresh", type=int, default=15, help="refresco en segundos")
    parser.add_argument("--port", type=int, default=8052)
    parser.add_argument("--db", help="SQLite compartida (ticks_<SYMBOL>.db)")
    args = parser.parse_args()

    if not 0 < args.hours <= 48:
        parser.error("--hours debe estar entre 0 y 48")
    if not 2 <= args.price_bins <= 500:
        parser.error("--price-bins debe estar entre 2 y 500")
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
            dcc.Graph(id="volume-profile"),
            dcc.Graph(id="volume-panel"),
            dcc.Interval(id="clock", interval=args.refresh * 1000),
        ],
        style={"backgroundColor": "#111", "minHeight": "100vh"},
    )

    @app.callback(
        Output("volume-profile", "figure"),
        Output("volume-panel", "figure"),
        Input("clock", "n_intervals"),
    )
    def update(_):
        end_ms = now_ms()
        start_ms = end_ms - args.hours * HOUR_MS
        query_start_ms = start_ms // BAR_MS * BAR_MS
        status = collector.status()
        try:
            candles = load_candles(db_path, query_start_ms)
        except sqlite3.Error as exc:
            candles = []
            status = f"error SQLite: {str(exc)[:100]}"
        return (
            create_figure(candles, args, status, start_ms, end_ms),
            create_panel(candles, args.symbol, status),
        )

    app.run(port=args.port, debug=False)


if __name__ == "__main__":
    main()
