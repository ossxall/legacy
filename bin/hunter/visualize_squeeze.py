#!/usr/bin/env python3
"""Consulta velas de mercado y permite recorrer gráficos del Squeeze Momentum."""

from __future__ import annotations

import argparse
import asyncio
from datetime import datetime, timezone
from io import BytesIO
import json
import logging
import math
import os
from pathlib import Path
import sqlite3
import sys
import time
from urllib.error import HTTPError, URLError
from urllib.parse import urlencode
from urllib.request import Request, urlopen

import coingecko
import fetch_symbols
from indicators.squeeze import calculate_squeeze
from scanner_progress import ScannerProgress


DEFAULT_MARKET_URL = "http://10.97.30.50"
DEFAULT_TIMEFRAME = "4h"
DEFAULT_LIMIT = 60
DEFAULT_TIMEOUT_SECONDS = 120
DEFAULT_SYMBOL_INTERVAL_SECONDS = 60
DEFAULT_SUBSCRIBER_POLL_SECONDS = 5
MARKET_KLINES_PATH = "/live/market/klines"
logger = logging.getLogger("hunter.squeeze")


def source_display_name(source: str) -> str:
    """Devuelve el nombre legible de la fuente para títulos y avisos."""
    return {
        "binance-futures": "Binance Futures",
        "binance-spot": "Binance Spot",
        "twelvedata": "Twelve Data",
    }.get(source, source)


def load_env_file(path: Path) -> None:
    """Carga pares KEY=value sin sobreescribir variables del entorno."""
    try:
        lines = path.read_text(encoding="utf-8").splitlines()
    except FileNotFoundError:
        return
    except OSError as error:
        raise RuntimeError(f"no se pudo leer {path}: {error}") from None

    for raw_line in lines:
        line = raw_line.strip()
        if not line or line.startswith("#"):
            continue
        if line.startswith("export "):
            line = line[7:].lstrip()
        name, separator, value = line.partition("=")
        name = name.strip()
        if not separator or not name:
            continue
        value = value.strip()
        if len(value) >= 2 and value[0] == value[-1] and value[0] in ("'", '"'):
            value = value[1:-1]
        else:
            value = value.split(" #", 1)[0].strip()
        os.environ.setdefault(name, value)


class MarketTimeoutError(RuntimeError):
    """La API market no respondió dentro del timeout configurado."""


def parse_market_candles(payload: object) -> list[dict]:
    """Valida las velas OHLCV que devuelve el endpoint market."""
    if not isinstance(payload, dict):
        raise RuntimeError("la respuesta no es un objeto JSON")
    candles = payload.get("candles")
    if not isinstance(candles, list):
        raise RuntimeError("la respuesta no contiene una lista de velas")

    required_fields = ("open_time", "open", "high", "low", "close", "volume")
    for index, candle in enumerate(candles):
        if not isinstance(candle, dict):
            raise RuntimeError(f"la vela {index} no es un objeto")
        if any(field not in candle for field in required_fields):
            raise RuntimeError(f"la vela {index} no contiene todos los campos OHLCV")
        try:
            open_time = int(candle["open_time"])
            values = [float(candle[field]) for field in required_fields[1:]]
        except (TypeError, ValueError, OverflowError) as error:
            raise RuntimeError(f"la vela {index} contiene valores inválidos: {error}") from None
        if open_time < 0 or not all(math.isfinite(value) for value in values):
            raise RuntimeError(f"la vela {index} contiene valores no finitos")

    return candles


def fetch_market_candles(
    base_url: str,
    source: str,
    symbol: str,
    timeframe: str = DEFAULT_TIMEFRAME,
    limit: int = DEFAULT_LIMIT,
    timeout: float = DEFAULT_TIMEOUT_SECONDS,
) -> list[dict]:
    """Solicita el historial de un símbolo a UI_MARKET_URL."""
    query = urlencode(
        {
            "symbol": symbol,
            "timeframe": timeframe,
            "limit": limit,
            "source": source,
        }
    )
    url = f"{base_url.rstrip('/')}{MARKET_KLINES_PATH}?{query}"
    request = Request(
        url,
        headers={"Accept": "application/json", "User-Agent": "hunter-squeeze/1.0"},
    )
    try:
        with urlopen(request, timeout=timeout) as response:
            payload = json.loads(response.read().decode("utf-8"))
    except HTTPError as error:
        detail = ""
        try:
            error_payload = json.loads(error.read().decode("utf-8"))
            if isinstance(error_payload, dict):
                detail = error_payload.get("error", "")
        except (json.JSONDecodeError, UnicodeDecodeError):
            pass
        message = f"HTTP {error.code}"
        if detail:
            message = f"{message}: {detail}"
        raise RuntimeError(message) from None
    except URLError as error:
        raise RuntimeError(f"error de conexión: {error.reason}") from None
    except TimeoutError:
        raise MarketTimeoutError(
            f"timeout esperando la respuesta tras {timeout:g} s"
        ) from None
    except (json.JSONDecodeError, UnicodeDecodeError) as error:
        raise RuntimeError(f"respuesta inválida: {error}") from None

    return parse_market_candles(payload)


