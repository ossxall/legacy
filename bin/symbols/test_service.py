from __future__ import annotations

import os
from pathlib import Path
import sqlite3
import tempfile
import unittest
from unittest.mock import patch

import service


class FakeClient:
    def __init__(
        self,
        exchange_info: object | None = None,
        pages: dict[int, object] | None = None,
        pools: dict[str, object] | None = None,
        coin_list: object | None = None,
    ) -> None:
        self.exchange_info = exchange_info or {"symbols": []}
        self.pages = pages or {}
        self.pools = pools or {}
        self.coin_list = coin_list
        self.requested_pages: list[int] = []
        self.requested_pool_queries: list[str] = []
        self.coin_list_requests = 0

    def get_binance_exchange_info(self) -> object:
        return self.exchange_info

    def get_coingecko_coin_list(self) -> object:
        self.coin_list_requests += 1
        if self.coin_list is not None:
            return self.coin_list
        return [
            {"id": coin["id"], "symbol": coin["symbol"]}
            for page in self.pages.values()
            if isinstance(page, list)
            for coin in page
            if isinstance(coin, dict)
            and isinstance(coin.get("id"), str)
            and isinstance(coin.get("symbol"), str)
        ]

    def get_coingecko_markets_page(self, page: int, vs_currency: str) -> object:
        self.requested_pages.append(page)
        return self.pages.get(page, [])

    def get_coingecko_pools(self, query: str) -> object:
        self.requested_pool_queries.append(query)
        return self.pools.get(query, {"data": [], "included": []})


