from __future__ import annotations

import json
import os
from pathlib import Path
import sqlite3
import tempfile
import unittest
from unittest.mock import MagicMock, patch
from urllib.parse import parse_qs, urlsplit

import service


class FakeClient:
    def __init__(
        self,
        futures_exchange_info: object | None = None,
        futures_tickers: object | None = None,
        spot_exchange_info: object | None = None,
        spot_tickers: object | None = None,
        twelvedata_catalogs: dict[str, object] | None = None,
    ) -> None:
        self.futures_exchange_info = futures_exchange_info or {"symbols": []}
        self.futures_tickers = futures_tickers or []
        self.spot_exchange_info = spot_exchange_info or {"symbols": []}
        self.spot_tickers = spot_tickers or []
        self.twelvedata_catalogs = twelvedata_catalogs or {}
        self.calls: list[str] = []

    def get_binance_futures_exchange_info(self) -> object:
        self.calls.append("futures_exchange_info")
        return self.futures_exchange_info

    def get_binance_futures_ticker_24h(self) -> object:
        self.calls.append("futures_ticker_24h")
        return self.futures_tickers

    def get_binance_spot_exchange_info(self) -> object:
        self.calls.append("spot_exchange_info")
        return self.spot_exchange_info

    def get_binance_spot_ticker_24h(self) -> object:
        self.calls.append("spot_ticker_24h")
        return self.spot_tickers

    def get_twelvedata_catalog(self, catalog: str) -> object:
        self.calls.append(catalog)
        return self.twelvedata_catalogs[catalog]


