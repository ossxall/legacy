#!/usr/bin/env python3
"""Muestra los tokens de Uniswap con mayor capitalización y volumen de 24 h."""

from __future__ import annotations

import argparse
import json
import math
import os
import sys
from pathlib import Path
from urllib.error import HTTPError, URLError
from urllib.parse import quote, urlencode
from urllib.request import Request, urlopen


API_ROOTS = {
    "demo": "https://api.coingecko.com/api/v3",
    "pro": "https://pro-api.coingecko.com/api/v3",
}
API_KEY_HEADERS = {
    "demo": "x-cg-demo-api-key",
    "pro": "x-cg-pro-api-key",
}
POOLS_PER_PAGE = 20
MAX_POOL_PAGES = 10
COIN_IDS_PER_REQUEST = 250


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


def get_uniswap_dexes(
    network: str,
    plan: str,
    api_key: str | None,
) -> list[str]:
    """Encuentra IDs de Uniswap (V2/V3/V4, etc.) en una red GeckoTerminal."""
    dex_ids: list[str] = []
    response = request_json(
        f"/onchain/networks/{quote(network, safe='')}/dexes",
        {},
        plan,
        api_key,
    )
    if not isinstance(response, dict) or not isinstance(response.get("data"), list):
        raise RuntimeError(
            f"Respuesta inesperada al listar DEXs de {network}: {response}"
        )

    for dex in response["data"]:
        if not isinstance(dex, dict):
            continue
        dex_id = str(dex.get("id") or "")
        attributes = dex.get("attributes")
        name = (
            str(attributes.get("name") or "")
            if isinstance(attributes, dict)
            else ""
        )
        if dex_id.casefold().startswith("uniswap") or name.casefold().startswith(
            "uniswap"
        ):
            if dex_id and dex_id not in dex_ids:
                dex_ids.append(dex_id)

    if not dex_ids:
        raise RuntimeError(f"CoinGecko no encontró DEXs de Uniswap en {network}.")
    return dex_ids


def get_uniswap_tokens_and_pools(
    network: str,
    dex_ids: list[str],
    pool_pages: int,
    plan: str,
    api_key: str | None,
) -> dict[str, dict[str, object]]:
    """Suma volumen por token y guarda su pool Uniswap de mayor volumen."""
    tokens: dict[str, dict[str, object]] = {}
    for dex_id in dex_ids:
        for page in range(1, pool_pages + 1):
            print(
                f"Consultando {network}/{dex_id}, página {page}/{pool_pages}...",
                file=sys.stderr,
            )
            response = request_json(
                (
                    f"/onchain/networks/{quote(network, safe='')}/dexes/"
                    f"{quote(dex_id, safe='')}/pools"
                ),
                {
                    "page": page,
                    "sort": "h24_volume_usd_desc",
                    "include": "base_token,quote_token",
                },
                plan,
                api_key,
            )
            if not isinstance(response, dict):
                raise RuntimeError(
                    f"Respuesta inesperada de pools para {network}/{dex_id}."
                )
            pools = response.get("data")
            if not isinstance(pools, list):
                raise RuntimeError(
                    f"CoinGecko no devolvió pools para {network}/{dex_id}."
                )
            if not pools:
                break

            included = response.get("included")
            token_attributes = {
                item.get("id"): item.get("attributes")
                for item in included
                if isinstance(item, dict)
                and item.get("type") == "token"
                and isinstance(item.get("attributes"), dict)
            } if isinstance(included, list) else {}

            for pool in pools:
                if not isinstance(pool, dict):
                    continue
                attributes = pool.get("attributes")
                relationships = pool.get("relationships")
                if not isinstance(attributes, dict) or not isinstance(
                    relationships, dict
                ):
                    continue
                address = str(attributes.get("address") or "")
                if not address:
                    continue
                volume_data = attributes.get("volume_usd")
                volume_24h = (
                    volume_data.get("h24") if isinstance(volume_data, dict) else None
                )
                try:
                    volume = float(volume_24h)
                except (TypeError, ValueError):
                    volume = 0.0
                if not math.isfinite(volume) or volume < 0:
                    volume = 0.0

                token_ids = set()
                for side in ("base_token", "quote_token"):
                    relation = relationships.get(side)
                    relation_data = (
                        relation.get("data") if isinstance(relation, dict) else None
                    )
                    if isinstance(relation_data, dict) and relation_data.get("id"):
                        token_ids.add(str(relation_data["id"]))

                for token_id in token_ids:
                    token = token_attributes.get(token_id)
                    coin_id = (
                        token.get("coingecko_coin_id")
                        if isinstance(token, dict)
                        else None
                    )
                    if not isinstance(coin_id, str) or not coin_id:
                        continue
                    entry = tokens.setdefault(
                        coin_id,
                        {"volume": 0.0, "pool_volume": -1.0, "pool": ""},
                    )
                    entry["volume"] = float(entry["volume"]) + volume
                    if volume > float(entry["pool_volume"]):
                        entry["pool_volume"] = volume
                        entry["pool"] = f"{network}:{address} ({dex_id})"

            if len(pools) < POOLS_PER_PAGE:
                break

    if not tokens:
        raise RuntimeError(
            f"No se encontraron tokens con ID de CoinGecko en Uniswap/{network}."
        )
    return tokens


