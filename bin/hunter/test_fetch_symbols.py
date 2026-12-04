from __future__ import annotations

import json
import unittest
from unittest.mock import patch

import fetch_symbols


class FetchSymbolsTests(unittest.TestCase):
    def test_parse_catalogs_returns_both_markets_in_service_order(self) -> None:
        payload = {
            "binance-futures": {"symbols": ["BTCUSDT", "ETHUSDT"]},
            "binance-spot": {"symbols": ["ETHUSDT", "BTCUSDT"]},
        }

        self.assertEqual(
            fetch_symbols.parse_catalogs(payload),
            {
                "binance-futures": ["BTCUSDT", "ETHUSDT"],
                "binance-spot": ["ETHUSDT", "BTCUSDT"],
            },
        )

    def test_parse_catalogs_rejects_missing_or_invalid_catalogs(self) -> None:
        with self.assertRaisesRegex(RuntimeError, "binance-spot"):
            fetch_symbols.parse_catalogs(
                {"binance-futures": {"symbols": ["BTCUSDT"]}}
            )

        with self.assertRaisesRegex(RuntimeError, "lista válida"):
            fetch_symbols.parse_catalogs(
                {
                    "binance-futures": {"symbols": ["BTCUSDT", None]},
                    "binance-spot": {"symbols": []},
                }
            )

    @patch("fetch_symbols.urlopen")
    def test_fetch_symbols_decodes_endpoint_response(self, urlopen_mock) -> None:
        payload = {
            "binance-futures": {"symbols": ["BTCUSDT"]},
            "binance-spot": {"symbols": ["ETHUSDT"]},
        }
        response = urlopen_mock.return_value.__enter__.return_value
        response.read.return_value = json.dumps(payload).encode("utf-8")

        catalogs = fetch_symbols.fetch_symbols("http://symbols.test/symbols")

        self.assertEqual(catalogs["binance-futures"], ["BTCUSDT"])
        self.assertEqual(catalogs["binance-spot"], ["ETHUSDT"])
        urlopen_mock.assert_called_once()


if __name__ == "__main__":
    unittest.main()
