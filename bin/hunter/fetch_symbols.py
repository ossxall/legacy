#!/usr/bin/env python3
"""Descarga los catálogos Binance y Twelve Data del servicio symbols."""

from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import sys
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen


DEFAULT_SYMBOLS_URL = "http://10.97.30.50/symbols"
DEFAULT_TIMEOUT_SECONDS = 15
SYMBOL_SOURCES = ("binance-futures", "binance-spot")
TWELVEDATA_SOURCE = "twelvedata"
DEFAULT_TWELVEDATA_PAIRS_PATH = Path(__file__).with_name("forex.txt")


def parse_catalogs(payload: object) -> dict[str, list[str]]:
    """Valida la respuesta agregada del endpoint y conserva el orden del servicio."""
    if not isinstance(payload, dict):
        raise RuntimeError("la respuesta no es un objeto JSON")

    catalogs: dict[str, list[str]] = {}
    for source in (*SYMBOL_SOURCES, TWELVEDATA_SOURCE):
        catalog = payload.get(source)
        if source == TWELVEDATA_SOURCE and catalog is None:
            catalogs[source] = []
            continue
        if not isinstance(catalog, dict):
            raise RuntimeError(f"la respuesta no contiene el catálogo {source}")

        symbols = catalog.get("symbols")
        if not isinstance(symbols, list) or any(
            not isinstance(symbol, str) or not symbol for symbol in symbols
        ):
            raise RuntimeError(f"el catálogo {source} no contiene una lista válida")
        catalogs[source] = symbols

    return catalogs


def load_twelvedata_pairs(
    path: Path = DEFAULT_TWELVEDATA_PAIRS_PATH,
) -> list[str]:
    """Lee un par por línea; ignora líneas vacías y comentarios."""
    try:
        lines = Path(path).read_text(encoding="utf-8").splitlines()
    except OSError as error:
        raise RuntimeError(
            f"no se pudo leer la lista de pares {path}: {error}"
        ) from None

    pairs: list[str] = []
    seen: set[str] = set()
    for raw_line in lines:
        line = raw_line.strip()
        if not line or line.startswith("#"):
            continue
        normalized = line.upper()
        if normalized and normalized not in seen:
            pairs.append(line)
            seen.add(normalized)
    return pairs


def filter_twelvedata_catalog(
    catalogs: dict[str, list[str]],
    allowed_symbols: list[str],
) -> dict[str, list[str]]:
    """Limita Twelve Data a los símbolos permitidos, en el orden de la lista."""
    filtered = dict(catalogs)
    available = {
        symbol.strip().upper(): symbol
        for symbol in catalogs.get(TWELVEDATA_SOURCE, [])
    }
    filtered[TWELVEDATA_SOURCE] = [
        available[symbol.strip().upper()]
        for symbol in allowed_symbols
        if symbol.strip().upper() in available
    ]
    return filtered


def filter_twelvedata_entries(
    entries: list[tuple[str, str]],
    allowed_symbols: list[str],
) -> list[tuple[str, str]]:
    """Aplica el mismo filtro a catálogos de escaneo previamente persistidos."""
    allowed = {symbol.strip().upper() for symbol in allowed_symbols}
    return [
        (source, symbol)
        for source, symbol in entries
        if source != TWELVEDATA_SOURCE or symbol.strip().upper() in allowed
    ]


def fetch_symbols(
    url: str,
    timeout: float = DEFAULT_TIMEOUT_SECONDS,
) -> dict[str, list[str]]:
    """Consulta /symbols y devuelve los catálogos Binance y Twelve Data."""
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
        description="Obtiene los catálogos Binance y Twelve Data desde /symbols."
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
