#!/usr/bin/env python3
"""Actualiza catálogos de símbolos de Binance y Twelve Data en SQLite."""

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


BINANCE_FUTURES_EXCHANGE_INFO_URL = "https://fapi.binance.com/fapi/v1/exchangeInfo"
BINANCE_FUTURES_TICKER_24H_URL = "https://fapi.binance.com/fapi/v1/ticker/24hr"
BINANCE_SPOT_EXCHANGE_INFO_URL = "https://api.binance.com/api/v3/exchangeInfo"
BINANCE_SPOT_TICKER_24H_URL = "https://api.binance.com/api/v3/ticker/24hr"
BINANCE_SOURCES = ("binance-futures", "binance-spot")
TWELVEDATA_API_URL = "https://api.twelvedata.com"
TWELVEDATA_CATALOGS = (
    ("stocks", "data"),
    ("forex_pairs", "data"),
    ("cryptocurrencies", "data"),
    ("etfs", "data"),
    ("funds", "result.list"),
    ("commodities", "data"),
    ("bonds", "result.list"),
)
SYMBOL_SOURCES = (*BINANCE_SOURCES, "twelvedata")
MAX_RETRIES = 5
DEFAULT_REFRESH_INTERVAL_SECONDS = 7 * 24 * 60 * 60
DEFAULT_RETRY_INTERVAL_SECONDS = 5 * 60

logger = logging.getLogger("symbols")


@dataclass(frozen=True)
class SymbolRecord:
    rank: int
    symbol: str
    quote_volume_24h: float
    source_data: dict[str, object] | None = None
    price_tick_size: str | None = None


@dataclass(frozen=True)
class Settings:
    refresh_interval_seconds: float
    retry_interval_seconds: float
    database_path: Path
    sources: tuple[str, ...]
    twelve_data_api_key: str | None = None


class MarketDataClient(Protocol):
    def get_binance_futures_exchange_info(self) -> object: ...

    def get_binance_futures_ticker_24h(self) -> object: ...

    def get_binance_spot_exchange_info(self) -> object: ...

    def get_binance_spot_ticker_24h(self) -> object: ...

    def get_twelvedata_catalog(self, catalog: str) -> object: ...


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
    invalid = sorted(set(sources) - set(SYMBOL_SOURCES))
    if invalid:
        raise argparse.ArgumentTypeError(
            f"fuente(s) no válida(s): {', '.join(invalid)}; "
            "usa binance-futures, binance-spot y/o twelvedata"
        )
    if not sources:
        raise argparse.ArgumentTypeError("debes indicar al menos una fuente")
    return sources


def positive_float(value: str) -> float:
    try:
        parsed = float(value)
    except ValueError as error:
        raise argparse.ArgumentTypeError("debe ser un número") from error
    if not math.isfinite(parsed) or parsed <= 0:
        raise argparse.ArgumentTypeError("debe ser un número mayor que 0")
    return parsed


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


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    default_db = Path(__file__).resolve().parent / "data" / "symbols.db"
    default_sources = "binance-futures,binance-spot"
    parser = argparse.ArgumentParser(
        description=(
            "Actualiza los catálogos de Binance y Twelve Data en SQLite."
        )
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
        "--db",
        type=Path,
        default=os.getenv("SYMBOLS_DB_PATH", str(default_db)),
        help=f"ruta de SQLite (default: {default_db})",
    )
    parser.add_argument(
        "--sources",
        type=parse_sources,
        default=os.getenv("SYMBOLS_SOURCES", default_sources),
        help=f"fuentes separadas por coma (default: {default_sources})",
    )
    parser.add_argument(
        "--once",
        action="store_true",
        help="actualizar una vez y salir, sin iniciar el ciclo periódico",
    )
    parser.add_argument(
        "--list",
        metavar="SOURCE",
        choices=SYMBOL_SOURCES,
        help="imprimir los símbolos guardados para la fuente y salir",
    )
    return parser.parse_args(argv)


