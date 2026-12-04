#!/usr/bin/env python3
"""Consulta velas de Binance y permite recorrer gráficos del Squeeze Momentum."""

from __future__ import annotations

import argparse
from datetime import datetime, timezone
from io import BytesIO
import json
import logging
import math
import os
from pathlib import Path
import sys
import time
from urllib.error import HTTPError, URLError
from urllib.parse import urlencode
from urllib.request import Request, urlopen

import fetch_symbols
from hunter_telegram import send_photo
from indicators.squeeze import calculate_squeeze
from monitor.subscribers import SubscriberStore


DEFAULT_MARKET_URL = "http://10.97.30.50"
DEFAULT_TIMEFRAME = "4h"
DEFAULT_LIMIT = 60
DEFAULT_TIMEOUT_SECONDS = 120
DEFAULT_SYMBOL_INTERVAL_SECONDS = 60
DEFAULT_SUBSCRIBER_POLL_SECONDS = 5
MARKET_KLINES_PATH = "/live/market/klines"
logger = logging.getLogger("hunter.squeeze")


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
    figure.suptitle(
        f"Binance {market_name} · {chart['symbol']} · {DEFAULT_TIMEFRAME} · {state}"
    )
    figure.tight_layout(rect=(0, 0, 1, 0.95))
    image = BytesIO()
    figure.savefig(image, format="png", dpi=130, facecolor=figure.get_facecolor())
    plt.close(figure)
    return image.getvalue(), state


def _send_catalog_to_telegram(
    catalogs: dict[str, list[str]],
    base_url: str,
    limit: int,
    timeout: float,
    token: str,
    chat_ids: set[int],
    telegram_api_url: str,
    interval_seconds: float,
    plt,
    mdates,
) -> int:
    """Consulta todos los símbolos y manda cada gráfico como foto a Telegram."""
    entries = [
        (source, symbol)
        for source, symbols in catalogs.items()
        for symbol in symbols
    ]
    total = len(entries)
    sent = 0
    next_symbol_at = 0.0
    for index, (source, symbol) in enumerate(entries, start=1):
        wait_seconds = next_symbol_at - time.monotonic()
        if wait_seconds > 0:
            logger.info("Siguiente símbolo en %.0f segundos", wait_seconds)
            time.sleep(wait_seconds)
        next_symbol_at = time.monotonic() + interval_seconds
        try:
            candles = fetch_market_candles(
                base_url,
                source,
                symbol,
                timeframe=DEFAULT_TIMEFRAME,
                limit=limit,
                timeout=timeout,
            )
            if not candles:
                logger.warning("[%d/%d] %s %s: no hay velas", index, total, source, symbol)
                continue
            chart = {
                "source": source,
                "symbol": symbol,
                "candles": candles,
                "indicators": calculate_squeeze(candles),
            }
        except MarketTimeoutError as error:
            logger.error(
                "[%d/%d] %s %s: %s; se detiene el envío",
                index,
                total,
                source,
                symbol,
                error,
            )
            return 1
        except (RuntimeError, ValueError) as error:
            logger.warning("[%d/%d] %s %s: %s", index, total, source, symbol, error)
            continue

        image, state = _make_chart_image(chart, plt, mdates)
        caption = f"Binance {source.removeprefix('binance-')} · {symbol} · 4h · {state}"
        try:
            for chat_id in sorted(chat_ids):
                send_photo(
                    token,
                    str(chat_id),
                    image,
                    caption,
                    api_url=telegram_api_url,
                )
        except RuntimeError as error:
            logger.error("[%d/%d] Telegram: %s; se detiene el envío", index, total, error)
            return 1

        sent += 1
        logger.info(
            "[%d/%d] enviado a %d suscriptor(es): %s %s",
            index,
            total,
            len(chat_ids),
            source,
            symbol,
        )

    logger.info("Finalizado: %d de %d imágenes enviadas a Telegram", sent, total)
    return 0 if sent else 1


def wait_for_subscribers(store: SubscriberStore, poll_seconds: float) -> set[int]:
    """Espera hasta que el bot guarde al menos un usuario con /subscribe."""
    logger.info(
        "Esperando suscriptores de Telegram en %s; envía /subscribe al bot",
        store.path,
    )
    while True:
        subscribers = store.load()
        if subscribers:
            logger.info("Suscriptores listos: %d", len(subscribers))
            return subscribers
        time.sleep(poll_seconds)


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
        source = (
            "binance-futures"
            if current["filter"] == "futures"
            else "binance-spot"
        )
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
        market_name = "Futures" if chart["source"] == "binance-futures" else "Spot"
        figure.suptitle(
            f"Binance {market_name} · {chart['symbol']} · {DEFAULT_TIMEFRAME} "
            f"· {position}/{total} · {state}"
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
            source_name = "Futures" if entry["source"] == "binance-futures" else "Spot"
            show_message(
                f"Binance {source_name} · {entry['symbol']} · {DEFAULT_TIMEFRAME}",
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
    }
    search_box = TextBox(
        figure.add_axes([0.68, 0.08, 0.18, 0.055]),
        "Símbolo ",
        initial="",
    )
    search_button = Button(
        figure.add_axes([0.87, 0.08, 0.1, 0.055]),
        "Buscar",
        color="#333333",
        hovercolor="#555555",
    )
    figure.text(
        0.5,
        0.025,
        "Elige un mercado, busca un símbolo y usa Anterior/Siguiente · "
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
            "Consulta los símbolos Spot/Futures y visualiza el indicador Squeeze "
            "con velas de 4h."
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
    telegram_token = (
        os.getenv("HUNTER_TELEGRAM_BOT_TOKEN")
        or os.getenv("MONITOR_TELEGRAM_BOT_TOKEN")
        or ""
    ).strip()
    telegram_api_url = (
        os.getenv("HUNTER_TELEGRAM_API_URL") or "https://api.telegram.org"
    ).strip()
    if args.mode == "normal" and not telegram_token:
        print(
            "error: normal requiere HUNTER_TELEGRAM_BOT_TOKEN "
            "(o MONITOR_TELEGRAM_BOT_TOKEN)",
            file=sys.stderr,
        )
        return 1
    try:
        import matplotlib

        matplotlib.use("WebAgg" if args.mode == "test" else "Agg")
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

    logging.basicConfig(
        level=logging.INFO,
        format="%(asctime)s %(levelname)s %(message)s",
        stream=sys.stderr,
    )
    try:
        catalogs = fetch_symbols.fetch_symbols(
            args.symbols_url,
            timeout=args.timeout,
        )
    except RuntimeError as error:
        logger.error("no se pudo obtener /symbols: %s", error)
        return 1

    logger.info(
        "Catálogos recibidos: %d Futures y %d Spot",
        len(catalogs["binance-futures"]),
        len(catalogs["binance-spot"]),
    )
    plt.style.use("dark_background")
    if args.mode == "test":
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

    try:
        subscribers = wait_for_subscribers(
            SubscriberStore(),
            args.subscriber_poll_seconds,
        )
    except KeyboardInterrupt:
        logger.info("Interrumpido mientras esperaba suscriptores")
        return 130

    return _send_catalog_to_telegram(
        catalogs,
        args.market_url,
        args.limit,
        args.timeout,
        telegram_token,
        subscribers,
        telegram_api_url,
        args.interval_seconds,
        plt,
        mdates,
    )


if __name__ == "__main__":
    raise SystemExit(main())
