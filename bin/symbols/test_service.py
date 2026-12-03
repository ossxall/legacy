from __future__ import annotations

import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import service


class FakeClient:
    def __init__(
        self,
        exchange_info: object | None = None,
        pages: dict[int, object] | None = None,
    ) -> None:
        self.exchange_info = exchange_info or {"symbols": []}
        self.pages = pages or {}
        self.requested_pages: list[int] = []

    def get_binance_exchange_info(self) -> object:
        return self.exchange_info

    def get_coingecko_markets_page(self, page: int, vs_currency: str) -> object:
        self.requested_pages.append(page)
        return self.pages.get(page, [])


class CollectRankedSymbolsTests(unittest.TestCase):
    def test_coingecko_symbol_is_kept_exactly_as_returned(self) -> None:
        client = FakeClient(
            pages={
                1: [
                    {"id": "bitcoin", "symbol": "bTc", "market_cap": 10.0},
                    {"id": "no-cap", "symbol": "ignored", "market_cap": None},
                ]
            }
        )

        result = service.collect_ranked_symbols(1, ("coingecko",), "usd", client)

        self.assertEqual(result["coingecko"][0].symbol, "bTc")
        self.assertEqual(result["coingecko"][0].rank, 1)
        self.assertEqual(client.requested_pages, [1])

    def test_binance_contracts_are_ranked_by_market_cap_and_kept_exactly(self) -> None:
        client = FakeClient(
            exchange_info={
                "symbols": [
                    {
                        "symbol": "1000ShIbUsdt",
                        "baseAsset": "1000SHIB",
                        "status": "TRADING",
                        "contractType": "PERPETUAL",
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
                [service.SymbolRecord(1, "btc", 100.0, "bitcoin")],
                1,
            )
            store.replace_source(
                "binance",
                [service.SymbolRecord(1, "ETHUSDT", 50.0, "ethereum")],
                1,
            )

            self.assertEqual(store.get_symbols("binance"), ["ETHUSDT"])
            self.assertEqual(store.get_symbols("coingecko"), ["btc"])

    def test_empty_update_does_not_delete_existing_symbols(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            store = service.SymbolStore(Path(directory) / "symbols.db")
            existing = [service.SymbolRecord(1, "btc", 100.0, "bitcoin")]
            store.replace_source("coingecko", existing, 1)

            with self.assertRaises(ValueError):
                store.replace_source("coingecko", [], 1)

            self.assertEqual(store.get_symbols("coingecko"), ["btc"])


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
