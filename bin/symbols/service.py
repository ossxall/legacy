#!/usr/bin/env python3
"""Actualiza en SQLite rankings de símbolos de Binance USDⓈ-M y CoinGecko."""

from __future__ import annotations

import argparse
from contextlib import closing
from dataclasses import dataclass
from datetime import datetime, timezone
from email.utils import parsedate_to_datetime
import json
import logging
import math
import os
from pathlib import Path
import sqlite3
import sys
import time
from typing import Protocol
from urllib.error import HTTPError, URLError
from urllib.parse import urlencode
from urllib.request import Request, urlopen


BINANCE_EXCHANGE_INFO_URL = "https://fapi.binance.com/fapi/v1/exchangeInfo"
COINGECKO_API_ROOTS = {
    "demo": "https://api.coingecko.com/api/v3",
    "pro": "https://pro-api.coingecko.com/api/v3",
}
COINGECKO_API_KEY_HEADERS = {
    "demo": "x-cg-demo-api-key",
    "pro": "x-cg-pro-api-key",
}
COINS_PER_PAGE = 250
MAX_PAGES = 1_000
MAX_RETRIES = 5
DEFAULT_TOP_N = 1_000
DEFAULT_REFRESH_INTERVAL_SECONDS = 7 * 24 * 60 * 60
DEFAULT_RETRY_INTERVAL_SECONDS = 5 * 60
DEFAULT_REQUEST_DELAY_SECONDS = 2.1

logger = logging.getLogger("symbols")


@dataclass(frozen=True)
class SymbolRecord:
    rank: int
    symbol: str
    market_cap: float
    provider_id: str
    network: str | None = None
    pool_address: str | None = None
    source_data: dict[str, object] | None = None


@dataclass(frozen=True)
class Settings:
    top_n: int
    refresh_interval_seconds: float
    retry_interval_seconds: float
    request_delay_seconds: float
    database_path: Path
    sources: tuple[str, ...]
    coingecko_api_key: str
    coingecko_plan: str
    vs_currency: str


class MarketDataClient(Protocol):
    def get_binance_exchange_info(self) -> object: ...

    def get_coingecko_markets_page(self, page: int, vs_currency: str) -> object: ...

    def get_coingecko_coin_list(self) -> object: ...

    def get_coingecko_pools(self, query: str) -> object: ...


def load_dotenv() -> None:
    """Carga el .env local o el de la raíz, sin reemplazar el entorno."""
    script_dir = Path(__file__).resolve().parent
    env_paths = [script_dir / ".env"]
    if len(script_dir.parents) > 1:
        env_paths.append(script_dir.parents[1] / ".env")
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


def parse_sources(value: str) -> tuple[str, ...]:
    sources = tuple(
        dict.fromkeys(part.strip().lower() for part in value.split(",") if part.strip())
    )
    invalid = sorted(set(sources) - {"binance", "coingecko"})
    if invalid:
        raise argparse.ArgumentTypeError(
            f"fuente(s) no válida(s): {', '.join(invalid)}; usa binance y/o coingecko"
        )
    if not sources:
        raise argparse.ArgumentTypeError("debes indicar al menos una fuente")
    return sources


def positive_int(value: str) -> int:
    try:
        parsed = int(value)
    except ValueError as error:
        raise argparse.ArgumentTypeError("debe ser un entero") from error
    if parsed < 1:
        raise argparse.ArgumentTypeError("debe ser al menos 1")
    return parsed


def positive_float(value: str) -> float:
    try:
        parsed = float(value)
    except ValueError as error:
        raise argparse.ArgumentTypeError("debe ser un número") from error
    if not math.isfinite(parsed) or parsed <= 0:
        raise argparse.ArgumentTypeError("debe ser un número mayor que 0")
    return parsed