def _draw_squeeze_axes(price_axis, squeeze_axis, chart: dict, mdates) -> str:
    """Dibuja velas y Squeeze en unos ejes y devuelve el estado actual."""
    from matplotlib.patches import Rectangle

    candles = chart["candles"]
    rows = chart["indicators"]
    timestamps = [
        mdates.date2num(
            datetime.fromtimestamp(int(candle["open_time"]) / 1000, tz=timezone.utc)
        )
        for candle in candles
    ]
    opens = [float(candle["open"]) for candle in candles]
    highs = [float(candle["high"]) for candle in candles]
    lows = [float(candle["low"]) for candle in candles]
    closes = [float(candle["close"]) for candle in candles]
    candle_width = 0.12

    price_axis.clear()
    squeeze_axis.clear()
    price_axis.set_facecolor("#000000")
    squeeze_axis.set_facecolor("#000000")
    price_axis.vlines(timestamps, lows, highs, color="#00FF00", linewidth=0.7)
    price_range = max(highs) - min(lows) if highs else 0
    minimum_body = price_range * 0.001 if price_range else 0.000001
    for timestamp, open_price, close_price in zip(timestamps, opens, closes):
        rising = close_price >= open_price
        body_bottom = min(open_price, close_price)
        body_height = max(abs(close_price - open_price), minimum_body)
        price_axis.add_patch(
            Rectangle(
                (timestamp - candle_width / 2, body_bottom),
                candle_width,
                body_height,
                facecolor="#000000" if rising else "#FFFFFF",
                edgecolor="#00FF00" if rising else "#FF0000",
                linewidth=0.7,
            )
        )

    def line_values(key: str) -> list[float]:
        return [
            float(row[key]) if row.get(key) is not None else math.nan
            for row in rows
        ]

    price_axis.plot(
        timestamps,
        line_values("upper_bb"),
        color="#696969",
        linewidth=0.8,
        label="Bandas Bollinger",
    )
    price_axis.plot(
        timestamps,
        line_values("lower_bb"),
        color="#696969",
        linewidth=0.8,
    )
    price_axis.plot(
        timestamps,
        line_values("upper_kc"),
        color="#FFD700",
        linewidth=0.7,
        linestyle=":",
        label="Canal Keltner",
    )
    price_axis.plot(
        timestamps,
        line_values("lower_kc"),
        color="#FFD700",
        linewidth=0.7,
        linestyle=":",
    )

    bullish = [
        (timestamp, close)
        for timestamp, close, row in zip(timestamps, closes, rows)
        if row["bullish_divergence"]
    ]
    bearish = [
        (timestamp, close)
        for timestamp, close, row in zip(timestamps, closes, rows)
        if row["bearish_divergence"]
    ]
    if bullish:
        price_axis.scatter(
            [point[0] for point in bullish],
            [point[1] for point in bullish],
            marker="^",
            color="#00FF00",
            label="Divergencia alcista",
            zorder=5,
        )
    if bearish:
        price_axis.scatter(
            [point[0] for point in bearish],
            [point[1] for point in bearish],
            marker="v",
            color="#FF0000",
            label="Divergencia bajista",
            zorder=5,
        )

    for timestamp, row in zip(timestamps, rows):
        value = row["val"]
        if value is not None:
            squeeze_axis.bar(
                timestamp,
                value,
                width=candle_width,
                color=row["bcolor"],
                align="center",
            )

    squeeze_dot_colors = {
        "black": "#FFFFFF",
        "gray": "#778899",
        "blue": "#1E90FF",
    }
    squeeze_axis.scatter(
        timestamps,
        [0.0] * len(timestamps),
        c=[squeeze_dot_colors[row["scolor"]] for row in rows],
        s=12,
        zorder=4,
    )
    squeeze_axis.axhline(0, color="#778899", linewidth=0.7)

    detection = _color_change_detection(rows)
    active_range = (
        (detection[1], detection[2])
        if detection is not None
        else _active_valley_range(rows)
    )
    if active_range is not None:
        start_index, end_index = active_range
        start_time = timestamps[start_index]
        end_time = timestamps[end_index]
        region_start = start_time - candle_width / 2
        region_end = end_time + candle_width / 2
        for axis in (price_axis, squeeze_axis):
            axis.axvspan(
                region_start,
                region_end,
                color="#00BFFF",
                alpha=0.08,
                zorder=0.5,
            )
            if start_index == end_index:
                axis.axvline(
                    start_time,
                    color="#FFFFFF",
                    linestyle="--",
                    linewidth=1.2,
                    zorder=6,
                )
            else:
                axis.axvline(
                    start_time,
                    color="#00E5FF",
                    linestyle="--",
                    linewidth=1.2,
                    zorder=6,
                )
                axis.axvline(
                    end_time,
                    color="#FFD700",
                    linestyle="--",
                    linewidth=1.2,
                    zorder=6,
                )
        if start_index == end_index:
            squeeze_axis.text(
                start_time,
                0.96,
                "INICIO / FIN",
                transform=squeeze_axis.get_xaxis_transform(),
                color="#FFFFFF",
                fontsize=8,
                fontweight="bold",
                ha="center",
                va="top",
            )
        else:
            squeeze_axis.text(
                start_time,
                0.96,
                "INICIO",
                transform=squeeze_axis.get_xaxis_transform(),
                color="#00E5FF",
                fontsize=8,
                fontweight="bold",
                ha="left",
                va="top",
            )
            squeeze_axis.text(
                end_time,
                0.96,
                "FIN",
                transform=squeeze_axis.get_xaxis_transform(),
                color="#FFD700",
                fontsize=8,
                fontweight="bold",
                ha="right",
                va="top",
            )

    latest = rows[-1]
    if latest["sqz_on"] is True:
        squeeze_state = "SQUEEZE ON"
    elif latest["sqz_off"] is True:
        squeeze_state = "SQUEEZE OFF"
    elif latest["no_sqz"] is True:
        squeeze_state = "SIN SQUEEZE"
    else:
        squeeze_state = "CALCULANDO"

    price_axis.set_ylabel("Precio")
    price_axis.grid(color="#778899", alpha=0.2)
    squeeze_axis.set_ylabel("Squeeze")
    squeeze_axis.grid(color="#778899", alpha=0.2)
    squeeze_axis.xaxis_date()
    squeeze_axis.xaxis.set_major_locator(mdates.AutoDateLocator())
    squeeze_axis.xaxis.set_major_formatter(
        mdates.ConciseDateFormatter(squeeze_axis.xaxis.get_major_locator())
    )
    squeeze_axis.set_xlabel("Fecha (UTC)")
    price_axis.legend(loc="upper left")
    return squeeze_state