class CollectRankedSymbolsTests(unittest.TestCase):
    def test_futures_and_spot_are_ranked_independently_by_quote_volume(self) -> None:
        client = FakeClient(
            futures_exchange_info={
                "symbols": [
                    {"symbol": "BTCUSDT", "status": "TRADING", "contractType": "PERPETUAL"},
                    {
                        "symbol": "ETHUSDT",
                        "status": "TRADING",
                        "contractType": "PERPETUAL",
                        "filters": [
                            {"filterType": "PRICE_FILTER", "tickSize": "0.05000000"}
                        ],
                    },
                    {"symbol": "XRPUSDT", "status": "TRADING", "contractType": "CURRENT_QUARTER"},
                    {"symbol": "HALTEDUSDT", "status": "BREAK", "contractType": "PERPETUAL"},
                ]
            },
            futures_tickers=[
                {"symbol": "BTCUSDT", "quoteVolume": "900"},
                {"symbol": "ETHUSDT", "quoteVolume": "1200"},
                {"symbol": "XRPUSDT", "quoteVolume": "9999"},
                {"symbol": "HALTEDUSDT", "quoteVolume": "99999"},
            ],
            spot_exchange_info={
                "symbols": [
                    {"symbol": "BTCUSDT", "status": "TRADING", "isSpotTradingAllowed": True},
                    {
                        "symbol": "ETHBTC",
                        "status": "TRADING",
                        "isSpotTradingAllowed": True,
                        "filters": [
                            {"filterType": "PRICE_FILTER", "tickSize": "0.00000100"}
                        ],
                    },
                    {"symbol": "NO_SPOT", "status": "TRADING", "isSpotTradingAllowed": False},
                    {"symbol": "HALTED", "status": "BREAK", "isSpotTradingAllowed": True},
                ]
            },
            spot_tickers=[
                {"symbol": "BTCUSDT", "quoteVolume": "100"},
                {"symbol": "ETHBTC", "quoteVolume": "500"},
                {"symbol": "NO_SPOT", "quoteVolume": "10000"},
                {"symbol": "HALTED", "quoteVolume": "100000"},
            ],
        )

        result = service.collect_ranked_symbols(
            ("binance-futures", "binance-spot"),
            client,
        )

        self.assertEqual(
            [row.symbol for row in result["binance-futures"]],
            ["ETHUSDT", "BTCUSDT"],
        )
        self.assertEqual(
            [row.quote_volume_24h for row in result["binance-futures"]],
            [1200.0, 900.0],
        )
        self.assertEqual(
            [row.symbol for row in result["binance-spot"]],
            ["ETHBTC", "BTCUSDT"],
        )
        self.assertEqual(result["binance-futures"][0].rank, 1)
        self.assertEqual(result["binance-futures"][0].price_tick_size, "0.05000000")
        self.assertEqual(result["binance-spot"][0].price_tick_size, "0.00000100")
        self.assertEqual(
            result["binance-futures"][0].source_data,
            {
                "binance_futures_contract": client.futures_exchange_info["symbols"][1],
                "binance_futures_ticker_24h": client.futures_tickers[1],
            },
        )
        self.assertEqual(
            set(client.calls),
            {
                "futures_exchange_info",
                "futures_ticker_24h",
                "spot_exchange_info",
                "spot_ticker_24h",
            },
        )

    def test_all_symbols_are_returned_after_volume_sort(self) -> None:
        client = FakeClient(
            futures_exchange_info={
                "symbols": [
                    {"symbol": "AAAUSDT", "status": "TRADING", "contractType": "PERPETUAL"},
                    {"symbol": "BBBUSDT", "status": "TRADING", "contractType": "PERPETUAL"},
                    {"symbol": "CCCUSDT", "status": "TRADING", "contractType": "PERPETUAL"},
                ]
            },
            futures_tickers=[
                {"symbol": "AAAUSDT", "quoteVolume": "3"},
                {"symbol": "BBBUSDT", "quoteVolume": "30"},
                {"symbol": "CCCUSDT", "quoteVolume": "20"},
            ],
        )

        result = service.collect_ranked_symbols(("binance-futures",), client)

        self.assertEqual(
            [row.symbol for row in result["binance-futures"]],
            ["BBBUSDT", "CCCUSDT", "AAAUSDT"],
        )

    def test_invalid_volume_is_omitted_and_ties_are_deterministic(self) -> None:
        symbols = ["ZZZUSDT", "AAAUSDT", "BADUSDT", "MISSINGUSDT"]
        client = FakeClient(
            futures_exchange_info={
                "symbols": [
                    {"symbol": symbol, "status": "TRADING", "contractType": "PERPETUAL"}
                    for symbol in symbols
                ]
            },
            futures_tickers=[
                {"symbol": "ZZZUSDT", "quoteVolume": "10"},
                {"symbol": "AAAUSDT", "quoteVolume": 10},
                {"symbol": "BADUSDT", "quoteVolume": "NaN"},
            ],
        )

        result = service.collect_ranked_symbols(("binance-futures",), client)

        self.assertEqual([row.symbol for row in result["binance-futures"]], ["AAAUSDT", "ZZZUSDT"])

    def test_price_tick_size_is_optional_when_price_filter_is_missing(self) -> None:
        client = FakeClient(
            futures_exchange_info={
                "symbols": [
                    {"symbol": "BTCUSDT", "status": "TRADING", "contractType": "PERPETUAL"}
                ]
            },
            futures_tickers=[{"symbol": "BTCUSDT", "quoteVolume": "100"}],
        )

        result = service.collect_ranked_symbols(("binance-futures",), client)

        self.assertIsNone(result["binance-futures"][0].price_tick_size)

    def test_source_failure_does_not_block_other_catalog(self) -> None:
        class FailingFuturesClient(FakeClient):
            def get_binance_futures_exchange_info(self) -> object:
                raise RuntimeError("Futures no disponible")

        client = FailingFuturesClient(
            spot_exchange_info={
                "symbols": [
                    {"symbol": "BTCUSDT", "status": "TRADING", "isSpotTradingAllowed": True}
                ]
            },
            spot_tickers=[{"symbol": "BTCUSDT", "quoteVolume": "123"}],
        )

        result = service.collect_ranked_symbols(
            ("binance-futures", "binance-spot"),
            client,
        )

        self.assertEqual(result["binance-futures"], [])
        self.assertEqual([row.symbol for row in result["binance-spot"]], ["BTCUSDT"])

    def test_bad_ticker_response_is_a_source_error(self) -> None:
        client = FakeClient(
            futures_exchange_info={
                "symbols": [
                    {"symbol": "BTCUSDT", "status": "TRADING", "contractType": "PERPETUAL"}
                ]
            },
            futures_tickers={"error": "unexpected"},
        )

        result = service.collect_ranked_symbols(("binance-futures",), client)

        self.assertEqual(result["binance-futures"], [])

    def test_twelvedata_catalogs_are_combined_sorted_and_deduplicated(self) -> None:
        client = FakeClient(
            twelvedata_catalogs={
                "stocks": {
                    "data": [
                        {"symbol": "AAPL", "name": "Apple Inc"},
                        {"symbol": "SHARED", "exchange": "NASDAQ"},
                    ],
                    "status": "ok",
                },
                "forex_pairs": {"data": [{"symbol": "EUR/USD"}], "status": "ok"},
                "cryptocurrencies": {
                    "data": [
                        {"symbol": "BTC/USD"},
                        {"symbol": "SHARED", "available_exchanges": ["Coinbase"]},
                    ],
                    "status": "ok",
                },
                "etfs": {"data": [{"symbol": "SPY"}], "status": "ok"},
                "funds": {"result": {"list": [{"symbol": "FXAIX"}]}, "status": "ok"},
                "commodities": {"data": [{"symbol": "WTI/USD"}], "status": "ok"},
                "bonds": {"result": {"list": [{"symbol": "US2Y"}]}, "status": "ok"},
            }
        )

        result = service.collect_ranked_symbols(("twelvedata",), client)

        records = result["twelvedata"]
        self.assertEqual(
            [record.symbol for record in records],
            ["AAPL", "BTC/USD", "EUR/USD", "FXAIX", "SHARED", "SPY", "US2Y", "WTI/USD"],
        )
        self.assertEqual(records[0].quote_volume_24h, 0)
        self.assertEqual(
            records[4].source_data,
            {
                "catalog": "stocks",
                "asset": {"symbol": "SHARED", "exchange": "NASDAQ"},
            },
        )
        self.assertEqual(
            client.calls,
            [catalog for catalog, _ in service.TWELVEDATA_CATALOGS],
        )

    def test_twelvedata_api_error_does_not_return_a_partial_catalog(self) -> None:
        client = FakeClient(
            twelvedata_catalogs={
                "stocks": {"data": [{"symbol": "AAPL"}], "status": "ok"},
                "forex_pairs": {"status": "error", "message": "API key invalid"},
            }
        )

        result = service.collect_ranked_symbols(("twelvedata",), client)

        self.assertEqual(result["twelvedata"], [])
        self.assertEqual(client.calls, ["stocks", "forex_pairs"])