def nonnegative_float(value: str) -> float:
    try:
        parsed = float(value)
    except ValueError as error:
        raise argparse.ArgumentTypeError("debe ser un número") from error
    if not math.isfinite(parsed) or parsed < 0:
        raise argparse.ArgumentTypeError("debe ser un número mayor o igual a 0")
    return parsed


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    default_db = Path(__file__).resolve().parent / "data" / "symbols.db"
    parser = argparse.ArgumentParser(
        description=(
            "Actualiza rankings por capitalización de mercado de CoinGecko y "
            "Binance Futures USDⓈ-M en SQLite."
        )
    )
    parser.add_argument(
        "--top",
        type=positive_int,
        default=os.getenv("SYMBOLS_TOP_N", str(DEFAULT_TOP_N)),
        help=f"cantidad máxima por fuente (default: {DEFAULT_TOP_N})",
    )
    parser.add_argument(
        "--interval",
        type=positive_float,
        default=os.getenv(
            "SYMBOLS_REFRESH_INTERVAL_SECONDS",
            str(DEFAULT_REFRESH_INTERVAL_SECONDS),
        ),
        help="segundos entre actualizaciones exitosas (default: una semana)",
    )
    parser.add_argument(
        "--retry-interval",
        type=positive_float,
        default=os.getenv(
            "SYMBOLS_RETRY_INTERVAL_SECONDS",
            str(DEFAULT_RETRY_INTERVAL_SECONDS),
        ),
        help="segundos para reintentar una actualización fallida (default: 300)",
    )
    parser.add_argument(
        "--request-delay",
        type=nonnegative_float,
        default=os.getenv(
            "COINGECKO_REQUEST_DELAY_SECONDS",
            str(DEFAULT_REQUEST_DELAY_SECONDS),
        ),
        help="pausa mínima entre peticiones a CoinGecko (default: 2.1 segundos)",
    )
    parser.add_argument(
        "--db",
        type=Path,
        default=os.getenv("SYMBOLS_DB_PATH", str(default_db)),
        help=f"ruta de SQLite (default: {default_db})",
    )
    parser.add_argument(
        "--sources",
        type=parse_sources,
        default=os.getenv("SYMBOLS_SOURCES", "binance,coingecko"),
        help="fuentes separadas por coma (default: binance,coingecko)",
    )
    parser.add_argument(
        "--coingecko-plan",
        choices=tuple(COINGECKO_API_ROOTS),
        default=os.getenv("COINGECKO_API_PLAN", "demo").lower(),
        help="plan de CoinGecko (default: demo)",
    )
    parser.add_argument(
        "--currency",
        default=os.getenv("COINGECKO_VS_CURRENCY", "usd"),
        help="moneda usada para el ranking de CoinGecko (default: usd)",
    )
    parser.add_argument(
        "--once",
        action="store_true",
        help="actualizar una vez y salir, sin iniciar el ciclo periódico",
    )
    parser.add_argument(
        "--list",
        metavar="SOURCE",
        choices=("binance", "coingecko"),
        help="imprimir los símbolos guardados para la fuente y salir",
    )
    args = parser.parse_args(argv)
    if args.coingecko_plan not in COINGECKO_API_ROOTS:
        parser.error("--coingecko-plan debe ser demo o pro")
    if not args.currency.strip():
        parser.error("--currency no puede estar vacío")
    args.currency = args.currency.strip().lower()
    return args


def retry_after_seconds(value: str | None) -> float | None:
    if not value:
        return None
    try:
        return max(0.0, float(value))
    except ValueError:
        try:
            retry_at = parsedate_to_datetime(value)
            if retry_at.tzinfo is None:
                retry_at = retry_at.replace(tzinfo=timezone.utc)
            return max(0.0, (retry_at - datetime.now(timezone.utc)).total_seconds())
        except (TypeError, ValueError, OverflowError):
            return None


class RateLimiter:
    """Mantiene un intervalo mínimo entre peticiones HTTP consecutivas."""

    def __init__(self, minimum_delay_seconds: float) -> None:
        self.minimum_delay_seconds = minimum_delay_seconds
        self.last_request_at: float | None = None

    def wait(self) -> None:
        now = time.monotonic()
        if self.last_request_at is not None:
            delay = self.minimum_delay_seconds - (now - self.last_request_at)
            if delay > 0:
                time.sleep(delay)
        self.last_request_at = time.monotonic()


