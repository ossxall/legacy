from __future__ import annotations

import json
import unittest
from unittest.mock import patch

import coingecko


class CoinGeckoTests(unittest.TestCase):
    def test_ranks_known_assets_first_and_keeps_all_other_symbols(self) -> None:
        entries = [
            ("binance-futures", "MISSINGUSDT"),
            ("binance-spot", "ETHBTC"),
            ("binance-futures", "BTCUSDT"),
            ("binance-spot", "OTHERUSDT"),
            ("binance-spot", "ETHUSDT"),
        ]
        markets = [
            {"symbol": "btc", "market_cap_rank": 1},
            {"symbol": "eth", "market_cap_rank": 2},
        ]

        self.assertEqual(
            coingecko.rank_entries(entries, markets=markets),
            [
                ("binance-futures", "BTCUSDT"),
                ("binance-spot", "ETHBTC"),
                ("binance-spot", "ETHUSDT"),
                ("binance-futures", "MISSINGUSDT"),
                ("binance-spot", "OTHERUSDT"),
            ],
        )

    def test_extracts_base_asset_from_delivery_and_quote_suffixes(self) -> None:
        self.assertEqual(coingecko.base_asset("BTCUSDT"), "BTC")
        self.assertEqual(coingecko.base_asset("ETHBTC"), "ETH")
        self.assertEqual(coingecko.base_asset("BTCUSDT_240628"), "BTC")
        self.assertEqual(coingecko.base_asset("BTC"), "BTC")

    @patch("coingecko.urlopen")
    def test_fetch_markets_decodes_coingecko_response(self, urlopen_mock) -> None:
        markets = [{"name": "Bitcoin", "symbol": "btc", "market_cap": 1}]
        response = urlopen_mock.return_value.__enter__.return_value
        response.read.return_value = json.dumps(markets).encode("utf-8")

        self.assertEqual(coingecko.fetch_markets(), markets)
        urlopen_mock.assert_called_once()


if __name__ == "__main__":
    unittest.main()
