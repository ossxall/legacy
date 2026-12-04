#!/usr/bin/env python3
"""Descarga los catálogos de símbolos Spot y Futures del servicio symbols."""

from __future__ import annotations

import argparse
import json
import os
import sys
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen


DEFAULT_SYMBOLS_URL = "http://10.97.30.50/symbols"
DEFAULT_TIMEOUT_SECONDS = 15
SYMBOL_SOURCES = ("binance-futures", "binance-spot")


def parse_catalogs(payload: object) -> dict[str, list[str]]:
    """Valida la respuesta agregada del endpoint y conserva el orden del servicio."""
    if not isinstance(payload, dict):
        raise RuntimeError("la respuesta no es un objeto JSON")

    catalogs: dict[str, list[str]] = {}
    for source in SYMBOL_SOURCES:
        catalog = payload.get(source)
        if not isinstance(catalog, dict):
            raise RuntimeError(f"la respuesta no contiene el catálogo {source}")

        symbols = catalog.get("symbols")
        if not isinstance(symbols, list) or any(
            not isinstance(symbol, str) or not symbol for symbol in symbols
        ):
            raise RuntimeError(f"el catálogo {source} no contiene una lista válida")
        catalogs[source] = symbols

    return catalogs


def fetch_symbols(url: str, timeout: float = DEFAULT_TIMEOUT_SECONDS) -> dict[str, list[str]]:
    """Consulta /symbols y devuelve todos los símbolos de Futures y Spot."""
    request = Request(
        url,
        headers={"Accept": "application/json", "User-Agent": "hunter-symbols/1.0"},
    )
    try:
        with urlopen(request, timeout=timeout) as response:
            payload = json.loads(response.read().decode("utf-8"))
    except HTTPError as error:
        raise RuntimeError(f"el servicio respondió HTTP {error.code}") from None
    except URLError as error:
        raise RuntimeError(f"no se pudo conectar con el servicio: {error.reason}") from None
    except (TimeoutError, json.JSONDecodeError, UnicodeDecodeError) as error:
        raise RuntimeError(f"respuesta inválida del servicio: {error}") from None

    return parse_catalogs(payload)


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Obtiene los símbolos de Binance Spot y Futures desde /symbols."
    )
    parser.add_argument(
        "--url",
        default=os.getenv("UI_SYMBOLS_URL") or DEFAULT_SYMBOLS_URL,
        help=f"URL del endpoint (default: UI_SYMBOLS_URL o {DEFAULT_SYMBOLS_URL})",
    )
    parser.add_argument(
        "--timeout",
        type=float,
        default=DEFAULT_TIMEOUT_SECONDS,
        help=f"tiempo máximo de espera en segundos (default: {DEFAULT_TIMEOUT_SECONDS})",
    )
    args = parser.parse_args(argv)
    if args.timeout <= 0:
        parser.error("--timeout debe ser mayor que cero")
    return args


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    try:
        catalogs = fetch_symbols(args.url, timeout=args.timeout)
    except RuntimeError as error:
        print(f"error: {error}", file=sys.stderr)
        return 1

    print(json.dumps(catalogs, ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