class ApiClient:
    def __init__(
        self,
        api_key: str,
        plan: str,
        request_delay_seconds: float,
    ) -> None:
        self.api_key = api_key
        self.plan = plan
        self.rate_limiter = RateLimiter(request_delay_seconds)

    def _get_json(self, url: str, headers: dict[str, str] | None = None) -> object:
        request_headers = {"User-Agent": "legacy-symbols-service/1.0"}
        if headers:
            request_headers.update(headers)
        request = Request(url, headers=request_headers)

        for attempt in range(MAX_RETRIES):
            self.rate_limiter.wait()
            try:
                with urlopen(request, timeout=30) as response:
                    return json.loads(response.read().decode("utf-8"))
            except HTTPError as error:
                body = error.read().decode("utf-8", errors="replace")
                if error.code in (418, 429, 500, 502, 503, 504) and attempt < MAX_RETRIES - 1:
                    headers = error.headers or {}
                    wait = retry_after_seconds(headers.get("Retry-After"))
                    if wait is None:
                        wait = min(60.0, 2.0**attempt)
                    logger.warning(
                        "HTTP %s; reintento %d/%d en %.1f s",
                        error.code,
                        attempt + 1,
                        MAX_RETRIES - 1,
                        wait,
                    )
                    time.sleep(wait)
                    continue
                detail = body
                try:
                    payload = json.loads(body)
                    status = payload.get("status", {}) if isinstance(payload, dict) else {}
                    detail = status.get("error_message", body)
                except json.JSONDecodeError:
                    pass
                raise RuntimeError(f"respuesta HTTP {error.code}: {detail}") from None
            except (TimeoutError, URLError, OSError) as error:
                if attempt < MAX_RETRIES - 1:
                    wait = min(60.0, 2.0**attempt)
                    logger.warning(
                        "Error de conexión (%s); reintento %d/%d en %.1f s",
                        error,
                        attempt + 1,
                        MAX_RETRIES - 1,
                        wait,
                    )
                    time.sleep(wait)
                    continue
                raise RuntimeError(f"error de conexión: {error}") from None
            except (json.JSONDecodeError, UnicodeDecodeError) as error:
                raise RuntimeError(f"respuesta JSON inválida: {error}") from None

        raise RuntimeError("se agotaron los reintentos de la API")

    def get_binance_exchange_info(self) -> object:
        return self._get_json(BINANCE_EXCHANGE_INFO_URL)

    def get_coingecko_markets_page(self, page: int, vs_currency: str) -> object:
        params = urlencode(
            {
                "vs_currency": vs_currency,
                "order": "market_cap_desc",
                "per_page": COINS_PER_PAGE,
                "page": page,
                "sparkline": "false",
            }
        )
        api_key_header = COINGECKO_API_KEY_HEADERS[self.plan]
        return self._get_json(
            f"{COINGECKO_API_ROOTS[self.plan]}/coins/markets?{params}",
            {api_key_header: self.api_key},
        )

    def get_coingecko_coin_list(self) -> object:
        api_key_header = COINGECKO_API_KEY_HEADERS[self.plan]
        return self._get_json(
            f"{COINGECKO_API_ROOTS[self.plan]}/coins/list",
            {api_key_header: self.api_key},
        )

    def get_coingecko_pools(self, query: str) -> object:
        params = urlencode(
            {
                "query": query,
                "include": "base_token,quote_token",
            }
        )
        api_key_header = COINGECKO_API_KEY_HEADERS[self.plan]
        return self._get_json(
            f"{COINGECKO_API_ROOTS[self.plan]}/onchain/search/pools?{params}",
            {api_key_header: self.api_key},
        )


def finite_market_cap(coin: dict[str, object]) -> float | None:
    value = coin.get("market_cap")
    if (
        isinstance(value, bool)
        or not isinstance(value, (int, float))
        or not math.isfinite(value)
        or value <= 0
    ):
        return None
    return float(value)


def finite_number(value: object) -> float:
    if isinstance(value, bool):
        return 0.0
    try:
        parsed = float(value)  # CoinGecko Onchain returns numeric attributes as strings.
    except (TypeError, ValueError):
        return 0.0
    return parsed if math.isfinite(parsed) and parsed > 0 else 0.0


