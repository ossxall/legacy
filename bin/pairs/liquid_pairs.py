#!/usr/bin/env python3
"""Rank Binance USDⓈ-M USDT perpetuals by weekday/hour trading activity."""

from __future__ import annotations

import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
from datetime import datetime, time, timezone
import json
import statistics
import sys
import time as time_module
import unicodedata
from urllib.error import HTTPError
from urllib.parse import urlencode
from urllib.request import Request, urlopen
from zoneinfo import ZoneInfo, ZoneInfoNotFoundError

from market_schedule import format_market_recommendations


BINANCE_FUTURES_API = "https://fapi.binance.com"
DEFAULT_COUNTRY = "Colombia"
DEFAULT_CANDIDATES = 40
DEFAULT_LOOKBACK_DAYS = 42
MAX_LOOKBACK_DAYS = 60
MAX_WORKERS = 8

COUNTRY_TIMEZONES = {
    "argentina": "America/Argentina/Buenos_Aires",
    "bolivia": "America/La_Paz",
    "brasil": "America/Sao_Paulo",
    "brazil": "America/Sao_Paulo",
    "canada": "America/Toronto",
    "chile": "America/Santiago",
    "colombia": "America/Bogota",
    "costa rica": "America/Costa_Rica",
    "ecuador": "America/Guayaquil",
    "el salvador": "America/El_Salvador",
    "espana": "Europe/Madrid",
    "estados unidos": "America/New_York",
    "guatemala": "America/Guatemala",
    "mexico": "America/Mexico_City",
    "panama": "America/Panama",
    "paraguay": "America/Asuncion",
    "peru": "America/Lima",
    "reino unido": "Europe/London",
    "republica dominicana": "America/Santo_Domingo",
    "uruguay": "America/Montevideo",
    "venezuela": "America/Caracas",
}

SPANISH_DAYS = (
    "lunes",
    "martes",
    "miércoles",
    "jueves",
    "viernes",
    "sábado",
    "domingo",
)


def normalize_country(value: str) -> str:
    """Normalize accents and case to match country names in the timezone map."""
    normalized = unicodedata.normalize("NFKD", value.casefold())
    return " ".join(
        "".join(char for char in normalized if not unicodedata.combining(char)).split()
    )


def country_timezone(country: str) -> ZoneInfo:
    normalized = normalize_country(country)
    if normalized not in COUNTRY_TIMEZONES:
        choices = ", ".join(sorted(COUNTRY_TIMEZONES))
        raise ValueError(f"País no soportado: {country}. Opciones: {choices}")
    return ZoneInfo(COUNTRY_TIMEZONES[normalized])


def request_json(endpoint: str, params: dict[str, object] | None = None) -> object:
    """Request public Binance API data with a small retry for temporary failures."""
    url = f"{BINANCE_FUTURES_API}{endpoint}"
    if params:
        url = f"{url}?{urlencode(params)}"
    request = Request(url, headers={"User-Agent": "microstructure-liquid-pairs/1.0"})

    for attempt in range(3):
        try:
            with urlopen(request, timeout=20) as response:
                return json.loads(response.read().decode("utf-8"))
        except HTTPError as error:
            if error.code not in (418, 429, 500, 502, 503, 504) or attempt == 2:
                raise
        except OSError:
            if attempt == 2:
                raise
        time_module.sleep(1 + attempt)

    raise RuntimeError("No se pudo consultar la API de Binance.")


def get_active_usdt_perpetuals() -> set[str]:
    exchange_info = request_json("/fapi/v1/exchangeInfo")
    return {
        item["symbol"]
        for item in exchange_info["symbols"]
        if item.get("status") == "TRADING"
        and item.get("contractType") == "PERPETUAL"
        and item.get("quoteAsset") == "USDT"
        and item.get("marginAsset") == "USDT"
    }


def get_candidates(candidate_limit: int) -> list[tuple[str, float]]:
    """Preselect active symbols using current 24-hour USDT turnover."""
    active_symbols = get_active_usdt_perpetuals()
    tickers = request_json("/fapi/v1/ticker/24hr")
    ranked = [
        (ticker["symbol"], float(ticker["quoteVolume"]))
        for ticker in tickers
        if ticker.get("symbol") in active_symbols
        and float(ticker.get("quoteVolume", 0)) > 0
    ]
    return sorted(ranked, key=lambda item: item[1], reverse=True)[:candidate_limit]


def matching_quote_volumes(
    klines: list[list[object]],
    target: datetime,
    now_utc: datetime,
    local_timezone: ZoneInfo,
) -> list[float]:
    """Return closed-candle quote volumes matching the target local weekday/hour."""
    now_ms = int(now_utc.timestamp() * 1000)
    target_weekday = target.weekday()
    target_hour = target.hour
    volumes = []

    for candle in klines:
        open_ms = int(candle[0])
        close_ms = int(candle[6])
        if close_ms > now_ms:
            continue

        local_open = datetime.fromtimestamp(
            open_ms / 1000, tz=timezone.utc
        ).astimezone(local_timezone)
        if (
            local_open <= target
            and local_open.weekday() == target_weekday
            and local_open.hour == target_hour
        ):
            volumes.append(float(candle[7]))
    return volumes


