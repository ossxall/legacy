#!/usr/bin/env python3
"""Lista pools de Uniswap por liquidez y volumen de trading en 24 horas."""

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
MAX_PAGES = 10


def load_dotenv() -> None:
    """Carga COINGECKO_API_KEY desde .env local o de la raíz."""
    script_dir = Path(__file__).resolve().parent
    for env_path in (script_dir / ".env", script_dir.parents[1] / ".env"):
        if not env_path.is_file():
            continue
        for line in env_path.read_text(encoding="utf-8").splitlines():
            line = line.strip()
            if not line or line.startswith("#"):
                continue
            if line.startswith("export "):
                line = line[7:].lstrip()
            name, separator, value = line.partition("=")
            if not separator or name.strip() != "COINGECKO_API_KEY":
                continue
            value = value.strip()
            if value.startswith(("\"", "'")):
                quote_char = value[0]
                closing_quote = value.find(quote_char, 1)
                value = value[1:closing_quote] if closing_quote > 0 else value[1:]
            else:
                value = value.split("#", 1)[0].strip()
            if value:
                os.environ.setdefault("COINGECKO_API_KEY", value)


def request_json(
    endpoint: str,
    params: dict[str, object],
    plan: str,
    api_key: str | None,
) -> object:
    """Realiza una petición a la API de CoinGecko."""
    url = f"{API_ROOTS[plan]}{endpoint}?{urlencode(params)}"
    headers = {"User-Agent": "coingecko-uniswap-pools/1.0"}
    if api_key:
        headers[API_KEY_HEADERS[plan]] = api_key

    try:
        with urlopen(Request(url, headers=headers), timeout=20) as response:
            return json.loads(response.read().decode("utf-8"))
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


def get_uniswap_dexes(
    network: str,
    plan: str,
    api_key: str | None,
) -> list[dict[str, str]]:
    """Obtiene las versiones de Uniswap disponibles en la red."""
    response = request_json(
        f"/onchain/networks/{quote(network, safe='')}/dexes",
        {},
        plan,
        api_key,
    )
    if not isinstance(response, dict) or not isinstance(response.get("data"), list):
        raise RuntimeError(f"Respuesta inesperada al listar DEXs de {network}.")

    dexes = []
    for dex in response["data"]:
        if not isinstance(dex, dict):
            continue
        dex_id = str(dex.get("id") or "")
        attributes = dex.get("attributes")
        name = (
            str(attributes.get("name") or "")
            if isinstance(attributes, dict)
            else dex_id
        )
        if dex_id.casefold().startswith("uniswap") or name.casefold().startswith(
            "uniswap"
        ):
            dexes.append({"id": dex_id, "name": name})

    if not dexes:
        raise RuntimeError(f"No se encontraron DEXs de Uniswap en {network}.")
    return dexes


def as_number(value: object) -> float:
    try:
        number = float(value)
    except (TypeError, ValueError):
        return 0.0
    return number if math.isfinite(number) and number >= 0 else 0.0