def pool_for_coin(response: object, provider_id: str) -> tuple[str, str] | None:
    """Find the most liquid returned pool that belongs to this exact CoinGecko coin."""
    if not isinstance(response, dict) or not isinstance(response.get("data"), list):
        raise RuntimeError("respuesta inesperada de CoinGecko Onchain al buscar pools")

    included = response.get("included")
    tokens_by_id: dict[str, dict[str, object]] = {}
    if isinstance(included, list):
        for item in included:
            if (
                isinstance(item, dict)
                and item.get("type") == "token"
                and isinstance(item.get("id"), str)
                and isinstance(item.get("attributes"), dict)
            ):
                tokens_by_id[item["id"]] = item["attributes"]

    matching_token_ids = {
        token_id
        for token_id, token_attributes in tokens_by_id.items()
        if token_attributes.get("coingecko_coin_id") == provider_id
    }
    if not matching_token_ids:
        return None

    candidates: list[tuple[float, float, str, str]] = []
    for pool in response["data"]:
        if not isinstance(pool, dict) or pool.get("type") != "pool":
            continue
        attributes = pool.get("attributes")
        relationships = pool.get("relationships")
        if not isinstance(attributes, dict) or not isinstance(relationships, dict):
            continue

        address = attributes.get("address")
        pool_id = pool.get("id")
        if not isinstance(address, str) or not address or not isinstance(pool_id, str):
            continue

        is_coin_in_pool = False
        for side in ("base_token", "quote_token"):
            relation = relationships.get(side)
            relation_data = relation.get("data") if isinstance(relation, dict) else None
            if (
                isinstance(relation_data, dict)
                and relation_data.get("id") in matching_token_ids
            ):
                is_coin_in_pool = True
                break
        if not is_coin_in_pool:
            continue

        network = None
        network_relation = relationships.get("network")
        network_data = (
            network_relation.get("data")
            if isinstance(network_relation, dict)
            else None
        )
        if isinstance(network_data, dict) and isinstance(network_data.get("id"), str):
            network = network_data["id"]
        if not network:
            # Pool resource IDs use "<network>_<pool address>"; retain network IDs
            # that themselves contain underscores by removing the known address suffix.
            suffix = f"_{address}"
            if pool_id.casefold().endswith(suffix.casefold()):
                network = pool_id[: -len(suffix)]
        if not network:
            continue

        volume = attributes.get("volume_usd")
        volume_24h = volume.get("h24") if isinstance(volume, dict) else None
        candidates.append(
            (
                finite_number(attributes.get("reserve_in_usd")),
                finite_number(volume_24h),
                network,
                address,
            )
        )

    if not candidates:
        return None
    _, _, network, address = max(candidates, key=lambda row: (row[0], row[1]))
    return network, address


def get_binance_contracts_by_base(
    client: MarketDataClient,
) -> dict[str, list[dict[str, object]]]:
    response = client.get_binance_exchange_info()
    if not isinstance(response, dict) or not isinstance(response.get("symbols"), list):
        raise RuntimeError("respuesta inesperada de Binance Futures USDⓈ-M")

    contracts_by_base: dict[str, list[dict[str, object]]] = {}
    for contract in response["symbols"]:
        if not isinstance(contract, dict):
            continue
        if (
            contract.get("status") != "TRADING"
            or contract.get("contractType") != "PERPETUAL"
        ):
            continue
        symbol = contract.get("symbol")
        base_asset = contract.get("baseAsset")
        if (
            not isinstance(symbol, str)
            or not symbol
            or not isinstance(base_asset, str)
            or not base_asset
        ):
            continue

        normalized_base = base_asset.upper()
        aliases = [normalized_base]
        for multiplier in ("1000000", "1000"):
            if normalized_base.startswith(multiplier) and len(normalized_base) > len(multiplier):
                aliases.append(normalized_base[len(multiplier) :])
                break
        item: dict[str, object] = {
            "symbol": symbol,
            "base_asset": base_asset,
            "source_data": contract,
        }
        for alias in aliases:
            contracts_by_base.setdefault(alias, []).append(item)
    return contracts_by_base


def get_coingecko_coin_ids_by_symbol(
    client: MarketDataClient,
) -> dict[str, set[str]]:
    """Return all CoinGecko IDs grouped by ticker from the complete coin list."""
    response = client.get_coingecko_coin_list()
    if not isinstance(response, list) or not response:
        raise RuntimeError("respuesta inesperada de CoinGecko en /coins/list")

    coin_ids_by_symbol: dict[str, set[str]] = {}
    for coin in response:
        if not isinstance(coin, dict):
            raise RuntimeError("respuesta inesperada de CoinGecko en /coins/list")
        coin_id = coin.get("id")
        symbol = coin.get("symbol")
        if (
            not isinstance(coin_id, str)
            or not coin_id
            or not isinstance(symbol, str)
            or not symbol.strip()
        ):
            raise RuntimeError("respuesta inesperada de CoinGecko en /coins/list")
        coin_ids_by_symbol.setdefault(symbol.upper(), set()).add(coin_id)

    if not coin_ids_by_symbol:
        raise RuntimeError("CoinGecko /coins/list no contiene monedas válidas")
    return coin_ids_by_symbol