def _make_chart_image(chart: dict, plt, mdates) -> tuple[bytes, str]:
    """Renderiza el gráfico a PNG para guardarlo o enviarlo a Telegram."""
    figure, (price_axis, squeeze_axis) = plt.subplots(
        2,
        1,
        sharex=True,
        figsize=(14, 8),
        gridspec_kw={"height_ratios": [3, 1]},
    )
    state = _draw_squeeze_axes(price_axis, squeeze_axis, chart, mdates)
    market_name = "Futures" if chart["source"] == "binance-futures" else "Spot"
    example_signal = chart.get("example_signal")
    example_prefix = "EJEMPLO OHLCV · " if example_signal else ""
    signal_suffix = f" · {example_signal}" if example_signal else ""
    figure.suptitle(
        f"{example_prefix}Binance {market_name} · {chart['symbol']} · "
        f"{DEFAULT_TIMEFRAME} · {state}{signal_suffix}"
    )
    figure.tight_layout(rect=(0, 0, 1, 0.95))
    image = BytesIO()
    figure.savefig(image, format="png", dpi=130, facecolor=figure.get_facecolor())
    plt.close(figure)
    return image.getvalue(), state


def _active_valley_range(rows: list[dict]) -> tuple[int, int] | None:
    """Delimita el tramo actual de momentum del mismo lado del cero."""
    if not rows:
        return None

    current_value = rows[-1].get("val")
    if current_value is None or current_value == 0:
        return None

    is_negative = current_value < 0
    valley_start = len(rows) - 1
    while valley_start > 0:
        value = rows[valley_start - 1].get("val")
        if value is None or value == 0 or (value < 0) != is_negative:
            break
        valley_start -= 1

    return valley_start, len(rows) - 1


def _color_change_detection(rows: list[dict]) -> tuple[str, int, int] | None:
    """Devuelve señal e índices que delimitan el valle activo detectado."""
    if not rows:
        return None

    current_index = len(rows) - 1
    current = rows[current_index]
    current_value = current.get("val")

    # Un valle rojo se confirma cuando, tras un tramo negativo compuesto
    # únicamente por barras rojas, la barra actual cruza a terreno positivo.
    if current_value is not None and current_value > 0 and current.get("bcolor") in (
        "lime",
        "green",
    ):
        previous_range = _active_valley_range(rows[:-1])
        if previous_range is not None and previous_range[1] == current_index - 1:
            valley_start, valley_end = previous_range
            forming_bars = rows[valley_start : valley_end + 1]
            if forming_bars and all(row.get("bcolor") == "red" for row in forming_bars):
                return "valle rojo", valley_start, current_index

    # Se conserva el patrón del valle verde: barras lima seguidas por la barra
    # verde actual, dentro del tramo positivo más reciente.
    active_range = _active_valley_range(rows)
    if active_range is None:
        return None

    valley_start, valley_end = active_range
    if valley_start == valley_end:
        return None

    current_value = rows[valley_end].get("val")
    forming_bars = rows[valley_start:valley_end]
    if current_value is not None and current_value > 0:
        if rows[valley_end].get("bcolor") == "green" and forming_bars:
            if all(row.get("bcolor") == "lime" for row in forming_bars):
                return "valle verde", valley_start, valley_end

    return None


