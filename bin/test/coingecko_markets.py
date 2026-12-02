#!/usr/bin/env python3
"""Imprime los símbolos globales filtrados por capitalización y volumen de 24 h."""

from __future__ import annotations

import argparse
import json
import math
import os
import sys
from pathlib import Path
from urllib.error import HTTPError, URLError
from urllib.parse import urlencode
from urllib.request import Request, urlopen


API_ROOTS = {
    "demo": "https://api.coingecko.com/api/v3",
    "pro": "https://pro-api.coingecko.com/api/v3",
}
API_KEY_HEADERS = {
    "demo": "x-cg-demo-api-key",
    "pro": "x-cg-pro-api-key",
}
BINANCE_USDM_EXCHANGE_INFO = "https://fapi.binance.com/fapi/v1/exchangeInfo"
STABLECOIN_CATEGORY = "stablecoins"
COINS_PER_PAGE = 250


def load_dotenv() -> None:
    """Carga .env local o de la raíz, sin reemplazar variables del entorno."""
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


def request_json(
    endpoint: str,
    params: dict[str, object],
    plan: str,
    api_key: str | None,
) -> object:
    """Realiza una petición JSON a la API de CoinGecko."""
    url = f"{API_ROOTS[plan]}{endpoint}?{urlencode(params)}"
    headers = {"User-Agent": "coingecko-market-rankings/1.0"}
    if api_key:
        headers[API_KEY_HEADERS[plan]] = api_key

    request = Request(url, headers=headers)
    try:
        with urlopen(request, timeout=20) as response:
            data = json.loads(response.read().decode("utf-8"))
    except HTTPError as error:
        detail = error.read().decode("utf-8", errors="replace")
        try:
            payload = json.loads(detail)
            detail = payload.get("status", {}).get("error_message", detail)
        except (json.JSONDecodeError, AttributeError):
            pass
        raise RuntimeError(f"CoinGecko respondió HTTP {error.code}: {detail}") from error
    except (TimeoutError, URLError, OSError) as error:
        raise RuntimeError(f"No se pudo conectar con CoinGecko: {error}") from error
    except json.JSONDecodeError as error:
        raise RuntimeError("CoinGecko devolvió una respuesta JSON inválida.") from error

    return data


def get_binance_usdm_base_assets() -> set[str]:
    """Obtiene los activos base de contratos USDⓈ-M actualmente negociables."""
    request = Request(
        BINANCE_USDM_EXCHANGE_INFO,
        headers={"User-Agent": "coingecko-market-rankings/1.0"},
    )
    try:
        with urlopen(request, timeout=20) as response:
            data = json.loads(response.read().decode("utf-8"))
    except HTTPError as error:
        raise RuntimeError(
            f"Binance respondió HTTP {error.code} al consultar Futures USDⓈ-M."
        ) from error
    except (TimeoutError, URLError, OSError) as error:
        raise RuntimeError(
            f"No se pudo conectar con Binance Futures USDⓈ-M: {error}"
        ) from error
    except json.JSONDecodeError as error:
        raise RuntimeError(
            "Binance devolvió una respuesta JSON inválida para Futures USDⓈ-M."
        ) from error

    if not isinstance(data, dict) or not isinstance(data.get("symbols"), list):
        raise RuntimeError("Respuesta inesperada de Binance Futures USDⓈ-M.")

    base_assets: set[str] = set()
    for market in data["symbols"]:
        if not isinstance(market, dict) or market.get("status") != "TRADING":
            continue
        base_asset = market.get("baseAsset")
        if not isinstance(base_asset, str) or not base_asset:
            continue
        base_asset = base_asset.upper()
        base_assets.add(base_asset)
        # Binance usa contratos multiplicados para algunos activos (p. ej. 1000SHIB).
        for multiplier in ("1000000", "1000"):
            if (
                base_asset.startswith(multiplier)
                and len(base_asset) > len(multiplier)
            ):
                base_assets.add(base_asset[len(multiplier) :])
                break
    return base_assets


def get_stablecoin_ids(
    currency: str,
    plan: str,
    api_key: str | None,
) -> set[str]:
    """Obtiene todas las monedas de la categoría stablecoins de CoinGecko."""
    stablecoin_ids: set[str] = set()
    page = 1
    while True:
        print(
            f"Consultando stablecoins de CoinGecko, página {page}...",
            file=sys.stderr,
        )
        response = request_json(
            "/coins/markets",
            {
                "vs_currency": currency,
                "category": STABLECOIN_CATEGORY,
                "order": "market_cap_desc",
                "per_page": COINS_PER_PAGE,
                "page": page,
                "sparkline": "false",
            },
            plan,
            api_key,
        )
        if not isinstance(response, list):
            raise RuntimeError(
                f"Respuesta inesperada al consultar la categoría {STABLECOIN_CATEGORY}."
            )
        for coin in response:
            if isinstance(coin, dict):
                coin_id = coin.get("id")
                if isinstance(coin_id, str) and coin_id:
                    stablecoin_ids.add(coin_id)
        if len(response) < COINS_PER_PAGE:
            break
        page += 1
    if not stablecoin_ids:
        raise RuntimeError(
            "CoinGecko no devolvió monedas para la categoría stablecoins; "
            "se cancela para evitar incluir stablecoins por error."
        )
    return stablecoin_ids