class CollectRankedSymbolsTests(unittest.TestCase):
    def test_coingecko_symbol_keeps_the_case_returned_by_the_provider(self) -> None:
        coin = {
            "id": "figure-heloc",
            "symbol": "fIgR_HeLoC",
            "market_cap": 10.0,
            "current_price": 1.25,
            "total_volume": 1234.5,
        }
        client = FakeClient(
            pages={
                1: [
                    coin,
                    {"id": "no-cap", "symbol": "ignored", "market_cap": None},
                ]
            }
        )

        result = service.collect_ranked_symbols(1, ("coingecko",), "usd", client)

        self.assertEqual(result["coingecko"][0].symbol, "fIgR_HeLoC")
        self.assertEqual(result["coingecko"][0].rank, 1)
        self.assertEqual(
            result["coingecko"][0].source_data,
            {"coingecko_market": coin, "coingecko_pools": {"data": [], "included": []}},
        )
        self.assertEqual(client.requested_pages, [1])

    def test_coingecko_catalog_contains_the_full_ranked_coin_symbol_list(self) -> None:
        client = FakeClient(
            pages={
                1: [
                    {"id": "ethereum", "symbol": "eth", "market_cap": 20.0},
                    {"id": "bitcoin", "symbol": "btc", "market_cap": 10.0},
                ]
            }
        )

        result = service.collect_ranked_symbols(
            2,
            ("coingecko",),
            "usd",
            client,
        )

        self.assertEqual([row.symbol for row in result["coingecko"]], ["eth", "btc"])
        self.assertEqual([row.provider_id for row in result["coingecko"]], ["ethereum", "bitcoin"])
        self.assertEqual(client.requested_pool_queries, ["eth", "btc"])

    def test_coingecko_pool_is_matched_by_coin_id_not_just_symbol(self) -> None:
        client = FakeClient(
            pages={
                1: [
                    {"id": "bitcoin", "symbol": "btc", "market_cap": 10.0},
                ]
            },
            pools={
                "btc": {
                    "data": [
                        {
                            "id": "eth_0xwrong",
                            "type": "pool",
                            "attributes": {
                                "address": "0xwrong",
                                "reserve_in_usd": "1000000",
                                "volume_usd": {"h24": "500000"},
                            },
                            "relationships": {
                                "base_token": {"data": {"id": "eth_wrong-token"}}
                            },
                        },
                        {
                            "id": "base_0xbitcoinpool",
                            "type": "pool",
                            "attributes": {
                                "address": "0xbitcoinpool",
                                "reserve_in_usd": "200000",
                                "volume_usd": {"h24": "100000"},
                            },
                            "relationships": {
                                "base_token": {"data": {"id": "base_bitcoin-token"}}
                            },
                        },
                    ],
                    "included": [
                        {
                            "id": "eth_wrong-token",
                            "type": "token",
                            "attributes": {"coingecko_coin_id": "bitcoin-cash"},
                        },
                        {
                            "id": "base_bitcoin-token",
                            "type": "token",
                            "attributes": {"coingecko_coin_id": "bitcoin"},
                        },
                    ],
                }
            },
        )

        result = service.collect_ranked_symbols(1, ("coingecko",), "usd", client)

        self.assertEqual(result["coingecko"][0].network, "base")
        self.assertEqual(result["coingecko"][0].pool_address, "0xbitcoinpool")
        self.assertEqual(
            result["coingecko"][0].source_data["coingecko_pools"],
            client.pools["btc"],
        )

    def test_pool_lookup_failure_does_not_block_ranked_catalogs(self) -> None:
        class FailingPoolClient(FakeClient):
            def get_coingecko_pools(self, query: str) -> object:
                self.requested_pool_queries.append(query)
                raise RuntimeError("CoinGecko Onchain temporalmente no disponible")

        client = FailingPoolClient(
            exchange_info={
                "symbols": [
                    {
                        "symbol": "BTCUSDT",
                        "baseAsset": "BTC",
                        "status": "TRADING",
                        "contractType": "PERPETUAL",
                    }
                ]
            },
            pages={
                1: [
                    {"id": "bitcoin", "symbol": "btc", "market_cap": 100.0},
                ]
            },
        )

        result = service.collect_ranked_symbols(
            1,
            ("binance", "coingecko"),
            "usd",
            client,
        )

        self.assertEqual([row.symbol for row in result["binance"]], ["BTCUSDT"])
        self.assertEqual([row.symbol for row in result["coingecko"]], ["btc"])
        self.assertIsNone(result["coingecko"][0].network)
        self.assertIsNone(result["coingecko"][0].pool_address)
        self.assertIsNone(
            result["coingecko"][0].source_data["coingecko_pools"]
        )


    def test_binance_contracts_are_ranked_by_market_cap_and_kept_exactly(self) -> None:
        client = FakeClient(
            exchange_info={
                "symbols": [
                    {
                        "symbol": "1000ShIbUsdt",
                        "baseAsset": "1000SHIB",
                        "status": "TRADING",
                        "contractType": "PERPETUAL",
                        "filters": [{"filterType": "PRICE_FILTER", "tickSize": "0.01"}],
                    },
                    {
                        "symbol": "NOTTRADING",
                        "baseAsset": "SHIB",
                        "status": "BREAK",
                        "contractType": "PERPETUAL",
                    },
                ]
            },
            pages={
                1: [
                    {"id": "shiba-inu", "symbol": "shib", "market_cap": 50.0},
                    {"id": "lower", "symbol": "other", "market_cap": 10.0},
                ]
            },
        )

        result = service.collect_ranked_symbols(1, ("binance",), "usd", client)

        self.assertEqual(result["binance"][0].symbol, "1000ShIbUsdt")
        self.assertEqual(result["binance"][0].market_cap, 50.0)
        self.assertEqual(
            result["binance"][0].source_data["binance_contract"]["filters"],
            [{"filterType": "PRICE_FILTER", "tickSize": "0.01"}],
        )
        self.assertEqual(
            result["binance"][0].source_data["coingecko_market"]["id"],
            "shiba-inu",
        )

    def test_binance_reads_more_pages_until_top_n_contracts_are_found(self) -> None:
        first_page = [
            {"id": "one", "symbol": "ONE", "market_cap": 30.0},
            {"id": "two", "symbol": "TWO", "market_cap": 20.0},
        ]
        client = FakeClient(
            exchange_info={
                "symbols": [
                    {
                        "symbol": "THREEUSDT",
                        "baseAsset": "THREE",
                        "status": "TRADING",
                        "contractType": "PERPETUAL",
                    }
                ]
            },
            pages={
                1: first_page,
                2: [{"id": "three", "symbol": "three", "market_cap": 10.0}],
            },
        )

        with patch.object(service, "COINS_PER_PAGE", 2):
            result = service.collect_ranked_symbols(1, ("binance",), "usd", client)

        self.assertEqual(client.requested_pages, [1, 2])
        self.assertEqual([row.symbol for row in result["binance"]], ["THREEUSDT"])

    def test_binance_omits_contracts_with_ambiguous_coingecko_tickers(self) -> None:
        client = FakeClient(
            exchange_info={
                "symbols": [
                    {
                        "symbol": "DUPUSDT",
                        "baseAsset": "DUP",
                        "status": "TRADING",
                        "contractType": "PERPETUAL",
                    },
                    {
                        "symbol": "DUPBUSD",
                        "baseAsset": "DUP",
                        "status": "TRADING",
                        "contractType": "PERPETUAL",
                    },
                    {
                        "symbol": "GOODUSDT",
                        "baseAsset": "GOOD",
                        "status": "TRADING",
                        "contractType": "PERPETUAL",
                    },
                ]
            },
            pages={
                1: [
                    {"id": "duplicate-one", "symbol": "dup", "market_cap": 30.0},
                    {"id": "duplicate-two", "symbol": "DUP", "market_cap": 20.0},
                    {"id": "good-coin", "symbol": "good", "market_cap": 10.0},
                ]
            },
        )

        with patch.object(service, "COINS_PER_PAGE", 3):
            result = service.collect_ranked_symbols(1, ("binance",), "usd", client)

        self.assertEqual([row.symbol for row in result["binance"]], ["GOODUSDT"])
        self.assertEqual(result["binance"][0].rank, 1)
        self.assertEqual(result["binance"][0].provider_id, "good-coin")

    def test_binance_checks_ticker_ambiguity_beyond_ranked_market_pages(self) -> None:
        client = FakeClient(
            exchange_info={
                "symbols": [
                    {
                        "symbol": "DUPUSDT",
                        "baseAsset": "DUP",
                        "status": "TRADING",
                        "contractType": "PERPETUAL",
                    },
                    {
                        "symbol": "GOODUSDT",
                        "baseAsset": "GOOD",
                        "status": "TRADING",
                        "contractType": "PERPETUAL",
                    },
                ]
            },
            pages={
                1: [{"id": "duplicate-one", "symbol": "DUP", "market_cap": 30.0}],
                2: [{"id": "duplicate-two", "symbol": "dup", "market_cap": 20.0}],
                3: [{"id": "good-coin", "symbol": "good", "market_cap": 10.0}],
            },
            coin_list=[
                {"id": "duplicate-one", "symbol": "DUP"},
                {"id": "duplicate-two", "symbol": "dup"},
                {"id": "good-coin", "symbol": "good"},
            ],
        )

        with patch.object(service, "COINS_PER_PAGE", 1):
            result = service.collect_ranked_symbols(1, ("binance",), "usd", client)

        self.assertEqual(client.coin_list_requests, 1)
        self.assertEqual(client.requested_pages, [1, 2, 3])
        self.assertEqual([row.symbol for row in result["binance"]], ["GOODUSDT"])
        self.assertEqual(result["binance"][0].provider_id, "good-coin")

    def test_binance_checks_all_aliases_before_associating_a_contract(self) -> None:
        client = FakeClient(
            exchange_info={
                "symbols": [
                    {
                        "symbol": "1000DUPUSDT",
                        "baseAsset": "1000DUP",
                        "status": "TRADING",
                        "contractType": "PERPETUAL",
                    },
                    {
                        "symbol": "GOODUSDT",
                        "baseAsset": "GOOD",
                        "status": "TRADING",
                        "contractType": "PERPETUAL",
                    },
                ]
            },
            pages={
                1: [{"id": "scaled-coin", "symbol": "1000dup", "market_cap": 30.0}],
                2: [{"id": "base-coin", "symbol": "dup", "market_cap": 20.0}],
                3: [{"id": "good-coin", "symbol": "good", "market_cap": 10.0}],
            },
            coin_list=[
                {"id": "scaled-coin", "symbol": "1000dup"},
                {"id": "base-coin", "symbol": "dup"},
                {"id": "good-coin", "symbol": "good"},
            ],
        )

        with patch.object(service, "COINS_PER_PAGE", 1):
            result = service.collect_ranked_symbols(1, ("binance",), "usd", client)

        self.assertEqual(client.requested_pages, [1, 2, 3])
        self.assertEqual([row.symbol for row in result["binance"]], ["GOODUSDT"])

    def test_binance_does_not_rank_when_coin_list_cannot_verify_uniqueness(self) -> None:
        client = FakeClient(
            exchange_info={
                "symbols": [
                    {
                        "symbol": "BTCUSDT",
                        "baseAsset": "BTC",
                        "status": "TRADING",
                        "contractType": "PERPETUAL",
                    }
                ]
            },
            pages={
                1: [{"id": "bitcoin", "symbol": "btc", "market_cap": 100.0}],
            },
            coin_list={"error": "unexpected response"},
        )

        with self.assertRaisesRegex(RuntimeError, r"/coins/list"):
            service.collect_ranked_symbols(1, ("binance",), "usd", client)

        self.assertEqual(client.requested_pages, [])

    def test_binance_stops_when_all_listed_contracts_are_ranked(self) -> None:
        client = FakeClient(
            exchange_info={
                "symbols": [
                    {
                        "symbol": "BTCUSDT",
                        "baseAsset": "BTC",
                        "status": "TRADING",
                        "contractType": "PERPETUAL",
                    }
                ]
            },
            pages={
                1: [
                    {"id": "bitcoin", "symbol": "btc", "market_cap": 100.0},
                    {"id": "ethereum", "symbol": "eth", "market_cap": 50.0},
                ]
            },
        )

        with patch.object(service, "COINS_PER_PAGE", 2):
            result = service.collect_ranked_symbols(1_000, ("binance",), "usd", client)

        self.assertEqual(client.requested_pages, [1])
        self.assertEqual([row.symbol for row in result["binance"]], ["BTCUSDT"])