def collect_ranked_symbols(
    top_n: int,
    sources: tuple[str, ...],
    vs_currency: str,
    client: MarketDataClient,
) -> dict[str, list[SymbolRecord]]:
    """Rank by CoinGecko market cap and map each source's identifiers."""
    results: dict[str, list[SymbolRecord]] = {source: [] for source in sources}
    seen_coin_ids: set[str] = set()
    seen_binance_symbols: set[str] = set()
    coin_ids_by_symbol = (
        get_coingecko_coin_ids_by_symbol(client) if "binance" in sources else {}
    )
    ambiguous_coingecko_symbols = {
        symbol for symbol, coin_ids in coin_ids_by_symbol.items() if len(coin_ids) > 1
    }
    reported_ambiguous_symbols: set[str] = set()
    contracts_by_base = (
        get_binance_contracts_by_base(client) if "binance" in sources else {}
    )
    provider_ids_by_binance_symbol: dict[str, set[str]] = {}
    for base_symbol, contracts in contracts_by_base.items():
        for contract in contracts:
            provider_ids_by_binance_symbol.setdefault(contract["symbol"], set()).update(
                coin_ids_by_symbol.get(base_symbol, set())
            )
    binance_provider_by_symbol: dict[str, str] = {}
    ambiguous_binance_symbols: set[str] = set()
    for contract_symbol, provider_ids in provider_ids_by_binance_symbol.items():
        if len(provider_ids) > 1:
            ambiguous_binance_symbols.add(contract_symbol)
            logger.warning(
                "Contrato Binance %s omitido: varias monedas CoinGecko pueden corresponderle",
                contract_symbol,
            )
        elif provider_ids:
            binance_provider_by_symbol[contract_symbol] = next(iter(provider_ids))
    target_counts = {source: top_n for source in sources}
    if "binance" in target_counts:
        active_contract_count = len(
            {
                contract["symbol"]
                for contracts in contracts_by_base.values()
                for contract in contracts
            }
        )
        target_counts["binance"] = min(top_n, active_contract_count)

    for page in range(1, MAX_PAGES + 1):
        needs_more = any(
            len(results[source]) < target for source, target in target_counts.items()
        )
        if not needs_more:
            break
        response = client.get_coingecko_markets_page(page, vs_currency)
        if not isinstance(response, list):
            raise RuntimeError(f"respuesta inesperada de CoinGecko en la página {page}")
        if not response:
            break

        for coin in response:
            if not isinstance(coin, dict):
                continue
            coin_id = coin.get("id")
            symbol = coin.get("symbol")
            market_cap = finite_market_cap(coin)
            if (
                not isinstance(coin_id, str)
                or not coin_id
                or not isinstance(symbol, str)
                or not symbol
                or market_cap is None
                or coin_id in seen_coin_ids
            ):
                continue
            seen_coin_ids.add(coin_id)

            if "coingecko" in results and len(results["coingecko"]) < top_n:
                results["coingecko"].append(
                    SymbolRecord(
                        rank=len(results["coingecko"]) + 1,
                        symbol=symbol,
                        market_cap=market_cap,
                        provider_id=coin_id,
                        source_data={"coingecko_market": coin},
                    )
                )

            if "binance" not in results:
                continue
            normalized_base = symbol.upper()
            contracts = contracts_by_base.get(normalized_base, [])
            if not contracts:
                continue
            if normalized_base in ambiguous_coingecko_symbols:
                if normalized_base not in reported_ambiguous_symbols:
                    logger.warning(
                        "Ticker Binance %s omitido: varias monedas CoinGecko comparten el ticker",
                        normalized_base,
                    )
                    reported_ambiguous_symbols.add(normalized_base)
                continue
            for contract in contracts:
                contract_symbol = contract["symbol"]
                if contract_symbol in ambiguous_binance_symbols:
                    continue
                expected_provider_id = binance_provider_by_symbol.get(contract_symbol)
                if expected_provider_id is None:
                    continue
                if expected_provider_id != coin_id:
                    ambiguous_binance_symbols.add(contract_symbol)
                    binance_provider_by_symbol.pop(contract_symbol, None)
                    seen_binance_symbols.discard(contract_symbol)
                    results["binance"] = [
                        record
                        for record in results["binance"]
                        if record.symbol != contract_symbol
                    ]
                    logger.warning(
                        "Contrato Binance %s omitido: varios activos CoinGecko coinciden con la base %s",
                        contract_symbol,
                        normalized_base,
                    )
                    continue
                if contract_symbol in seen_binance_symbols:
                    continue
                if len(results["binance"]) >= top_n:
                    continue
                seen_binance_symbols.add(contract_symbol)
                results["binance"].append(
                    SymbolRecord(
                        rank=len(results["binance"]) + 1,
                        symbol=contract_symbol,
                        market_cap=market_cap,
                        provider_id=coin_id,
                        source_data={
                            "coingecko_market": coin,
                            "binance_contract": contract["source_data"],
                        },
                    )
                )

        if all(
            len(results[source]) >= target
            for source, target in target_counts.items()
        ):
            break
        if len(response) < COINS_PER_PAGE:
            break
    else:
        logger.warning("Se alcanzó el límite de páginas de CoinGecko (%d)", MAX_PAGES)

    for source, records in results.items():
        if not records:
            raise RuntimeError(f"no se encontraron símbolos para la fuente {source}")
        if len(records) < top_n:
            logger.warning(
                "%s: solicitados %d símbolos; solo hay %d disponibles",
                source,
                top_n,
                len(records),
            )

    if "binance" in results:
        results["binance"] = [
            SymbolRecord(
                rank=rank,
                symbol=record.symbol,
                market_cap=record.market_cap,
                provider_id=record.provider_id,
                network=record.network,
                pool_address=record.pool_address,
                source_data=record.source_data,
            )
            for rank, record in enumerate(results["binance"], start=1)
        ]

    if "coingecko" in results:
        pool_responses: dict[str, object | None] = {}
        pool_query_errors: set[str] = set()
        enriched_records: list[SymbolRecord] = []
        for record in results["coingecko"]:
            query = record.symbol.lower()
            if query not in pool_responses:
                try:
                    pool_responses[query] = client.get_coingecko_pools(query)
                except (RuntimeError, ValueError, TypeError, KeyError) as error:
                    pool_responses[query] = None
                    pool_query_errors.add(query)
                    logger.warning(
                        "No se pudieron consultar pools para %s; se guardará el símbolo sin pool: %s",
                        query,
                        error,
                    )

            pool_response = pool_responses[query]
            pool = None
            if pool_response is not None and query not in pool_query_errors:
                try:
                    pool = pool_for_coin(pool_response, record.provider_id)
                except (RuntimeError, ValueError, TypeError, KeyError) as error:
                    pool_query_errors.add(query)
                    logger.warning(
                        "Respuesta de pools no válida para %s; se guardará el símbolo sin pool: %s",
                        query,
                        error,
                    )
            enriched_records.append(
                SymbolRecord(
                    rank=record.rank,
                    symbol=record.symbol,
                    market_cap=record.market_cap,
                    provider_id=record.provider_id,
                    network=pool[0] if pool else None,
                    pool_address=pool[1] if pool else None,
                    source_data={
                        **(record.source_data or {}),
                        "coingecko_pools": pool_response,
                    },
                )
            )
        results["coingecko"] = enriched_records
    return results