def _color_change_signal(rows: list[dict]) -> str | None:
    """Devuelve la señal si el valle activo completa el patrón."""
    detection = _color_change_detection(rows)
    return detection[0] if detection is not None else None


def _detect_color_change_signal(rows: list[dict]) -> str | None:
    """Detecta el giro del valle activo, sin usar valles ya terminados."""
    return _color_change_signal(rows)


def _make_example_chart() -> dict:
    """Genera velas OHLCV sintéticas cuya última barra activa la señal roja."""
    candles = []
    previous_close = None
    candle_count = 60
    start_time = 1_700_000_000_000
    candle_duration_ms = 4 * 60 * 60 * 1000

    for index in range(candle_count):
        close = 200.0 - 0.1 * index - 0.01 * index**2
        if index == candle_count - 1:
            close += 100.0
        open_price = previous_close if previous_close is not None else close + 0.2
        candles.append(
            {
                "open_time": start_time + index * candle_duration_ms,
                "open": open_price,
                "high": max(open_price, close) + 0.8,
                "low": min(open_price, close) - 0.8,
                "close": close,
                "volume": 100.0 + index,
            }
        )
        previous_close = close

    indicators = calculate_squeeze(candles)
    signal = _detect_color_change_signal(indicators)
    if signal != "valle rojo":
        raise RuntimeError("las velas de ejemplo no activaron la señal esperada")

    return {
        "source": "binance-spot",
        "symbol": "DEMOUSDT",
        "candles": candles,
        "indicators": indicators,
        "example_signal": signal,
    }


def make_example_chart_image() -> bytes:
    """Crea una imagen de ejemplo con datos OHLCV sintéticos para Telegram."""
    import matplotlib

    matplotlib.use("Agg")
    import matplotlib.dates as mdates
    import matplotlib.pyplot as plt

    plt.style.use("dark_background")
    image, _state = _make_chart_image(_make_example_chart(), plt, mdates)
    return image