def get_pools(
    network: str,
    dexes: list[dict[str, str]],
    pages: int,
    plan: str,
    api_key: str | None,
) -> list[dict[str, object]]:
    """Recorre las páginas configuradas y recopila los pools de Uniswap."""
    pools_by_address: dict[tuple[str, str], dict[str, object]] = {}

    for dex in dexes:
        dex_id = dex["id"]
        for page in range(1, pages + 1):
            print(
                f"Consultando {network}/{dex_id}, página {page}/{pages}...",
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
            if not isinstance(response, dict) or not isinstance(
                response.get("data"), list
            ):
                raise RuntimeError(f"Respuesta inesperada de pools para {dex_id}.")
            page_pools = response["data"]
            if not page_pools:
                break

            included = response.get("included")
            tokens = {
                item.get("id"): item.get("attributes")
                for item in included
                if isinstance(item, dict)
                and item.get("type") == "token"
                and isinstance(item.get("attributes"), dict)
            } if isinstance(included, list) else {}

            for pool in page_pools:
                if not isinstance(pool, dict):
                    continue
                attributes = pool.get("attributes")
                relationships = pool.get("relationships")
                if not isinstance(attributes, dict):
                    continue
                address = str(attributes.get("address") or "")
                if not address:
                    continue

                symbols = []
                if isinstance(relationships, dict):
                    for side in ("base_token", "quote_token"):
                        relation = relationships.get(side)
                        relation_data = (
                            relation.get("data") if isinstance(relation, dict) else None
                        )
                        token = (
                            tokens.get(relation_data.get("id"))
                            if isinstance(relation_data, dict)
                            else None
                        )
                        if isinstance(token, dict):
                            symbol = str(token.get("symbol") or "")
                            if symbol and symbol not in symbols:
                                symbols.append(symbol)

                volume_data = attributes.get("volume_usd")
                volume_24h = (
                    volume_data.get("h24") if isinstance(volume_data, dict) else None
                )
                pool_name = str(attributes.get("name") or "")
                pools_by_address[(dex_id, address)] = {
                    "network": network,
                    "dex": dex["name"],
                    "dex_id": dex_id,
                    "address": address,
                    "symbols": "/".join(symbols) or pool_name or "par sin símbolo",
                    "name": pool_name,
                    "liquidity": as_number(attributes.get("reserve_in_usd")),
                    "volume_24h": as_number(volume_24h),
                }

            if len(page_pools) < POOLS_PER_PAGE:
                break

    if not pools_by_address:
        raise RuntimeError(f"No se encontraron pools de Uniswap en {network}.")
    return list(pools_by_address.values())


def print_ranking(
    title: str,
    pools: list[dict[str, object]],
    metric: str,
    top: int,
) -> None:
    print(f"\n{title}")
    for rank, pool in enumerate(
        sorted(pools, key=lambda item: as_number(item.get(metric)), reverse=True)[
            :top
        ],
        start=1,
    ):
        value = as_number(pool.get(metric))
        address = str(pool.get("address") or "")
        print(
            f"{rank:>2}. {pool['symbols']} ({pool['dex']}) "
            f"— ${value:,.2f} USD | pool: {pool['network']}:{address}"
        )


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description=(
            "Obtiene pools y símbolos de Uniswap, ordenados por liquidez "
            "y volumen de las últimas 24 horas."
        ),
        epilog=(
            "Ejemplo: python bin/test/uniswap_pools.py --network eth --pages 5. "
            "Configura COINGECKO_API_KEY en .env o en el entorno. "
            "Consulta https://docs.coingecko.com/docs/setting-up-your-api-key"
        ),
    )
    parser.add_argument(
        "--network",
        default="eth",
        help="red de GeckoTerminal (default: eth; también base, arbitrum, etc.)",
    )
    parser.add_argument(
        "--pages",
        type=int,
        default=5,
        help="páginas a leer por DEX; hasta 20 pools por página, máximo 10 (default: 5)",
    )
    parser.add_argument(
        "--top",
        type=int,
        default=20,
        help="cantidad de pools por ranking (default: 20)",
    )
    parser.add_argument(
        "--plan",
        choices=tuple(API_ROOTS),
        default=os.environ.get("COINGECKO_API_PLAN", "demo").lower(),
        help="plan de API: demo o pro (default: demo)",
    )
    args = parser.parse_args()
    if not args.network.strip():
        parser.error("--network no puede estar vacío")
    if not 1 <= args.pages <= MAX_PAGES:
        parser.error(f"--pages debe estar entre 1 y {MAX_PAGES}")
    if args.top < 1:
        parser.error("--top debe ser al menos 1")
    return args


def main() -> int:
    load_dotenv()
    args = parse_args()
    network = args.network.strip().lower()
    api_key = os.environ.get("COINGECKO_API_KEY")

    try:
        dexes = get_uniswap_dexes(network, args.plan, api_key)
        pools = get_pools(network, dexes, args.pages, args.plan, api_key)
    except RuntimeError as error:
        print(f"Error: {error}", file=sys.stderr)
        return 1

    print(
        f"Pools de Uniswap en {network} "
        f"(hasta {args.pages * POOLS_PER_PAGE} pools por DEX)"
    )
    print_ranking("Mayor liquidez", pools, "liquidity", args.top)
    print_ranking("Mayor volumen en 24 h", pools, "volume_24h", args.top)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