class SymbolStore:
    """Almacén SQLite con claves y reemplazos independientes por fuente."""

    def __init__(self, database_path: Path) -> None:
        self.database_path = database_path
        self.database_path.parent.mkdir(parents=True, exist_ok=True)
        with closing(sqlite3.connect(self.database_path, timeout=30)) as connection, connection:
            connection.execute("PRAGMA journal_mode = WAL")
            connection.execute(
                """
                CREATE TABLE IF NOT EXISTS symbols (
                    source TEXT NOT NULL,
                    rank INTEGER NOT NULL,
                    symbol TEXT NOT NULL,
                    market_cap REAL NOT NULL,
                    provider_id TEXT NOT NULL,
                    network TEXT,
                    pool_address TEXT,
                    source_data_json TEXT,
                    updated_at TEXT NOT NULL,
                    PRIMARY KEY (source, rank)
                )
                """
            )
            symbol_columns = {
                row[1] for row in connection.execute("PRAGMA table_info(symbols)")
            }
            if "network" not in symbol_columns:
                connection.execute("ALTER TABLE symbols ADD COLUMN network TEXT")
            if "pool_address" not in symbol_columns:
                connection.execute("ALTER TABLE symbols ADD COLUMN pool_address TEXT")
            if "source_data_json" not in symbol_columns:
                connection.execute(
                    "ALTER TABLE symbols ADD COLUMN source_data_json TEXT"
                )
            connection.execute(
                """
                CREATE INDEX IF NOT EXISTS symbols_source_symbol
                ON symbols (source, symbol)
                """
            )
            connection.execute(
                """
                CREATE TABLE IF NOT EXISTS source_updates (
                    source TEXT PRIMARY KEY,
                    requested_top_n INTEGER NOT NULL,
                    symbol_count INTEGER NOT NULL,
                    updated_at TEXT NOT NULL
                )
                """
            )

    def replace_source(
        self,
        source: str,
        records: list[SymbolRecord],
        requested_top_n: int,
    ) -> None:
        if source not in ("binance", "coingecko"):
            raise ValueError(f"fuente no válida: {source}")
        if not records:
            raise ValueError("no se reemplaza una fuente con un resultado vacío")
        updated_at = datetime.now(timezone.utc).isoformat(timespec="seconds")
        rows = [
            (
                source,
                record.rank,
                record.symbol,
                record.market_cap,
                record.provider_id,
                record.network,
                record.pool_address,
                (
                    json.dumps(
                        record.source_data,
                        ensure_ascii=False,
                        separators=(",", ":"),
                    )
                    if record.source_data is not None
                    else None
                ),
                updated_at,
            )
            for record in records
        ]
        with closing(sqlite3.connect(self.database_path, timeout=30)) as connection, connection:
            connection.execute("DELETE FROM symbols WHERE source = ?", (source,))
            connection.executemany(
                """
                INSERT INTO symbols
                    (
                        source, rank, symbol, market_cap, provider_id,
                        network, pool_address, source_data_json, updated_at
                    )
                VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
                """,
                rows,
            )
            connection.execute(
                """
                INSERT INTO source_updates
                    (source, requested_top_n, symbol_count, updated_at)
                VALUES (?, ?, ?, ?)
                ON CONFLICT(source) DO UPDATE SET
                    requested_top_n = excluded.requested_top_n,
                    symbol_count = excluded.symbol_count,
                    updated_at = excluded.updated_at
                """,
                (source, requested_top_n, len(records), updated_at),
            )

    def _source_symbols_from_rows(self, rows: list[tuple[str]]) -> list[str]:
        return [row[0] for row in rows]

    def get_symbols(self, source: str) -> list[str]:
        with closing(sqlite3.connect(self.database_path, timeout=30)) as connection, connection:
            rows = connection.execute(
                "SELECT symbol FROM symbols WHERE source = ? ORDER BY rank",
                (source,),
            ).fetchall()
        return self._source_symbols_from_rows(rows)

    def check_ready(self) -> None:
        """Check that the SQLite schema is readable without loading symbol payloads."""
        with closing(sqlite3.connect(self.database_path, timeout=2)) as connection:
            connection.execute("SELECT 1 FROM symbols LIMIT 1").fetchone()
            connection.execute("SELECT 1 FROM source_updates LIMIT 1").fetchone()

    def get_snapshot(
        self,
        source: str,
        include_source_data: bool = True,
    ) -> dict[str, object]:
        with closing(sqlite3.connect(self.database_path, timeout=30)) as connection, connection:
            columns = "rank, symbol, market_cap, provider_id, network, pool_address"
            if include_source_data:
                columns += ", source_data_json"
            rows = connection.execute(
                f"""
                SELECT {columns}
                FROM symbols
                WHERE source = ?
                ORDER BY rank
                """,
                (source,),
            ).fetchall()
            update = connection.execute(
                """
                SELECT requested_top_n, updated_at
                FROM source_updates
                WHERE source = ?
                """,
                (source,),
            ).fetchone()
        symbols = [row[1] for row in rows]
        return {
            "source": source,
            "count": len(symbols),
            "symbols": symbols,
            "records": [
                {
                    "rank": row[0],
                    "symbol": row[1],
                    "market_cap": row[2],
                    "provider_id": row[3],
                    "network": row[4],
                    "pool_address": row[5],
                    "source_data": (
                        json.loads(row[6])
                        if include_source_data and row[6] is not None
                        else None
                    ),
                }
                for row in rows
            ],
            "requested_top_n": update[0] if update else None,
            "updated_at": update[1] if update else None,
        }