async def run_telegram_scanner(bot, subscribers: set[int], stop_event) -> None:
    """Escanea símbolos y envía sus gráficos a suscriptores del bot activo."""
    from aiogram.types import BufferedInputFile

    import matplotlib

    matplotlib.use("Agg")
    import matplotlib.dates as mdates
    import matplotlib.pyplot as plt

    plt.style.use("dark_background")
    symbols_url = os.getenv("UI_SYMBOLS_URL") or fetch_symbols.DEFAULT_SYMBOLS_URL
    market_url = os.getenv("UI_MARKET_URL") or DEFAULT_MARKET_URL
    limit = int(os.getenv("HUNTER_CANDLE_LIMIT", str(DEFAULT_LIMIT)))
    timeout = float(os.getenv("HUNTER_HTTP_TIMEOUT_SECONDS", str(DEFAULT_TIMEOUT_SECONDS)))
    interval_seconds = float(
        os.getenv(
            "HUNTER_SYMBOL_INTERVAL_SECONDS",
            str(DEFAULT_SYMBOL_INTERVAL_SECONDS),
        )
    )
    subscriber_poll_seconds = float(
        os.getenv(
            "HUNTER_SUBSCRIBER_POLL_SECONDS",
            str(DEFAULT_SUBSCRIBER_POLL_SECONDS),
        )
    )
    try:
        twelvedata_pairs = fetch_symbols.load_twelvedata_pairs()
    except RuntimeError as error:
        logger.error(
            "Twelve Data deshabilitado: no se pudo cargar bin/hunter/forex.txt: %s",
            error,
        )
        twelvedata_pairs = []

    database_path = Path(
        os.getenv(
            "HUNTER_DB_PATH",
            str(Path(__file__).resolve().parent / "data" / "hunter.db"),
        )
    ).expanduser()
    try:
        progress = ScannerProgress(database_path)
        entries, current_index = await asyncio.to_thread(progress.load)
        entries = fetch_symbols.filter_twelvedata_entries(entries, twelvedata_pairs)
    except (OSError, sqlite3.Error, RuntimeError) as error:
        logger.exception("No se pudo abrir la persistencia SQLite de Hunter: %s", error)
        return

    catalogs = None
    if entries:
        try:
            catalogs = await asyncio.to_thread(
                fetch_symbols.fetch_symbols,
                symbols_url,
                timeout=timeout,
            )
        except RuntimeError as error:
            logger.warning(
                "No se pudo consultar /symbols; se usará el catálogo guardado "
                "en SQLite: %s",
                error,
            )
    while catalogs is None and not entries and not stop_event.is_set():
        try:
            catalogs = await asyncio.to_thread(
                fetch_symbols.fetch_symbols,
                symbols_url,
                timeout=timeout,
            )
        except RuntimeError as error:
            logger.error("No se pudo consultar /symbols: %s; reintento en 30 s", error)
            try:
                await asyncio.wait_for(stop_event.wait(), timeout=30)
            except asyncio.TimeoutError:
                pass

    if stop_event.is_set():
        return

    if catalogs is not None:
        catalogs = fetch_symbols.filter_twelvedata_catalog(
            catalogs,
            twelvedata_pairs,
        )
        fetched_entries = [
            (source, symbol)
            for source, symbols in catalogs.items()
            for symbol in symbols
        ]
        if fetched_entries:
            binance_entries = [
                entry
                for entry in fetched_entries
                if entry[0] in fetch_symbols.SYMBOL_SOURCES
            ]
            other_entries = [
                entry
                for entry in fetched_entries
                if entry[0] not in fetch_symbols.SYMBOL_SOURCES
            ]
            if binance_entries:
                try:
                    ranked_binance_entries = await asyncio.to_thread(
                        coingecko.rank_entries,
                        binance_entries,
                    )
                    fetched_entries = [*ranked_binance_entries, *other_entries]
                except (RuntimeError, ValueError) as error:
                    logger.warning(
                        "No se pudo ordenar el catálogo Binance con CoinGecko; "
                        "se conservará el orden recibido de /symbols: %s",
                        error,
                    )
            if fetched_entries:
                entries = fetched_entries
                logger.info(
                    "Catálogo recibido: %d símbolos (Twelve Data permitido: %d)",
                    len(entries),
                    len(catalogs.get(fetch_symbols.TWELVEDATA_SOURCE, [])),
                )
        if not fetched_entries and not entries:
            logger.error("/symbols no devolvió símbolos para escanear")
            return
        if not fetched_entries and entries:
            logger.warning(
                "No se pudo usar el catálogo recibido; se usará el catálogo "
                "guardado en SQLite"
            )
    if not entries:
        logger.error("/symbols no devolvió símbolos para escanear")
        return

    try:
        current_index = await asyncio.to_thread(progress.save_catalog, entries)
    except (OSError, sqlite3.Error, RuntimeError, ValueError):
        logger.exception("No se pudo guardar el catálogo del escáner en SQLite")
        return

    logger.info(
        "Escáner Telegram iniciado: %d símbolos, intervalo %.0f s",
        len(entries),
        interval_seconds,
    )
    logger.info(
        "Progreso restaurado desde SQLite: símbolo %d/%d",
        current_index + 1,
        len(entries),
    )
    if not subscribers:
        logger.info("Esperando /subscribe antes de consultar el primer símbolo")
    next_symbol_at = 0.0
    sent_signals: dict[tuple[str, str, int], tuple[str, int]] = {}
    while not stop_event.is_set():
        for position in range(current_index, len(entries)):
            index = position + 1
            source, symbol = entries[position]
            while not subscribers and not stop_event.is_set():
                await asyncio.sleep(subscriber_poll_seconds)
            if stop_event.is_set():
                return

            while True:
                wait_seconds = next_symbol_at - time.monotonic()
                if wait_seconds > 0:
                    try:
                        await asyncio.wait_for(
                            stop_event.wait(),
                            timeout=wait_seconds,
                        )
                    except asyncio.TimeoutError:
                        pass
                    if stop_event.is_set():
                        return
                if subscribers:
                    break
                while not subscribers and not stop_event.is_set():
                    await asyncio.sleep(subscriber_poll_seconds)
                if stop_event.is_set():
                    return

            next_symbol_at = time.monotonic() + interval_seconds
            try:
                await asyncio.to_thread(progress.save_index, position)
            except (OSError, sqlite3.Error, RuntimeError, ValueError):
                logger.exception("No se pudo guardar el índice del escáner en SQLite")
                return
            try:
                candles = await asyncio.to_thread(
                    fetch_market_candles,
                    market_url,
                    source,
                    symbol,
                    timeframe=DEFAULT_TIMEFRAME,
                    limit=limit,
                    timeout=timeout,
                )
                if not candles:
                    logger.warning("[%d/%d] %s %s: no hay velas", index, len(entries), source, symbol)
                    continue
                chart = {
                    "source": source,
                    "symbol": symbol,
                    "candles": candles,
                    "indicators": calculate_squeeze(candles),
                }
            except (RuntimeError, ValueError) as error:
                logger.warning("[%d/%d] %s %s: %s", index, len(entries), source, symbol, error)
                continue

            signal = _detect_color_change_signal(chart["indicators"])
            if signal is None:
                logger.info(
                    "[%d/%d] %s %s: no se encontró patrón de señal",
                    index,
                    len(entries),
                    source,
                    symbol,
                )
                continue

            signal_id = (signal, int(candles[-1]["open_time"]))
            recipients = [
                chat_id
                for chat_id in tuple(subscribers)
                if sent_signals.get((source, symbol, chat_id)) != signal_id
            ]
            if not recipients:
                continue

            image, state = _make_chart_image(chart, plt, mdates)
            caption = (
                f"{source_display_name(source)} · {symbol} · 4h · "
                f"{state} · señal {signal}"
            )
            delivered = 0
            for chat_id in recipients:
                if chat_id not in subscribers:
                    continue
                try:
                    await bot.send_photo(
                        chat_id=chat_id,
                        photo=BufferedInputFile(image, filename="squeeze.png"),
                        caption=caption,
                    )
                    delivered += 1
                    sent_signals[(source, symbol, chat_id)] = signal_id
                except Exception:
                    logger.exception("No se pudo enviar el gráfico %s a un suscriptor", symbol)
            logger.info(
                "[%d/%d] %s %s enviado a %d suscriptor(es)",
                index,
                len(entries),
                source,
                symbol,
                delivered,
            )

        current_index = 0
        try:
            await asyncio.to_thread(progress.save_index, current_index)
        except (OSError, sqlite3.Error, RuntimeError, ValueError):
            logger.exception("No se pudo reiniciar el índice del escáner en SQLite")
            return
        logger.info("Ciclo de símbolos completado; empieza otro")


