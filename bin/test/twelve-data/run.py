#!/usr/bin/env python3
"""Poll Twelve Data for 1-minute OHLCV candles on a fixed interval."""

import argparse
import json
import logging
import os
import sys
import time
from datetime import datetime, timezone
from pathlib import Path
from urllib.error import HTTPError, URLError
from urllib.parse import urlencode
from urllib.request import Request, urlopen

API_URL = "https://api.twelvedata.com/time_series"
INTERVAL = "1min"
OUTPUT_SIZE = 1000
POLL_INTERVAL_SECONDS = 5
REQUEST_TIMEOUT_SECONDS = 30
DEFAULT_CURRENCY_PAIRS = "AUD/USD,NZD/USD"

logger = logging.getLogger("twelve_data")


def parse_symbols(values):
    """Support both separate symbols and comma-separated symbol arguments."""
    symbols = []
    for value in values:
        symbols.extend(part.strip() for part in value.split(",") if part.strip())
    if not symbols:
        raise argparse.ArgumentTypeError("debes proporcionar al menos un símbolo")
    return symbols


def load_dotenv():
    """Load local or project-root .env values without overriding the shell."""
    script_dir = Path(__file__).resolve().parent
    env_paths = (script_dir / ".env", script_dir.parents[1] / ".env")
    for env_path in env_paths:
        if not env_path.is_file():
            continue
        for line in env_path.read_text(encoding="utf-8").splitlines():
            line = line.strip()
            if not line or line.startswith("#"):
                continue
            if line.startswith("export "):
                line = line[7:].lstrip()
            name, separator, value = line.partition("=")
            name = name.strip()
            if not separator or not name:
                continue

            value = value.strip()
            if value.startswith(("\"", "'")):
                quote = value[0]
                closing_quote = value.find(quote, 1)
                value = value[1:closing_quote] if closing_quote > 0 else value[1:]
            else:
                value = value.split("#", 1)[0].strip()
            if value:
                os.environ.setdefault(name, value)


def load_api_key():
    """Return the Twelve Data key after loading .env configuration."""
    return os.getenv("TWELVE_DATA_API_KEY")


def fetch_ohlcv(symbol, api_key):
    """Fetch up to 1000 1-minute candles and keep only OHLCV fields."""
    query = urlencode(
        {
            "symbol": symbol,
            "interval": INTERVAL,
            "outputsize": OUTPUT_SIZE,
            "apikey": api_key,
        }
    )
    request = Request(
        f"{API_URL}?{query}",
        headers={"User-Agent": "microstructure-twelve-data/1.0"},
    )

    try:
        with urlopen(request, timeout=REQUEST_TIMEOUT_SECONDS) as response:
            payload = json.loads(response.read().decode("utf-8"))
    except HTTPError as exc:
        raise RuntimeError(f"respuesta HTTP {exc.code}") from None
    except URLError as exc:
        raise RuntimeError(f"error de conexión: {exc.reason}") from None
    except (TimeoutError, json.JSONDecodeError, UnicodeDecodeError) as exc:
        raise RuntimeError(f"respuesta inválida: {exc}") from None

    if not isinstance(payload, dict):
        raise RuntimeError("la respuesta no es un objeto JSON")
    if payload.get("status") == "error":
        message = payload.get("message", "error devuelto por Twelve Data")
        raise RuntimeError(message)

    values = payload.get("values")
    if not isinstance(values, list):
        raise RuntimeError("la respuesta no contiene una lista de velas")
    if any(not isinstance(candle, dict) for candle in values):
        raise RuntimeError("la respuesta contiene una vela con formato inválido")

    candles = [
        {
            "datetime": candle.get("datetime"),
            "open": candle.get("open"),
            "high": candle.get("high"),
            "low": candle.get("low"),
            "close": candle.get("close"),
            "volume": candle.get("volume"),
        }
        for candle in values
    ]
    return {
        "symbol": symbol,
        "interval": INTERVAL,
        "fetched_at": datetime.now(timezone.utc).isoformat(),
        "candles": candles,
    }


def poll_symbols(symbols, api_key):
    """Fetch each symbol once, continuing if an individual query fails."""
    for symbol in symbols:
        try:
            result = fetch_ohlcv(symbol, api_key)
        except RuntimeError as exc:
            logger.error("%s: %s", symbol, exc)
            continue
        print(json.dumps(result, ensure_ascii=False), flush=True)


def main(argv=None):
    parser = argparse.ArgumentParser(
        description=(
            "Consulta OHLCV de 1m (hasta 1000 velas) en Twelve Data "
            "cada cinco segundos."
        )
    )
    parser.add_argument(
        "symbols",
        nargs="*",
        metavar="SYMBOL",
        help=(
            "símbolos opcionales; si se omiten, se leen de CURRENCY_PAIRS "
            "(o de SYMBOL/TWELVE_DATA_SYMBOLS) en .env"
        ),
    )
    parser.add_argument(
        "--once",
        action="store_true",
        help="ejecutar una consulta y salir, sin repetir",
    )
    args = parser.parse_args(argv)
    load_dotenv()

    symbol_values = args.symbols or [
        os.getenv("CURRENCY_PAIRS")
        or os.getenv("TWELVE_DATA_SYMBOLS")
        or os.getenv("SYMBOL")
        or DEFAULT_CURRENCY_PAIRS
    ]
    try:
        symbols = parse_symbols(symbol_values)
    except argparse.ArgumentTypeError as exc:
        parser.error(
            f"{exc}; define CURRENCY_PAIRS en el .env, por ejemplo "
            f"{DEFAULT_CURRENCY_PAIRS}"
        )

    api_key = load_api_key()
    if not api_key:
        parser.error(
            "define TWELVE_DATA_API_KEY en el .env del proyecto "
            "o como variable de entorno"
        )

    logging.basicConfig(
        level=logging.INFO,
        format="%(asctime)s %(levelname)s %(message)s",
        stream=sys.stderr,
    )

    if args.once:
        poll_symbols(symbols, api_key)
        return 0

    next_run = time.monotonic()
    while True:
        poll_symbols(symbols, api_key)
        next_run += POLL_INTERVAL_SECONDS
        delay = next_run - time.monotonic()
        if delay > 0:
            time.sleep(delay)
        else:
            # Skip missed slots instead of launching catch-up requests in a burst.
            missed_slots = int(-delay // POLL_INTERVAL_SECONDS) + 1
            next_run += missed_slots * POLL_INTERVAL_SECONDS
            logger.warning(
                "Se omitieron %d intervalo(s) por consultas lentas",
                missed_slots,
            )


if __name__ == "__main__":
    raise SystemExit(main())