def create_settings(args: argparse.Namespace) -> Settings:
    return Settings(
        top_n=args.top,
        refresh_interval_seconds=args.interval,
        retry_interval_seconds=args.retry_interval,
        request_delay_seconds=args.request_delay,
        database_path=args.db.expanduser(),
        sources=args.sources,
        coingecko_api_key=os.getenv("COINGECKO_API_KEY", ""),
        coingecko_plan=args.coingecko_plan,
        vs_currency=args.currency,
    )


def refresh_sources(
    settings: Settings,
    sources: tuple[str, ...],
    store: SymbolStore,
) -> bool:
    client = ApiClient(
        api_key=settings.coingecko_api_key,
        plan=settings.coingecko_plan,
        request_delay_seconds=settings.request_delay_seconds,
    )
    try:
        symbols_by_source = collect_ranked_symbols(
            top_n=settings.top_n,
            sources=sources,
            vs_currency=settings.vs_currency,
            client=client,
        )
    except (RuntimeError, ValueError, TypeError, KeyError) as error:
        logger.error("Falló la consulta de %s: %s", ", ".join(sources), error)
        return False

    successful = True
    for source, records in symbols_by_source.items():
        try:
            store.replace_source(source, records, settings.top_n)
        except (OSError, sqlite3.Error, ValueError) as error:
            logger.error("No se pudo guardar %s en SQLite: %s", source, error)
            successful = False
            continue
        logger.info("%s: guardados %d/%d símbolos", source, len(records), settings.top_n)
    return successful