def _plot_symbol_catalog(
    catalogs: dict[str, list[str]],
    base_url: str,
    limit: int,
    timeout: float,
    plt,
    mdates,
) -> None:
    """Muestra una UI y carga velas al seleccionar cada símbolo."""
    from matplotlib.patches import Rectangle
    from matplotlib.widgets import Button, TextBox

    symbols = [
        {"source": source, "symbol": symbol}
        for source, source_symbols in catalogs.items()
        for symbol in source_symbols
    ]
    cache: dict[tuple[str, str], dict] = {}
    plt.style.use("dark_background")
    figure, (price_axis, squeeze_axis) = plt.subplots(
        2,
        1,
        sharex=True,
        figsize=(14, 8),
        gridspec_kw={"height_ratios": [3, 1]},
    )
    figure.subplots_adjust(left=0.08, right=0.97, top=0.91, bottom=0.22, hspace=0.08)
    current = {"position": 0, "filter": "all", "message": ""}

    def visible_indices() -> list[int]:
        if current["filter"] == "all":
            return list(range(len(symbols)))
        source = {
            "futures": "binance-futures",
            "spot": "binance-spot",
            "twelvedata": fetch_symbols.TWELVEDATA_SOURCE,
        }[current["filter"]]
        return [
            index
            for index, entry in enumerate(symbols)
            if entry["source"] == source
        ]

    def show_message(title: str, message: str) -> None:
        price_axis.clear()
        squeeze_axis.clear()
        price_axis.set_facecolor("#000000")
        squeeze_axis.set_facecolor("#000000")
        price_axis.text(
            0.5,
            0.5,
            message,
            ha="center",
            va="center",
            wrap=True,
            transform=price_axis.transAxes,
        )
        figure.suptitle(title)
        figure.canvas.draw()
        figure.canvas.flush_events()

    def draw_chart(chart: dict, position: int, total: int) -> None:
        state = _draw_squeeze_axes(price_axis, squeeze_axis, chart, mdates)
        detection = _color_change_detection(chart["indicators"])
        active_range = (
            (detection[1], detection[2])
            if detection is not None
            else _active_valley_range(chart["indicators"])
        )
        range_label = (
            f" · tramo activo: velas {active_range[0] + 1}–{active_range[1] + 1}"
            if active_range is not None
            else " · tramo activo: no disponible"
        )
        figure.suptitle(
            f"{source_display_name(chart['source'])} · {chart['symbol']} · {DEFAULT_TIMEFRAME} "
            f"· {position}/{total} · {state}{range_label}"
            + (f" · {current['message']}" if current["message"] else "")
        )
        figure.canvas.draw()
        figure.canvas.flush_events()

    def render(position: int | None = None, force_reload: bool = False) -> None:
        indices = visible_indices()
        if not indices:
            current["position"] = 0
            show_message(
                "Hunter · Squeeze Momentum",
                "No hay símbolos disponibles para este filtro.",
            )
            return

        if position is not None:
            current["position"] = position
        current["position"] %= len(indices)
        symbol_index = indices[current["position"]]
        entry = symbols[symbol_index]
        key = (entry["source"], entry["symbol"])
        chart = None if force_reload else cache.get(key)

        if chart is None:
            source_name = source_display_name(entry["source"])
            show_message(
                f"{source_name} · {entry['symbol']} · {DEFAULT_TIMEFRAME}",
                f"Solicitando velas para {entry['symbol']}…",
            )
            try:
                candles = fetch_market_candles(
                    base_url,
                    entry["source"],
                    entry["symbol"],
                    timeframe=DEFAULT_TIMEFRAME,
                    limit=limit,
                    timeout=timeout,
                )
                if not candles:
                    raise RuntimeError("el servicio no devolvió velas")
                chart = {
                    **entry,
                    "candles": candles,
                    "indicators": calculate_squeeze(candles),
                }
                cache[key] = chart
                logger.info("%s %s: %d velas", entry["source"], entry["symbol"], len(candles))
            except (RuntimeError, ValueError) as error:
                current["message"] = str(error)
                logger.warning("%s %s: %s", entry["source"], entry["symbol"], error)
                show_message(
                    f"Sin datos · {source_name} · {entry['symbol']}",
                    f"No se pudo cargar el gráfico:\n{error}\n\n"
                    "Usa «Siguiente» para probar otro símbolo o «Reintentar».",
                )
                return

        current["message"] = ""
        draw_chart(chart, current["position"] + 1, len(indices))

    def change_filter(value: str) -> None:
        current["filter"] = value
        current["message"] = ""
        current["position"] = 0
        for filter_name, button in filter_buttons.items():
            color = "#006400" if filter_name == value else "#333333"
            button.color = color
            button.ax.set_facecolor(color)
        render()

    def search_symbol(value: str) -> None:
        query = value.strip().upper()
        if not query:
            current["message"] = "Escribe un símbolo para buscar"
            show_message("Hunter · Squeeze Momentum", current["message"])
            return

        indices = visible_indices()
        matches = [
            index
            for index in indices
            if query in symbols[index]["symbol"].upper()
        ]
        if not matches:
            current["message"] = f"Sin coincidencias: {query}"
            show_message("Hunter · Squeeze Momentum", current["message"])
            return

        render(indices.index(matches[0]))

    previous_button = Button(
        figure.add_axes([0.04, 0.08, 0.09, 0.055]),
        "Anterior",
        color="#333333",
        hovercolor="#555555",
    )
    next_button = Button(
        figure.add_axes([0.14, 0.08, 0.09, 0.055]),
        "Siguiente",
        color="#333333",
        hovercolor="#555555",
    )
    retry_button = Button(
        figure.add_axes([0.24, 0.08, 0.1, 0.055]),
        "Reintentar",
        color="#333333",
        hovercolor="#555555",
    )
    filter_buttons = {
        "all": Button(
            figure.add_axes([0.36, 0.08, 0.09, 0.055]),
            "Todos",
            color="#006400",
            hovercolor="#228B22",
        ),
        "futures": Button(
            figure.add_axes([0.46, 0.08, 0.1, 0.055]),
            "Futures",
            color="#333333",
            hovercolor="#555555",
        ),
        "spot": Button(
            figure.add_axes([0.57, 0.08, 0.08, 0.055]),
            "Spot",
            color="#333333",
            hovercolor="#555555",
        ),
        "twelvedata": Button(
            figure.add_axes([0.66, 0.08, 0.11, 0.055]),
            "Twelve Data",
            color="#333333",
            hovercolor="#555555",
        ),
    }
    search_box = TextBox(
        figure.add_axes([0.78, 0.08, 0.12, 0.055]),
        "Símbolo ",
        initial="",
    )
    search_button = Button(
        figure.add_axes([0.91, 0.08, 0.08, 0.055]),
        "Buscar",
        color="#333333",
        hovercolor="#555555",
    )
    figure.text(
        0.5,
        0.025,
        "Elige un mercado, busca un símbolo y usa Anterior/Siguiente · "
        "Área azul = tramo evaluado; INICIO/FIN marcan los límites · "
        "Los datos se consultan al abrir cada gráfico",
        ha="center",
        color="#DCDCDC",
    )
    previous_button.on_clicked(lambda _event: render(current["position"] - 1))
    next_button.on_clicked(lambda _event: render(current["position"] + 1))
    retry_button.on_clicked(lambda _event: render(force_reload=True))
    for filter_name, button in filter_buttons.items():
        button.on_clicked(lambda _event, name=filter_name: change_filter(name))
    search_button.on_clicked(lambda _event: search_symbol(search_box.text))
    search_box.on_submit(search_symbol)

    def on_key_press(event) -> None:
        if event.inaxes is search_box.ax:
            return
        if event.key in ("right", "n"):
            render(current["position"] + 1)
        elif event.key in ("left", "p"):
            render(current["position"] - 1)
        elif event.key == "escape":
            plt.close(figure)

    figure.canvas.mpl_connect("key_press_event", on_key_press)
    render()
    plt.show()


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description=(
            "Consulta símbolos Binance y Twelve Data y visualiza el indicador "
            "Squeeze con velas de 4h."
        )
    )
    parser.add_argument(
        "--mode",
        choices=("test", "normal"),
        default=os.getenv("HUNTER_MODE", "test").strip().lower(),
        help="test abre la UI; normal envía los gráficos por Telegram",
    )
    parser.add_argument(
        "--symbols-url",
        default=os.getenv("UI_SYMBOLS_URL") or fetch_symbols.DEFAULT_SYMBOLS_URL,
        help="URL de /symbols (default: UI_SYMBOLS_URL o la URL configurada)",
    )
    parser.add_argument(
        "--market-url",
        default=os.getenv("UI_MARKET_URL") or DEFAULT_MARKET_URL,
        help="URL base del servicio market (default: UI_MARKET_URL o "
        + DEFAULT_MARKET_URL,
    )
    parser.add_argument(
        "--limit",
        type=int,
        default=DEFAULT_LIMIT,
        help=f"velas por símbolo, entre 1 y 1500 (default: {DEFAULT_LIMIT})",
    )
    parser.add_argument(
        "--timeout",
        type=float,
        default=DEFAULT_TIMEOUT_SECONDS,
        help=f"timeout HTTP en segundos (default: {DEFAULT_TIMEOUT_SECONDS})",
    )
    parser.add_argument(
        "--interval-seconds",
        type=float,
        default=float(
            os.getenv(
                "HUNTER_SYMBOL_INTERVAL_SECONDS",
                str(DEFAULT_SYMBOL_INTERVAL_SECONDS),
            )
        ),
        help=(
            "intervalo mínimo entre símbolos en modo normal "
            f"(default: {DEFAULT_SYMBOL_INTERVAL_SECONDS} s)"
        ),
    )
    parser.add_argument(
        "--subscriber-poll-seconds",
        type=float,
        default=float(
            os.getenv(
                "HUNTER_SUBSCRIBER_POLL_SECONDS",
                str(DEFAULT_SUBSCRIBER_POLL_SECONDS),
            )
        ),
        help=(
            "frecuencia de revisión de /subscribe en modo normal "
            f"(default: {DEFAULT_SUBSCRIBER_POLL_SECONDS} s)"
        ),
    )
    args = parser.parse_args(argv)
    if not 1 <= args.limit <= 1500:
        parser.error("--limit debe estar entre 1 y 1500")
    if args.timeout <= 0:
        parser.error("--timeout debe ser mayor que cero")
    if args.interval_seconds < 0:
        parser.error("--interval-seconds no puede ser negativo")
    if args.subscriber_poll_seconds <= 0:
        parser.error("--subscriber-poll-seconds debe ser mayor que cero")
    return args