class ApiClientTests(unittest.TestCase):
    def test_twelvedata_api_key_is_url_encoded_in_catalog_request(self) -> None:
        response = MagicMock()
        response.__enter__.return_value = response
        response.read.return_value = b'{"data":[],"status":"ok"}'
        with patch("service.urlopen", return_value=response) as mocked_urlopen:
            client = service.ApiClient("test/key value")

            payload = client.get_twelvedata_catalog("forex_pairs")

        request = mocked_urlopen.call_args.args[0]
        parsed_url = urlsplit(request.full_url)
        self.assertEqual(parsed_url.path, "/forex_pairs")
        self.assertEqual(parse_qs(parsed_url.query), {"apikey": ["test/key value"]})
        self.assertEqual(payload, {"data": [], "status": "ok"})


class SymbolStoreTests(unittest.TestCase):
    def test_catalogs_are_isolated_and_snapshots_expose_24h_quote_volume(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            store = service.SymbolStore(Path(directory) / "symbols.db")
            store.replace_source(
                "binance-futures",
                [service.SymbolRecord(1, "BTCUSDT", 12_345.0)],
            )
            store.replace_source(
                "binance-spot",
                [service.SymbolRecord(1, "BTCUSDT", 6_789.0)],
            )
            store.replace_source(
                "binance-futures",
                [service.SymbolRecord(1, "ETHUSDT", 5_000.0)],
            )

            snapshot = store.get_snapshot("binance-futures")

            self.assertEqual(store.get_symbols("binance-futures"), ["ETHUSDT"])
            self.assertEqual(store.get_symbols("binance-spot"), ["BTCUSDT"])
            self.assertEqual(snapshot["records"][0]["quote_volume_24h"], 5_000.0)
            self.assertIsNone(snapshot["records"][0]["price_tick_size"])
            self.assertIsNone(snapshot["records"][0]["source_data"])

    def test_source_data_is_persisted_and_can_be_omitted(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            store = service.SymbolStore(Path(directory) / "symbols.db")
            payload = {"binance_spot_ticker_24h": {"quoteVolume": "123"}}
            store.replace_source(
                "binance-spot",
                [
                    service.SymbolRecord(
                        1,
                        "BTCUSDT",
                        123.0,
                        payload,
                        price_tick_size="0.01000000",
                    )
                ],
            )

            self.assertEqual(
                store.get_snapshot("binance-spot")["records"][0]["price_tick_size"],
                "0.01000000",
            )
            self.assertEqual(
                store.get_snapshot("binance-spot")["records"][0]["source_data"],
                payload,
            )
            self.assertIsNone(
                store.get_snapshot("binance-spot", include_source_data=False)["records"][0]["source_data"]
            )

    def test_existing_source_payloads_backfill_the_normalized_price_tick_size(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            database_path = Path(directory) / "symbols.db"
            with sqlite3.connect(database_path) as connection:
                connection.execute(
                    """
                    CREATE TABLE symbols (
                        source TEXT NOT NULL,
                        rank INTEGER NOT NULL,
                        symbol TEXT NOT NULL,
                        quote_volume_24h REAL NOT NULL DEFAULT 0,
                        source_data_json TEXT,
                        updated_at TEXT NOT NULL,
                        PRIMARY KEY (source, rank)
                    )
                    """
                )
                connection.execute(
                    """
                    INSERT INTO symbols
                        (source, rank, symbol, quote_volume_24h, source_data_json, updated_at)
                    VALUES (?, ?, ?, ?, ?, ?)
                    """,
                    (
                        "binance-spot",
                        1,
                        "BTCUSDT",
                        100.0,
                        json.dumps(
                            {
                                "binance_spot_market": {
                                    "filters": [
                                        {
                                            "filterType": "PRICE_FILTER",
                                            "tickSize": "0.01000000",
                                        }
                                    ]
                                }
                            }
                        ),
                        "2026-01-01",
                    ),
                )
                connection.execute(
                    """
                    CREATE TABLE source_updates (
                        source TEXT PRIMARY KEY,
                        requested_top_n INTEGER NOT NULL,
                        symbol_count INTEGER NOT NULL,
                        updated_at TEXT NOT NULL
                    )
                    """
                )

            store = service.SymbolStore(database_path)

            self.assertEqual(
                store.get_snapshot("binance-spot")["records"][0]["price_tick_size"],
                "0.01000000",
            )

    def test_refresh_snapshot_has_no_top_n_metadata(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            store = service.SymbolStore(Path(directory) / "symbols.db")
            store.replace_source(
                "binance-spot",
                [service.SymbolRecord(1, "BTCUSDT", 123.0)],
            )

            snapshot = store.get_snapshot("binance-spot")
            self.assertNotIn("requested_top_n", snapshot)
            self.assertIsNotNone(snapshot["updated_at"])

    def test_empty_update_does_not_delete_existing_symbols(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            store = service.SymbolStore(Path(directory) / "symbols.db")
            existing = [service.SymbolRecord(1, "BTCUSDT", 100.0)]
            store.replace_source("binance-spot", existing)

            with self.assertRaises(ValueError):
                store.replace_source("binance-spot", [])

            self.assertEqual(store.get_symbols("binance-spot"), ["BTCUSDT"])

    def test_old_schema_migrates_binance_rows_and_drops_unsupported_sources(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            database_path = Path(directory) / "symbols.db"
            with sqlite3.connect(database_path) as connection:
                connection.execute(
                    """
                    CREATE TABLE symbols (
                        source TEXT NOT NULL,
                        rank INTEGER NOT NULL,
                        symbol TEXT NOT NULL,
                        market_cap REAL NOT NULL,
                        provider_id TEXT NOT NULL,
                        network TEXT,
                        pool_address TEXT,
                        updated_at TEXT NOT NULL,
                        PRIMARY KEY (source, rank)
                    )
                    """
                )
                connection.executemany(
                    """
                    INSERT INTO symbols
                        (source, rank, symbol, market_cap, provider_id, network,
                         pool_address, updated_at)
                    VALUES (?, 1, ?, 100.0, 'legacy', NULL, NULL, '2026-01-01')
                    """,
                    [("binance", "BTCUSDT"), ("legacy-provider", "btc")],
                )
                connection.execute(
                    """
                    CREATE TABLE source_updates (
                        source TEXT PRIMARY KEY,
                        requested_top_n INTEGER NOT NULL,
                        symbol_count INTEGER NOT NULL,
                        updated_at TEXT NOT NULL
                    )
                    """
                )
                connection.executemany(
                    "INSERT INTO source_updates VALUES (?, 1, 1, '2026-01-01')",
                    [("binance",), ("legacy-provider",)],
                )

            store = service.SymbolStore(database_path)

            self.assertEqual(store.get_symbols("binance-futures"), ["BTCUSDT"])
            self.assertEqual(store.get_symbols("binance-spot"), [])
            self.assertEqual(store.get_symbols("legacy-provider"), [])
            self.assertEqual(
                store.get_snapshot("binance-futures")["records"][0]["quote_volume_24h"],
                0.0,
            )
            with sqlite3.connect(database_path) as connection:
                sources = connection.execute(
                    "SELECT DISTINCT source FROM symbols ORDER BY source"
                ).fetchall()
                update_columns = {
                    row[1]
                    for row in connection.execute("PRAGMA table_info(source_updates)")
                }
                updates = connection.execute(
                    "SELECT source, symbol_count, updated_at FROM source_updates"
                ).fetchall()
            self.assertEqual(sources, [("binance-futures",)])
            self.assertNotIn("requested_top_n", update_columns)
            self.assertEqual(
                updates,
                [("binance-futures", 1, "2026-01-01")],
            )

    def test_twelvedata_rows_are_preserved_by_schema_migration(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            database_path = Path(directory) / "symbols.db"
            with sqlite3.connect(database_path) as connection:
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
                        (source, rank, symbol, quote_volume_24h, updated_at)
                    VALUES ('twelvedata', 1, 'EUR/USD', 0, '2026-01-01')
                    """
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
                    "INSERT INTO source_updates VALUES ('twelvedata', 1, '2026-01-01')"
                )

            store = service.SymbolStore(database_path)

            self.assertEqual(store.get_symbols("twelvedata"), ["EUR/USD"])
            self.assertEqual(
                store.get_snapshot("twelvedata")["updated_at"],
                "2026-01-01",
            )

    def test_obsolete_metadata_columns_are_removed_before_writing(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            database_path = Path(directory) / "symbols.db"
            with sqlite3.connect(database_path) as connection:
                connection.execute(
                    """
                    CREATE TABLE symbols (
                        source TEXT NOT NULL,
                        rank INTEGER NOT NULL,
                        symbol TEXT NOT NULL,
                        market_cap REAL NOT NULL,
                        provider_id TEXT NOT NULL,
                        network TEXT,
                        pool_address TEXT,
                        updated_at TEXT NOT NULL,
                        PRIMARY KEY (source, rank)
                    )
                    """
                )
            store = service.SymbolStore(database_path)
            with sqlite3.connect(database_path) as connection:
                columns = {
                    row[1] for row in connection.execute("PRAGMA table_info(symbols)")
                }
            self.assertTrue(
                {"market_cap", "provider_id", "network", "pool_address"}.isdisjoint(
                    columns
                )
            )
            store.replace_source(
                "binance-spot",
                [service.SymbolRecord(1, "BTCUSDT", 55.0)],
            )
            self.assertEqual(
                store.get_snapshot("binance-spot")["records"][0]["quote_volume_24h"],
                55.0,
            )


class ConfigurationTests(unittest.TestCase):
    def test_sources_accept_binance_and_twelvedata_catalogs(self) -> None:
        self.assertEqual(
            service.parse_sources(
                "binance-futures,binance-spot,twelvedata,binance-futures"
            ),
            ("binance-futures", "binance-spot", "twelvedata"),
        )
        with self.assertRaisesRegex(Exception, "not-a-source"):
            service.parse_sources("not-a-source")

    def test_default_sources_do_not_require_a_provider_key(self) -> None:
        with patch.dict(os.environ, {}, clear=True):
            args = service.parse_args([])

        self.assertEqual(args.sources, ("binance-futures", "binance-spot"))

    def test_environment_values_and_sources_are_validated(self) -> None:
        with patch.dict(
            os.environ,
            {"SYMBOLS_SOURCES": "binance-spot"},
            clear=True,
        ):
            args = service.parse_args([])
        self.assertEqual(args.sources, ("binance-spot",))

        with self.assertRaises(SystemExit):
            service.parse_args(["--sources", "binance"])
        with self.assertRaises(SystemExit):
            service.parse_args(["--top", "1"])

    def test_twelvedata_requires_an_api_key_only_when_selected(self) -> None:
        with patch.dict(os.environ, {}, clear=True):
            args = service.parse_args(["--sources", "twelvedata"])
            with self.assertRaisesRegex(ValueError, "SYMBOLS_TWELVEDATA_API_KEY"):
                service.create_settings(args)

        with patch.dict(
            os.environ,
            {"SYMBOLS_TWELVEDATA_API_KEY": "test-key"},
            clear=True,
        ):
            settings = service.create_settings(args)

        self.assertEqual(settings.twelve_data_api_key, "test-key")


if __name__ == "__main__":
    unittest.main()