class ApiClient:
    def __init__(self, twelve_data_api_key: str | None = None) -> None:
        self.twelve_data_api_key = twelve_data_api_key

    def _get_json(
        self,
        url: str,
        provider: str = "Binance",
        timeout_seconds: int = 30,
    ) -> object:
        request = Request(url, headers={"User-Agent": "legacy-symbols-service/1.0"})

        for attempt in range(MAX_RETRIES):
            try:
                with urlopen(request, timeout=timeout_seconds) as response:
                    return json.loads(response.read().decode("utf-8"))
            except HTTPError as error:
                body = error.read().decode("utf-8", errors="replace")
                if error.code in (418, 429, 500, 502, 503, 504) and attempt < MAX_RETRIES - 1:
                    retry_headers = error.headers or {}
                    wait = retry_after_seconds(retry_headers.get("Retry-After"))
                    if wait is None:
                        wait = min(60.0, 2.0**attempt)
                    logger.warning(
                        "%s respondió HTTP %s; reintento %d/%d en %.1f s",
                        provider,
                        error.code,
                        attempt + 1,
                        MAX_RETRIES - 1,
                        wait,
                    )
                    time.sleep(wait)
                    continue
                raise RuntimeError(
                    f"respuesta HTTP {error.code} de {provider}: {body}"
                ) from None
            except (TimeoutError, URLError, OSError) as error:
                if attempt < MAX_RETRIES - 1:
                    wait = min(60.0, 2.0**attempt)
                    logger.warning(
                        "Error de conexión con %s (%s); reintento %d/%d en %.1f s",
                        provider,
                        error,
                        attempt + 1,
                        MAX_RETRIES - 1,
                        wait,
                    )
                    time.sleep(wait)
                    continue
                raise RuntimeError(
                    f"error de conexión con {provider}: {error}"
                ) from None
            except (json.JSONDecodeError, UnicodeDecodeError) as error:
                raise RuntimeError(f"respuesta JSON inválida: {error}") from None

        raise RuntimeError(f"se agotaron los reintentos de {provider}")

    def get_binance_futures_exchange_info(self) -> object:
        return self._get_json(BINANCE_FUTURES_EXCHANGE_INFO_URL)

    def get_binance_futures_ticker_24h(self) -> object:
        return self._get_json(BINANCE_FUTURES_TICKER_24H_URL)

    def get_binance_spot_exchange_info(self) -> object:
        return self._get_json(BINANCE_SPOT_EXCHANGE_INFO_URL)

    def get_binance_spot_ticker_24h(self) -> object:
        return self._get_json(BINANCE_SPOT_TICKER_24H_URL)

    def get_twelvedata_catalog(self, catalog: str) -> object:
        if not self.twelve_data_api_key:
            raise RuntimeError(
                "SYMBOLS_TWELVEDATA_API_KEY es obligatorio para la fuente twelvedata"
            )
        if catalog not in {name for name, _ in TWELVEDATA_CATALOGS}:
            raise ValueError(f"catálogo Twelve Data no válido: {catalog}")
        query = urlencode({"apikey": self.twelve_data_api_key})
        url = f"{TWELVEDATA_API_URL}/{catalog}?{query}"
        return self._get_json(
            url,
            provider="Twelve Data",
            timeout_seconds=120,
        )


def finite_quote_volume(value: object) -> float | None:
    if isinstance(value, bool) or not isinstance(value, (str, int, float)):
        return None
    try:
        parsed = float(value)
    except (OverflowError, ValueError):
        return None
    if not math.isfinite(parsed) or parsed < 0:
        return None
    return parsed


def _markets_by_symbol(
    response: object,
    source: str,
) -> dict[str, dict[str, object]]:
    if not isinstance(response, dict) or not isinstance(response.get("symbols"), list):
        raise RuntimeError(f"respuesta inesperada de Binance {source} exchangeInfo")

    markets: dict[str, dict[str, object]] = {}
    for market in response["symbols"]:
        if not isinstance(market, dict) or market.get("status") != "TRADING":
            continue
        if source == "Futures" and market.get("contractType") != "PERPETUAL":
            continue
        if source == "Spot" and market.get("isSpotTradingAllowed") is False:
            continue
        symbol = market.get("symbol")
        if isinstance(symbol, str) and symbol:
            markets[symbol] = market
    return markets