def main(argv: list[str] | None = None) -> int:
    try:
        load_env_file(Path(__file__).with_name(".env.dev"))
    except RuntimeError as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    args = parse_args(argv)
    logging.basicConfig(
        level=logging.INFO,
        format="%(asctime)s %(levelname)s %(message)s",
        stream=sys.stderr,
    )

    if args.mode == "normal":
        os.environ["HUNTER_MODE"] = "normal"
        os.environ["UI_SYMBOLS_URL"] = args.symbols_url
        os.environ["UI_MARKET_URL"] = args.market_url
        os.environ["HUNTER_CANDLE_LIMIT"] = str(args.limit)
        os.environ["HUNTER_HTTP_TIMEOUT_SECONDS"] = str(args.timeout)
        os.environ["HUNTER_SYMBOL_INTERVAL_SECONDS"] = str(args.interval_seconds)
        os.environ["HUNTER_SUBSCRIBER_POLL_SECONDS"] = str(
            args.subscriber_poll_seconds
        )
        try:
            from monitor.bot import run as run_monitor

            logger.info("Modo normal: bot y escáner compartirán el mismo proceso")
            asyncio.run(run_monitor())
        except KeyboardInterrupt:
            logger.info("Interrumpido por el usuario")
            return 130
        except Exception as error:
            logger.exception("No se pudo iniciar el bot de Telegram: %s", error)
            return 1
        return 0

    try:
        import matplotlib

        matplotlib.use("WebAgg")
        import matplotlib.pyplot as plt
        import matplotlib.dates as mdates
    except (ImportError, ValueError) as error:
        print(
            "error: no se pudo iniciar el backend de Matplotlib; instala los requisitos "
            "con `bin/hunter/run.sh` "
            f"({error})",
            file=sys.stderr,
        )
        return 1

    try:
        catalogs = fetch_symbols.fetch_symbols(
            args.symbols_url,
            timeout=args.timeout,
        )
    except RuntimeError as error:
        logger.error("no se pudo obtener /symbols: %s", error)
        return 1

    try:
        twelvedata_pairs = fetch_symbols.load_twelvedata_pairs()
    except RuntimeError as error:
        logger.error(
            "Twelve Data deshabilitado: no se pudo cargar bin/hunter/forex.txt: %s",
            error,
        )
        twelvedata_pairs = []
    catalogs = fetch_symbols.filter_twelvedata_catalog(
        catalogs,
        twelvedata_pairs,
    )
    logger.info(
        "Catálogos recibidos: %d Futures, %d Spot y %d Twelve Data permitidos",
        len(catalogs["binance-futures"]),
        len(catalogs["binance-spot"]),
        len(catalogs.get(fetch_symbols.TWELVEDATA_SOURCE, [])),
    )
    plt.style.use("dark_background")
    logger.info(
        "Abriendo la UI; las velas se consultarán al seleccionar cada símbolo"
    )
    logger.info("La UI de Matplotlib se abrirá en el navegador (WebAgg)")
    _plot_symbol_catalog(
        catalogs,
        args.market_url,
        args.limit,
        args.timeout,
        plt,
        mdates,
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