def get_market_data(
    currency: str,
    order: str,
    top: int,
    plan: str,
    api_key: str | None,
    excluded_ids: set[str],
) -> list[dict[str, object]]:
    """Obtiene monedas globales por páginas, ordenadas por una métrica."""
    coins: dict[str, dict[str, object]] = {}
    page = 1
    while sum(has_market_data(coin) for coin in coins.values()) < top:
        print(
            f"Consultando mercado global ({order}), página {page}...",
            file=sys.stderr,
        )
        response = request_json(
            "/coins/markets",
            {
                "vs_currency": currency,
                "order": order,
                "per_page": COINS_PER_PAGE,
                "page": page,
                "sparkline": "false",
            },
            plan,
            api_key,
        )
        if not isinstance(response, list):
            raise RuntimeError(f"Respuesta inesperada de /coins/markets: {response}")
        if not response:
            break
        for coin in response:
            if not isinstance(coin, dict):
                continue
            coin_id = coin.get("id")
            if (
                isinstance(coin_id, str)
                and coin_id
                and coin_id not in excluded_ids
            ):
                coins[coin_id] = coin
        if len(response) < COINS_PER_PAGE:
            break
        page += 1
    return list(coins.values())


def has_market_data(coin: dict[str, object]) -> bool:
    """Excluye monedas sin capitalización o volumen de 24 h positivo."""
    for field in ("market_cap", "total_volume"):
        value = coin.get(field)
        if (
            not isinstance(value, (int, float))
            or not math.isfinite(value)
            or value <= 0
        ):
            return False
    return True


def get_ranked_coins(
    coins: list[dict[str, object]],
    top: int,
) -> list[dict[str, object]]:
    """Filtra por ambas métricas y ordena por capitalización, luego volumen."""
    ranked = [coin for coin in coins if has_market_data(coin)]
    return sorted(
        ranked,
        key=lambda coin: (float(coin["market_cap"]), float(coin["total_volume"])),
        reverse=True,
    )[:top]


def format_symbols(coins: list[dict[str, object]]) -> str:
    """Devuelve los símbolos tal como los proporciona CoinGecko, uno por línea."""
    return "\n".join(
        symbol
        for coin in coins
        if isinstance((symbol := coin.get("symbol")), str) and symbol
    )


def classify_binance_symbols(
    coins: list[dict[str, object]],
    binance_base_assets: set[str],
) -> tuple[list[str], list[str]]:
    """Separa los símbolos de CoinGecko según estén listados en Binance USDⓈ-M."""
    available: list[str] = []
    unavailable: list[str] = []
    for coin in coins:
        symbol = coin.get("symbol")
        if not isinstance(symbol, str) or not symbol:
            continue
        target = available if symbol.upper() in binance_base_assets else unavailable
        target.append(symbol)
    return available, unavailable


def format_binance_classification(
    available: list[str],
    unavailable: list[str],
) -> str:
    """Formatea ambas listas de disponibilidad, conservando el símbolo de CoinGecko."""

    def format_list(symbols: list[str]) -> str:
        return "\n".join(symbols) or "(ninguno)"

    return (
        "Están en Binance Futures USDⓈ-M:\n"
        f"{format_list(available)}"
        "\n\nNo están en Binance Futures USDⓈ-M:\n"
        f"{format_list(unavailable)}"
    )


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description=(
            "Devuelve símbolos globales filtrados por capitalización y volumen "
            "de trading en 24 horas, excluyendo stablecoins."
        ),
        epilog=(
            "Autenticación: define COINGECKO_API_KEY en .env o en el entorno. "
            "Para una clave Pro, añade --plan pro "
            "(o define COINGECKO_API_PLAN=pro). "
            "Ejemplo: COINGECKO_API_KEY=tu_clave python "
            "bin/test/coingecko_markets.py --top 20. "
            "Obtén una clave en https://docs.coingecko.com/docs/setting-up-your-api-key"
        ),
    )
    parser.add_argument(
        "--top",
        type=int,
        default=10,
        help="cantidad máxima de símbolos a devolver (default: 10)",
    )
    parser.add_argument(
        "--currency",
        default="usd",
        help="moneda para capitalización y volumen de 24 h (default: usd)",
    )
    parser.add_argument(
        "--plan",
        choices=tuple(API_ROOTS),
        default=os.environ.get("COINGECKO_API_PLAN", "demo").lower(),
        help="plan de API: demo o pro (default: demo)",
    )
    parser.add_argument(
        "--binance-usdm",
        action="store_true",
        help="separa los símbolos según estén listados en Binance Futures USDⓈ-M",
    )
    args = parser.parse_args()
    if args.top < 1:
        parser.error("--top debe ser al menos 1")
    if not args.currency.strip():
        parser.error("--currency no puede estar vacío")
    return args


def main() -> int:
    load_dotenv()
    args = parse_args()
    api_key = os.environ.get("COINGECKO_API_KEY")
    currency = args.currency.strip().lower()

    try:
        stablecoin_ids = get_stablecoin_ids(
            currency=currency,
            plan=args.plan,
            api_key=api_key,
        )
        market_data = get_market_data(
            currency=currency,
            order="market_cap_desc",
            top=args.top,
            plan=args.plan,
            api_key=api_key,
            excluded_ids=stablecoin_ids,
        )
    except RuntimeError as error:
        print(f"Error: {error}", file=sys.stderr)
        return 1

    ranked_coins = get_ranked_coins(market_data, args.top)
    if args.binance_usdm:
        try:
            binance_base_assets = get_binance_usdm_base_assets()
        except RuntimeError as error:
            print(f"Error: {error}", file=sys.stderr)
            return 1
        available, unavailable = classify_binance_symbols(
            ranked_coins,
            binance_base_assets,
        )
        print(format_binance_classification(available, unavailable))
    else:
        symbols = format_symbols(ranked_coins)
        if symbols:
            print(symbols)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