def get_market_data(
    coin_ids: set[str],
    currency: str,
    plan: str,
    api_key: str | None,
) -> list[dict[str, object]]:
    """Obtiene la capitalización de mercado de las monedas encontradas."""
    ids = sorted(coin_ids)
    coins: list[dict[str, object]] = []
    for start in range(0, len(ids), COIN_IDS_PER_REQUEST):
        chunk = ids[start : start + COIN_IDS_PER_REQUEST]
        response = request_json(
            "/coins/markets",
            {
                "vs_currency": currency,
                "ids": ",".join(chunk),
                "order": "market_cap_desc",
                "per_page": COIN_IDS_PER_REQUEST,
                "page": 1,
                "sparkline": "false",
            },
            plan,
            api_key,
        )
        if not isinstance(response, list):
            raise RuntimeError(f"Respuesta inesperada de /coins/markets: {response}")
        coins.extend(coin for coin in response if isinstance(coin, dict))
    return coins


def get_ranked_coins(
    coins: list[dict[str, object]],
    field: str,
    top: int,
) -> list[dict[str, object]]:
    """Ordena las monedas de mayor a menor por la métrica indicada."""

    def metric(coin: dict[str, object]) -> float:
        value = coin.get(field)
        if isinstance(value, (int, float)) and math.isfinite(value):
            return float(value)
        return -1.0

    ranked = [coin for coin in coins if metric(coin) >= 0]
    return sorted(ranked, key=metric, reverse=True)[:top]


def print_ranking(
    title: str,
    coins: list[dict[str, object]],
    field: str,
    currency: str,
) -> None:
    print(f"\n{title}")
    for rank, coin in enumerate(coins, start=1):
        name = str(coin.get("name") or "")
        symbol = str(coin.get("symbol") or "").upper()
        value = coin.get(field)
        if not isinstance(value, (int, float)):
            continue
        pool = str(coin.get("uniswap_pool") or "sin pool")
        print(
            f"{rank:>2}. {name} ({symbol}) — {value:,.2f} {currency.upper()} "
            f"| pool: {pool}"
        )


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description=(
            "Rankea tokens de los pools Uniswap de mayor volumen, por "
            "capitalización y volumen de trading en 24 horas."
        ),
        epilog=(
            "Autenticación: define COINGECKO_API_KEY en .env o en el entorno. "
            "Para una clave Pro, añade --plan pro "
            "(o define COINGECKO_API_PLAN=pro). "
            "Ejemplo: COINGECKO_API_KEY=tu_clave python "
            "bin/test/coingecko_markets.py --top 20 --network eth. "
            "Obtén una clave en https://docs.coingecko.com/docs/setting-up-your-api-key"
        ),
    )
    parser.add_argument(
        "--top",
        type=int,
        default=10,
        help="cantidad de monedas por lista (default: 10)",
    )
    parser.add_argument(
        "--currency",
        default="usd",
        help=(
            "moneda para capitalización; el volumen de Uniswap se muestra en USD "
            "(default: usd)"
        ),
    )
    parser.add_argument(
        "--plan",
        choices=tuple(API_ROOTS),
        default=os.environ.get("COINGECKO_API_PLAN", "demo").lower(),
        help="plan de API: demo o pro (default: demo)",
    )
    parser.add_argument(
        "--network",
        default="eth",
        help="red de GeckoTerminal (default: eth; por ejemplo: base o arbitrum)",
    )
    parser.add_argument(
        "--pool-pages",
        type=int,
        default=5,
        help=(
            "páginas de pools por DEX; 20 pools por página, máximo 10 en Demo "
            "(default: 5)"
        ),
    )
    args = parser.parse_args()
    if args.top < 1:
        parser.error("--top debe ser al menos 1")
    if not 1 <= args.pool_pages <= MAX_POOL_PAGES:
        parser.error(f"--pool-pages debe estar entre 1 y {MAX_POOL_PAGES}")
    if not args.currency.strip():
        parser.error("--currency no puede estar vacío")
    if not args.network.strip():
        parser.error("--network no puede estar vacío")
    return args


def main() -> int:
    load_dotenv()
    args = parse_args()
    api_key = os.environ.get("COINGECKO_API_KEY")
    currency = args.currency.strip().lower()

    try:
        dex_ids = get_uniswap_dexes(
            args.network.strip().lower(),
            args.plan,
            api_key,
        )
        uniswap_tokens = get_uniswap_tokens_and_pools(
            args.network.strip().lower(),
            dex_ids,
            args.pool_pages,
            args.plan,
            api_key,
        )
        market_data = get_market_data(
            set(uniswap_tokens),
            currency=currency,
            plan=args.plan,
            api_key=api_key,
        )
    except RuntimeError as error:
        print(f"Error: {error}", file=sys.stderr)
        return 1

    for coin in market_data:
        token_data = uniswap_tokens.get(str(coin.get("id")), {})
        coin["uniswap_volume_24h_usd"] = token_data.get("volume", 0.0)
        coin["uniswap_pool"] = token_data.get("pool", "")

    by_market_cap = get_ranked_coins(market_data, "market_cap", args.top)
    by_volume = get_ranked_coins(
        market_data,
        "uniswap_volume_24h_usd",
        args.top,
    )

    print(
        f"Rankings de CoinGecko — Uniswap en {args.network.strip().lower()} "
        f"(hasta {args.pool_pages * POOLS_PER_PAGE} pools por DEX)"
    )
    print_ranking(
        "Mayor capitalización de mercado",
        by_market_cap,
        "market_cap",
        currency,
    )
    print_ranking(
        "Mayor volumen de trading en Uniswap en 24 h",
        by_volume,
        "uniswap_volume_24h_usd",
        "usd",
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