def _price_tick_size(market: object) -> str | None:
    if not isinstance(market, dict) or not isinstance(market.get("filters"), list):
        return None
    for market_filter in market["filters"]:
        if not isinstance(market_filter, dict):
            continue
        if market_filter.get("filterType") != "PRICE_FILTER":
            continue
        tick_size = market_filter.get("tickSize")
        if isinstance(tick_size, str) and tick_size.strip():
            return tick_size
    return None


def _price_tick_size_from_source_data(source_data_json: str | None) -> str | None:
    if not source_data_json:
        return None
    try:
        source_data = json.loads(source_data_json)
    except (TypeError, json.JSONDecodeError):
        return None
    if not isinstance(source_data, dict):
        return None
    for key in ("binance_spot_market", "binance_futures_contract"):
        tick_size = _price_tick_size(source_data.get(key))
        if tick_size is not None:
            return tick_size
    return None


def get_binance_futures_contracts_by_symbol(
    client: MarketDataClient,
) -> dict[str, dict[str, object]]:
    """Return active USDⓈ-M perpetual contracts keyed by Binance symbol."""
    return _markets_by_symbol(client.get_binance_futures_exchange_info(), "Futures")


def get_binance_spot_markets_by_symbol(
    client: MarketDataClient,
) -> dict[str, dict[str, object]]:
    """Return active Spot markets that allow Spot trading, keyed by symbol."""
    return _markets_by_symbol(client.get_binance_spot_exchange_info(), "Spot")


def _tickers_by_symbol(response: object, source: str) -> dict[str, dict[str, object]]:
    if not isinstance(response, list):
        raise RuntimeError(f"respuesta inesperada de Binance {source} ticker 24 h")
    tickers: dict[str, dict[str, object]] = {}
    for ticker in response:
        if not isinstance(ticker, dict):
            continue
        symbol = ticker.get("symbol")
        if isinstance(symbol, str) and symbol:
            tickers[symbol] = ticker
    return tickers


def _collect_source(
    source: str,
    client: MarketDataClient,
) -> list[SymbolRecord]:
    if source == "binance-futures":
        markets = get_binance_futures_contracts_by_symbol(client)
        tickers = _tickers_by_symbol(client.get_binance_futures_ticker_24h(), "Futures")
        market_key = "binance_futures_contract"
        ticker_key = "binance_futures_ticker_24h"
    elif source == "binance-spot":
        markets = get_binance_spot_markets_by_symbol(client)
        tickers = _tickers_by_symbol(client.get_binance_spot_ticker_24h(), "Spot")
        market_key = "binance_spot_market"
        ticker_key = "binance_spot_ticker_24h"
    elif source == "twelvedata":
        return _collect_twelvedata(client)
    else:
        raise ValueError(f"fuente no válida: {source}")

    ranked: list[tuple[str, float, dict[str, object], dict[str, object]]] = []
    for symbol, market in markets.items():
        ticker = tickers.get(symbol)
        volume = finite_quote_volume(ticker.get("quoteVolume")) if ticker else None
        if ticker is None or volume is None:
            continue
        ranked.append((symbol, volume, market, ticker))

    ranked.sort(key=lambda row: (-row[1], row[0]))
    return [
        SymbolRecord(
            rank=rank,
            symbol=symbol,
            quote_volume_24h=volume,
            source_data={market_key: market, ticker_key: ticker},
            price_tick_size=_price_tick_size(market),
        )
        for rank, (symbol, volume, market, ticker) in enumerate(ranked, start=1)
    ]


def _catalog_items(response: object, catalog: str, result_path: str) -> list[object]:
    if not isinstance(response, dict):
        raise RuntimeError(f"respuesta inesperada de Twelve Data /{catalog}")
    if response.get("status") == "error":
        message = response.get("message", "error de la API")
        raise RuntimeError(f"Twelve Data /{catalog}: {message}")

    items: object = response
    for key in result_path.split("."):
        if not isinstance(items, dict):
            items = None
            break
        items = items.get(key)
    if not isinstance(items, list):
        raise RuntimeError(f"respuesta inesperada de Twelve Data /{catalog}")
    return items


