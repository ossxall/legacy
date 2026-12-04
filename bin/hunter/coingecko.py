#!/usr/bin/env python3
"""Ordena símbolos de Binance según el ranking de capitalización de CoinGecko."""

from __future__ import annotations

import json
import math
import re
import sys
from collections.abc import Mapping, Sequence
from urllib.error import HTTPError, URLError
from urllib.parse import urlencode
from urllib.request import Request, urlopen


URL = "https://api.coingecko.com/api/v3/coins/markets"
PARAMS = {
    "vs_currency": "usd",
    "order": "market_cap_desc",
    "per_page": 100,
    "page": 1,
}
DEFAULT_TIMEOUT_SECONDS = 30

# Los símbolos recibidos por Hunter son pares concatenados, por ejemplo BTCUSDT.
# Se ordenan por el activo base; se eliminan primero las cotizaciones más largas.
QUOTE_ASSETS = (
    "USDT",
    "USDC",
    "BUSD",
    "FDUSD",
    "TUSD",
    "USDP",
    "BIDR",
    "IDRT",
    "BVND",
    "BKRW",
    "USDS",
    "DAI",
    "VAI",
    "BTC",
    "ETH",
    "BNB",
    "EUR",
    "TRY",
    "BRL",
    "GBP",
    "AUD",
    "RUB",
    "UAH",
    "NGN",
    "ZAR",
    "PLN",
    "RON",
    "ARS",
    "JPY",
    "MXN",
    "COP",
    "PEN",
    "CLP",
    "USD",
)
_DELIVERY_SUFFIX = re.compile(r"_\d{6,8}$")


def fetch_markets(timeout: float = DEFAULT_TIMEOUT_SECONDS) -> list[dict]:
    """Descarga los 100 mercados con mayor capitalización de CoinGecko."""
    request = Request(
        f"{URL}?{urlencode(PARAMS)}",
        headers={
            "Accept": "application/json",
            "User-Agent": "hunter-coingecko/1.0",
        },
    )
    try:
        with urlopen(request, timeout=timeout) as response:
            payload = json.loads(response.read().decode("utf-8"))
    except HTTPError as error:
        raise RuntimeError(f"CoinGecko respondió HTTP {error.code}") from None
    except URLError as error:
        raise RuntimeError(
            f"no se pudo conectar con CoinGecko: {error.reason}"
        ) from None
    except TimeoutError:
        raise RuntimeError("se agotó el tiempo de espera de CoinGecko") from None
    except OSError as error:
        raise RuntimeError(f"no se pudo conectar con CoinGecko: {error}") from None
    except (json.JSONDecodeError, UnicodeDecodeError) as error:
        raise RuntimeError(f"respuesta inválida de CoinGecko: {error}") from None

    if not isinstance(payload, list) or any(
        not isinstance(market, dict) for market in payload
    ):
        raise RuntimeError("CoinGecko no devolvió una lista válida de mercados")
    return payload


def base_asset(symbol: str) -> str:
    """Obtiene el activo base de un símbolo de Binance, como BTC de BTCUSDT."""
    normalized = _DELIVERY_SUFFIX.sub("", symbol.strip().upper())
    for quote_asset in sorted(QUOTE_ASSETS, key=len, reverse=True):
        if normalized.endswith(quote_asset) and len(normalized) > len(quote_asset):
            return normalized[: -len(quote_asset)]
    return normalized


def _market_ranks(markets: Sequence[Mapping[str, object]]) -> dict[str, int]:
    ranks: dict[str, int] = {}
    for index, market in enumerate(markets, start=1):
        symbol = market.get("symbol")
        if not isinstance(symbol, str) or not symbol.strip():
            continue
        rank = market.get("market_cap_rank")
        try:
            numeric_rank = int(rank) if rank is not None else index
        except (TypeError, ValueError, OverflowError):
            numeric_rank = index
        if numeric_rank <= 0:
            numeric_rank = index
        normalized = symbol.strip().upper()
        ranks[normalized] = min(ranks.get(normalized, numeric_rank), numeric_rank)
    return ranks


def rank_entries(
    entries: Sequence[tuple[str, str]],
    markets: Sequence[Mapping[str, object]] | None = None,
    timeout: float = DEFAULT_TIMEOUT_SECONDS,
) -> list[tuple[str, str]]:
    """Ordena primero los activos del top 100; conserva todos los demás al final."""
    if markets is None:
        markets = fetch_markets(timeout=timeout)
    ranks = _market_ranks(markets)

    indexed_entries = list(enumerate(entries))
    for _, (_, symbol) in indexed_entries:
        if not isinstance(symbol, str) or not symbol.strip():
            raise ValueError("el catálogo contiene un símbolo no válido")

    return [
        entry
        for _, entry in sorted(
            indexed_entries,
            key=lambda indexed_entry: (
                ranks.get(base_asset(indexed_entry[1][1]), math.inf),
                indexed_entry[0],
            ),
        )
    ]


def main() -> int:
    try:
        markets = fetch_markets()
    except RuntimeError as error:
        print(f"error: {error}", file=sys.stderr)
        return 1

    for position, market in enumerate(markets, start=1):
        name = market.get("name") or "Desconocido"
        symbol = market.get("symbol")
        if not isinstance(symbol, str):
            continue
        market_cap = market.get("market_cap")
        try:
            market_cap_value = float(market_cap or 0)
        except (TypeError, ValueError, OverflowError):
            market_cap_value = 0
        if not math.isfinite(market_cap_value):
            market_cap_value = 0
        print(
            f"{position:>3}. {name} ({symbol.upper()}) "
            f"- ${market_cap_value:,.0f}"
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