def get_symbol_activity(
    symbol: str,
    target: datetime,
    now_utc: datetime,
    local_timezone: ZoneInfo,
    lookback_days: int,
) -> tuple[str, float, int]:
    klines = request_json(
        "/fapi/v1/klines",
        {
            "symbol": symbol,
            "interval": "1h",
            "limit": lookback_days * 24,
        },
    )
    volumes = matching_quote_volumes(klines, target, now_utc, local_timezone)
    if not volumes:
        raise ValueError("sin velas históricas para esa hora y día")
    return symbol, statistics.median(volumes), len(volumes)


def parse_hour(value: str) -> time:
    try:
        return datetime.strptime(value, "%H:%M").time()
    except ValueError as error:
        raise argparse.ArgumentTypeError(
            "La hora debe tener formato HH:MM (por ejemplo, 14:30)."
        ) from error


def format_turnover(value: float) -> str:
    if value >= 1_000_000_000:
        return f"{value / 1_000_000_000:.2f} mil millones"
    if value >= 1_000_000:
        return f"{value / 1_000_000:.2f} M"
    if value >= 1_000:
        return f"{value / 1_000:.2f} mil"
    return f"{value:,.2f}"


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description=(
            "Muestra los pares perpetuos USDT de Binance con mayor volumen "
            "histórico para el día y la hora local."
        )
    )
    parser.add_argument(
        "--pais",
        default=DEFAULT_COUNTRY,
        help=f"país para determinar la zona horaria (default: {DEFAULT_COUNTRY})",
    )
    parser.add_argument(
        "--hora",
        type=parse_hour,
        help="hora local a consultar en formato HH:MM (por defecto, la hora actual)",
    )
    parser.add_argument("--top", type=int, default=10, help="pares a mostrar (default: 10)")
    parser.add_argument(
        "--candidatos",
        type=int,
        default=DEFAULT_CANDIDATES,
        help="pares más líquidos en 24 h que analizar (default: 40)",
    )
    parser.add_argument(
        "--dias-muestra",
        type=int,
        default=DEFAULT_LOOKBACK_DAYS,
        help=f"días de velas históricas a consultar (7–{MAX_LOOKBACK_DAYS}, default: 42)",
    )
    args = parser.parse_args()
    if args.top < 1:
        parser.error("--top debe ser al menos 1")
    if args.candidatos < 1:
        parser.error("--candidatos debe ser al menos 1")
    if not 7 <= args.dias_muestra <= MAX_LOOKBACK_DAYS:
        parser.error(f"--dias-muestra debe estar entre 7 y {MAX_LOOKBACK_DAYS}")
    return args


def main() -> int:
    args = parse_args()
    try:
        local_timezone = country_timezone(args.pais)
    except (ValueError, ZoneInfoNotFoundError) as error:
        print(f"Error: {error}", file=sys.stderr)
        return 2

    now_utc = datetime.now(timezone.utc)
    local_now = now_utc.astimezone(local_timezone)
    selected_hour = args.hora or local_now.time()
    target = datetime.combine(
        local_now.date(),
        time(selected_hour.hour, selected_hour.minute),
        tzinfo=local_timezone,
    )

    print(
        f"Consultando Binance USDⓈ-M · {args.pais} · "
        f"{SPANISH_DAYS[target.weekday()]} {target:%Y-%m-%d} {target:%H:%M} "
        f"({local_timezone.key})",
        flush=True,
    )
    print(format_market_recommendations(target), flush=True)

    try:
        candidates = get_candidates(args.candidatos)
    except (OSError, KeyError, TypeError, ValueError) as error:
        print(f"Error consultando Binance: {error}", file=sys.stderr)
        return 1

    results = []
    with ThreadPoolExecutor(max_workers=MAX_WORKERS) as executor:
        futures = {
            executor.submit(
                get_symbol_activity,
                symbol,
                target,
                now_utc,
                local_timezone,
                args.dias_muestra,
            ): symbol
            for symbol, _ in candidates
        }
        for future in as_completed(futures):
            symbol = futures[future]
            try:
                results.append(future.result())
            except (OSError, KeyError, TypeError, ValueError) as error:
                print(f"Aviso: se omite {symbol}: {error}", file=sys.stderr)

    results.sort(key=lambda result: result[1], reverse=True)
    if not results:
        print(
            "No se encontraron datos históricos suficientes para ese día y hora.",
            file=sys.stderr,
        )
        return 1

    print(
        f"\nRanking por mediana de volumen cotizado histórico (USDT), "
        f"entre los {len(candidates)} candidatos con mayor volumen en 24 h:"
    )
    print(f"{' #':>2}  {'Par':<18} {'Mediana USDT':>18} {'Muestras':>10}")
    for rank, (symbol, turnover, sample_count) in enumerate(results[: args.top], start=1):
        print(
            f"{rank:>2}  {symbol:<18} "
            f"{format_turnover(turnover):>18} {sample_count:>10}"
        )
    print(
        "\nNota: el volumen negociado es una aproximación de liquidez; "
        "no mide directamente el spread ni la profundidad del libro."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