def _collect_twelvedata(client: MarketDataClient) -> list[SymbolRecord]:
    """Combine the asset catalogs into one symbol list usable by the UI/feed."""
    assets_by_symbol: dict[str, tuple[str, dict[str, object]]] = {}
    for catalog, result_path in TWELVEDATA_CATALOGS:
        items = _catalog_items(
            client.get_twelvedata_catalog(catalog),
            catalog,
            result_path,
        )
        for item in items:
            if not isinstance(item, dict):
                continue
            symbol = item.get("symbol")
            if not isinstance(symbol, str) or not symbol.strip():
                continue
            # A symbol is the feed's lookup key. Keep one deterministic record if
            # the same symbol appears in multiple Twelve Data asset catalogs.
            assets_by_symbol.setdefault(
                symbol,
                (catalog, item),
            )

    return [
        SymbolRecord(
            rank=rank,
            symbol=symbol,
            # The asset catalog endpoints do not expose volume or a rank metric.
            quote_volume_24h=0.0,
            source_data={"catalog": catalog, "asset": asset},
        )
        for rank, (symbol, (catalog, asset)) in enumerate(
            sorted(assets_by_symbol.items(), key=lambda entry: (entry[0].casefold(), entry[0])),
            start=1,
        )
    ]


def collect_ranked_symbols(
    sources: tuple[str, ...],
    client: MarketDataClient,
) -> dict[str, list[SymbolRecord]]:
    """Collect every available symbol for each requested source."""
    results: dict[str, list[SymbolRecord]] = {}
    for source in sources:
        try:
            records = _collect_source(source, client)
        except (RuntimeError, ValueError, TypeError, KeyError) as error:
            logger.error("%s: no se pudo consultar la fuente: %s", source, error)
            results[source] = []
            continue
        if not records:
            logger.error("no se encontraron símbolos con volumen para %s", source)
        results[source] = records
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
                    quote_volume_24h REAL NOT NULL,
                    price_tick_size TEXT,
                    source_data_json TEXT,
                    updated_at TEXT NOT NULL,
                    PRIMARY KEY (source, rank)
                )
                """
            )
            symbol_columns = {
                row[1] for row in connection.execute("PRAGMA table_info(symbols)")
            }
            # Older databases may not have the current Binance-specific fields.
            if "quote_volume_24h" not in symbol_columns:
                connection.execute(
                    "ALTER TABLE symbols ADD COLUMN quote_volume_24h REAL NOT NULL DEFAULT 0"
                )
                symbol_columns.add("quote_volume_24h")
            if "source_data_json" not in symbol_columns:
                connection.execute("ALTER TABLE symbols ADD COLUMN source_data_json TEXT")
                symbol_columns.add("source_data_json")
            if "price_tick_size" not in symbol_columns:
                connection.execute("ALTER TABLE symbols ADD COLUMN price_tick_size TEXT")
                symbol_columns.add("price_tick_size")

            obsolete_metadata_columns = {
                "market_cap",
                "provider_id",
                "network",
                "pool_address",
            }
            if obsolete_metadata_columns & symbol_columns:
                connection.execute("DROP INDEX IF EXISTS symbols_source_symbol")
                connection.execute("ALTER TABLE symbols RENAME TO symbols_before_cleanup")
                connection.execute(
                    """
                    CREATE TABLE symbols (
                        source TEXT NOT NULL,
                        rank INTEGER NOT NULL,
                        symbol TEXT NOT NULL,
                        quote_volume_24h REAL NOT NULL,
                        price_tick_size TEXT,
                        source_data_json TEXT,
                        updated_at TEXT NOT NULL,
                        PRIMARY KEY (source, rank)
                    )
                    """
                )
                connection.execute(
                    """
                    INSERT INTO symbols
                        (source, rank, symbol, quote_volume_24h, price_tick_size,
                         source_data_json, updated_at)
                    SELECT source, rank, symbol, quote_volume_24h, price_tick_size,
                           source_data_json, updated_at
                    FROM symbols_before_cleanup
                    """
                )
                connection.execute("DROP TABLE symbols_before_cleanup")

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
                    symbol_count INTEGER NOT NULL,
                    updated_at TEXT NOT NULL
                )
                """
            )
            source_update_columns = {
                row[1]
                for row in connection.execute("PRAGMA table_info(source_updates)")
            }
            if "requested_top_n" in source_update_columns:
                connection.execute(
                    "ALTER TABLE source_updates RENAME TO source_updates_before_cleanup"
                )
                connection.execute(
                    """
                    CREATE TABLE source_updates (
                        source TEXT PRIMARY KEY,
                        symbol_count INTEGER NOT NULL,
                        updated_at TEXT NOT NULL
                    )
                    """
                )
                connection.execute(
                    """
                    INSERT INTO source_updates (source, symbol_count, updated_at)
                    SELECT source, symbol_count, updated_at
                    FROM source_updates_before_cleanup
                    """
                )
                connection.execute("DROP TABLE source_updates_before_cleanup")

            # The former "binance" catalog only contained USDⓈ-M perpetuals.
            # Move its persisted rows to their explicit source name.
            legacy_rows = connection.execute(
                """
                SELECT rank, symbol, quote_volume_24h, source_data_json, updated_at,
                       price_tick_size
                FROM symbols WHERE source = 'binance'
                """
            ).fetchall()
            existing_columns = {
                row[1] for row in connection.execute("PRAGMA table_info(symbols)")
            }
            for rank, symbol, volume, source_data_json, updated_at, price_tick_size in legacy_rows:
                row = {
                    "source": "binance-futures",
                    "rank": rank,
                    "symbol": symbol,
                    "quote_volume_24h": volume,
                    "price_tick_size": price_tick_size
                    or _price_tick_size_from_source_data(source_data_json),
                    "source_data_json": source_data_json,
                    "updated_at": updated_at,
                }
                columns = [
                    name
                    for name in (
                        "source",
                        "rank",
                        "symbol",
                        "quote_volume_24h",
                        "price_tick_size",
                        "source_data_json",
                        "updated_at",
                    )
                    if name in existing_columns
                ]
                connection.execute(
                    f"INSERT OR IGNORE INTO symbols ({', '.join(columns)}) "
                    f"VALUES ({', '.join('?' for _ in columns)})",
                    [row[name] for name in columns],
                )
            connection.execute(
                """
                INSERT OR IGNORE INTO source_updates
                    (source, symbol_count, updated_at)
                SELECT
                    'binance-futures', symbol_count, updated_at
                FROM source_updates
                WHERE source = 'binance'
                """
            )
            connection.execute("DELETE FROM symbols WHERE source = 'binance'")
            connection.execute("DELETE FROM source_updates WHERE source = 'binance'")

            rows_missing_tick_size = connection.execute(
                """
                SELECT source, rank, source_data_json
                FROM symbols
                WHERE price_tick_size IS NULL AND source_data_json IS NOT NULL
                """
            ).fetchall()
            for source, rank, source_data_json in rows_missing_tick_size:
                tick_size = _price_tick_size_from_source_data(source_data_json)
                if tick_size is not None:
                    connection.execute(
                        """
                        UPDATE symbols SET price_tick_size = ?
                        WHERE source = ? AND rank = ?
                        """,
                        (tick_size, source, rank),
                    )

            # Remove data for catalog sources that this version no longer serves.
            supported_sources = ", ".join("?" for _ in SYMBOL_SOURCES)
            connection.execute(
                f"DELETE FROM symbols WHERE source NOT IN ({supported_sources})",
                SYMBOL_SOURCES,
            )
            connection.execute(
                f"DELETE FROM source_updates WHERE source NOT IN ({supported_sources})",
                SYMBOL_SOURCES,
            )

    def replace_source(
        self,
        source: str,
        records: list[SymbolRecord],
    ) -> None:
        if source not in SYMBOL_SOURCES:
            raise ValueError(f"fuente no válida: {source}")
        if not records:
            raise ValueError("no se reemplaza una fuente con un resultado vacío")
        updated_at = datetime.now(timezone.utc).isoformat(timespec="seconds")
        with closing(sqlite3.connect(self.database_path, timeout=30)) as connection, connection:
            existing_columns = {
                row[1] for row in connection.execute("PRAGMA table_info(symbols)")
            }
            columns = [
                name
                for name in (
                    "source",
                    "rank",
                    "symbol",
                    "quote_volume_24h",
                    "price_tick_size",
                    "source_data_json",
                    "updated_at",
                )
                if name in existing_columns
            ]
            rows = []
            for record in records:
                values: dict[str, object] = {
                    "source": source,
                    "rank": record.rank,
                    "symbol": record.symbol,
                    "quote_volume_24h": record.quote_volume_24h,
                    "price_tick_size": record.price_tick_size,
                    "source_data_json": (
                        json.dumps(
                            record.source_data,
                            ensure_ascii=False,
                            separators=(",", ":"),
                        )
                        if record.source_data is not None
                        else None
                    ),
                    "updated_at": updated_at,
                }
                rows.append([values[name] for name in columns])

            connection.execute("DELETE FROM symbols WHERE source = ?", (source,))
            connection.executemany(
                f"INSERT INTO symbols ({', '.join(columns)}) "
                f"VALUES ({', '.join('?' for _ in columns)})",
                rows,
            )
            connection.execute(
                """
                INSERT INTO source_updates
                    (source, symbol_count, updated_at)
                VALUES (?, ?, ?)
                ON CONFLICT(source) DO UPDATE SET
                    symbol_count = excluded.symbol_count,
                    updated_at = excluded.updated_at
                """,
                (source, len(records), updated_at),
            )

    def get_symbols(self, source: str) -> list[str]:
        with closing(sqlite3.connect(self.database_path, timeout=30)) as connection:
            rows = connection.execute(
                "SELECT symbol FROM symbols WHERE source = ? ORDER BY rank",
                (source,),
            ).fetchall()
        return [row[0] for row in rows]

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
        with closing(sqlite3.connect(self.database_path, timeout=30)) as connection:
            columns = "rank, symbol, quote_volume_24h, price_tick_size"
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
                SELECT updated_at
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
                    "quote_volume_24h": row[2],
                    "price_tick_size": row[3],
                    "source_data": (
                        json.loads(row[4])
                        if include_source_data and row[4] is not None
                        else None
                    ),
                }
                for row in rows
            ],
            "updated_at": update[0] if update else None,
        }