class SymbolStoreTests(unittest.TestCase):
    def test_replacing_one_source_does_not_change_the_other(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            store = service.SymbolStore(Path(directory) / "symbols.db")
            store.replace_source(
                "binance",
                [service.SymbolRecord(1, "BTCUSDT", 100.0, "bitcoin")],
                1,
            )
            store.replace_source(
                "coingecko",
                [service.SymbolRecord(1, "BTC", 100.0, "bitcoin")],
                1,
            )
            store.replace_source(
                "binance",
                [service.SymbolRecord(1, "ETHUSDT", 50.0, "ethereum")],
                1,
            )

            self.assertEqual(store.get_symbols("binance"), ["ETHUSDT"])
            self.assertEqual(store.get_symbols("coingecko"), ["BTC"])
            self.assertEqual(store.get_snapshot("coingecko")["symbols"], ["BTC"])

    def test_stored_coin_symbols_are_returned_in_their_original_case(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            store = service.SymbolStore(Path(directory) / "symbols.db")
            store.replace_source(
                "coingecko",
                [service.SymbolRecord(1, "eth", 100.0, "ethereum")],
                1,
            )
            self.assertEqual(store.get_symbols("coingecko"), ["eth"])

    def test_snapshot_exposes_persisted_coingecko_pool_metadata(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            store = service.SymbolStore(Path(directory) / "symbols.db")
            store.replace_source(
                "coingecko",
                [
                    service.SymbolRecord(
                        1,
                        "BTC",
                        100.0,
                        "bitcoin",
                        "eth",
                        "0x1234",
                    )
                ],
                1,
            )

            snapshot = store.get_snapshot("coingecko")

            self.assertEqual(snapshot["symbols"], ["BTC"])
            self.assertEqual(
                snapshot["records"],
                [
                    {
                        "rank": 1,
                        "symbol": "BTC",
                        "market_cap": 100.0,
                        "provider_id": "bitcoin",
                        "network": "eth",
                        "pool_address": "0x1234",
                        "source_data": None,
                    }
                ],
            )

    def test_snapshot_persists_and_returns_source_api_data(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            store = service.SymbolStore(Path(directory) / "symbols.db")
            source_data = {
                "coingecko_market": {
                    "id": "bitcoin",
                    "current_price": 65_000,
                    "market_cap_rank": 1,
                },
                "coingecko_pools": {"data": [{"id": "eth_0x1234"}], "included": []},
            }
            store.replace_source(
                "coingecko",
                [
                    service.SymbolRecord(
                        1,
                        "BTC",
                        100.0,
                        "bitcoin",
                        source_data=source_data,
                    )
                ],
                1,
            )

            snapshot = store.get_snapshot("coingecko")

            self.assertEqual(snapshot["records"][0]["source_data"], source_data)

    def test_snapshot_can_skip_large_source_data_payloads(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            database_path = Path(directory) / "symbols.db"
            store = service.SymbolStore(database_path)
            store.replace_source(
                "coingecko",
                [
                    service.SymbolRecord(
                        1,
                        "BTC",
                        100.0,
                        "bitcoin",
                        source_data={"large": "payload"},
                    )
                ],
                1,
            )
            with sqlite3.connect(database_path) as connection:
                connection.execute(
                    "UPDATE symbols SET source_data_json = 'not-json' WHERE source = 'coingecko'"
                )

            snapshot = store.get_snapshot("coingecko", include_source_data=False)

            self.assertIsNone(snapshot["records"][0]["source_data"])
            store.check_ready()

    def test_existing_database_is_migrated_with_empty_pool_columns(self) -> None:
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
                        updated_at TEXT NOT NULL,
                        PRIMARY KEY (source, rank)
                    )
                    """
                )
                connection.execute(
                    """
                    INSERT INTO symbols
                        (source, rank, symbol, market_cap, provider_id, updated_at)
                    VALUES ('coingecko', 1, 'btc', 100.0, 'bitcoin', '2026-01-01')
                    """
                )

            store = service.SymbolStore(database_path)

            self.assertEqual(store.get_symbols("coingecko"), ["btc"])
            self.assertEqual(
                store.get_snapshot("coingecko")["records"][0]["network"],
                None,
            )
            self.assertIsNone(
                store.get_snapshot("coingecko")["records"][0]["source_data"]
            )

    def test_empty_update_does_not_delete_existing_symbols(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            store = service.SymbolStore(Path(directory) / "symbols.db")
            existing = [service.SymbolRecord(1, "BTC", 100.0, "bitcoin")]
            store.replace_source("coingecko", existing, 1)

            with self.assertRaises(ValueError):
                store.replace_source("coingecko", [], 1)

            self.assertEqual(store.get_symbols("coingecko"), ["BTC"])


class ConfigurationTests(unittest.TestCase):
    def test_load_dotenv_supports_shallow_container_paths(self) -> None:
        with patch.object(service, "__file__", "/app/service.py"):
            service.load_dotenv()

    def test_environment_values_are_parsed_and_zero_delay_is_allowed(self) -> None:
        with patch.dict(
            os.environ,
            {
                "SYMBOLS_TOP_N": "42",
                "SYMBOLS_SOURCES": "coingecko",
                "COINGECKO_REQUEST_DELAY_SECONDS": "0",
            },
        ):
            args = service.parse_args([])

        self.assertEqual(args.top, 42)
        self.assertEqual(args.sources, ("coingecko",))
        self.assertEqual(args.request_delay, 0)


if __name__ == "__main__":
    unittest.main()