def run_service(settings: Settings, once: bool = False) -> int:
    if not settings.coingecko_api_key:
        logger.error(
            "Define COINGECKO_API_KEY: CoinGecko es necesario para obtener "
            "la capitalización y también para ordenar los contratos de Binance."
        )
        return 2

    try:
        store = SymbolStore(settings.database_path)
    except (OSError, sqlite3.Error) as error:
        logger.error("No se pudo abrir SQLite (%s): %s", settings.database_path, error)
        return 1

    if once:
        return 0 if refresh_sources(settings, settings.sources, store) else 1

    next_due = {source: time.monotonic() for source in settings.sources}
    while True:
        due_sources = tuple(
            source for source in settings.sources if next_due[source] <= time.monotonic()
        )
        if due_sources:
            success = refresh_sources(settings, due_sources, store)
            next_run = time.monotonic() + (
                settings.refresh_interval_seconds
                if success
                else settings.retry_interval_seconds
            )
            for source in due_sources:
                next_due[source] = next_run
            if success:
                logger.info(
                    "Próxima actualización en %.0f segundos",
                    settings.refresh_interval_seconds,
                )
        delay = max(0.1, min(next_due.values()) - time.monotonic())
        try:
            time.sleep(delay)
        except KeyboardInterrupt:
            logger.info("Servicio detenido")
            return 0


def main(argv: list[str] | None = None) -> int:
    load_dotenv()
    args = parse_args(argv)
    logging.basicConfig(
        level=getattr(logging, os.getenv("LOG_LEVEL", "INFO").upper(), logging.INFO),
        format="%(asctime)s %(levelname)s %(message)s",
        stream=sys.stderr,
    )

    if args.list:
        try:
            symbols = SymbolStore(args.db.expanduser()).get_symbols(args.list)
        except (OSError, sqlite3.Error) as error:
            logger.error("No se pudo leer SQLite: %s", error)
            return 1
        print("\n".join(symbols))
        return 0

    try:
        settings = create_settings(args)
    except ValueError as error:
        logger.error("Configuración de symbols no válida: %s", error)
        return 2
    return run_service(settings, once=args.once)


if __name__ == "__main__":
    raise SystemExit(main())