def create_settings(args: argparse.Namespace) -> Settings:
    sources = args.sources
    twelve_data_api_key = os.getenv("SYMBOLS_TWELVEDATA_API_KEY", "").strip() or None
    if "twelvedata" in sources and not twelve_data_api_key:
        raise ValueError(
            "SYMBOLS_TWELVEDATA_API_KEY es obligatorio cuando se incluye twelvedata"
        )
    return Settings(
        refresh_interval_seconds=args.interval,
        retry_interval_seconds=args.retry_interval,
        database_path=args.db.expanduser(),
        sources=sources,
        twelve_data_api_key=twelve_data_api_key,
    )


def refresh_sources(
    settings: Settings,
    sources: tuple[str, ...],
    store: SymbolStore,
) -> dict[str, bool]:
    client = ApiClient(settings.twelve_data_api_key)
    symbols_by_source = collect_ranked_symbols(
        sources=sources,
        client=client,
    )

    successful_by_source: dict[str, bool] = {}
    for source, records in symbols_by_source.items():
        if not records:
            logger.error("%s: no se actualizará porque no hay símbolos válidos", source)
            successful_by_source[source] = False
            continue
        try:
            store.replace_source(source, records)
        except (OSError, sqlite3.Error, ValueError) as error:
            logger.error("No se pudo guardar %s en SQLite: %s", source, error)
            successful_by_source[source] = False
            continue
        logger.info("%s: guardados %d símbolos", source, len(records))
        successful_by_source[source] = True
    return successful_by_source


def run_service(settings: Settings, once: bool = False) -> int:
    try:
        store = SymbolStore(settings.database_path)
    except (OSError, sqlite3.Error) as error:
        logger.error("No se pudo abrir SQLite (%s): %s", settings.database_path, error)
        return 1

    if once:
        results = refresh_sources(settings, settings.sources, store)
        return 0 if all(results.values()) else 1

    next_due = {source: time.monotonic() for source in settings.sources}
    while True:
        due_sources = tuple(
            source for source in settings.sources if next_due[source] <= time.monotonic()
        )
        if due_sources:
            successful_by_source = refresh_sources(settings, due_sources, store)
            for source in due_sources:
                success = successful_by_source.get(source, False)
                interval = (
                    settings.refresh_interval_seconds
                    if success
                    else settings.retry_interval_seconds
                )
                next_due[source] = time.monotonic() + interval
                if success:
                    logger.info("%s: próxima actualización en %.0f segundos", source, interval)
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
