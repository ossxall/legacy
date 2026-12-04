from __future__ import annotations

import json
from pathlib import Path
import tempfile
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
                "twelvedata": [],
            },
        )

    def test_parse_catalogs_includes_optional_twelve_data_catalog(self) -> None:
        catalogs = fetch_symbols.parse_catalogs(
            {
                "binance-futures": {"symbols": ["BTCUSDT"]},
                "binance-spot": {"symbols": ["ETHUSDT"]},
                "twelvedata": {"symbols": ["EUR/USD", "USD/JPY"]},
            }
        )

        self.assertEqual(catalogs["twelvedata"], ["EUR/USD", "USD/JPY"])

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

    def test_load_twelvedata_pairs_parses_lines_and_ignores_duplicates(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "pairs.txt"
            path.write_text(
                "\n# pares habilitados\nEUR/USD\nUSD/JPY\neur/usd\n",
                encoding="utf-8",
            )

            pairs = fetch_symbols.load_twelvedata_pairs(path)

        self.assertEqual(pairs, ["EUR/USD", "USD/JPY"])

    def test_default_pair_file_is_hunter_forex_txt(self) -> None:
        pairs = fetch_symbols.load_twelvedata_pairs()

        self.assertIn("EUR/USD", pairs)
        self.assertIn("NZD/CAD", pairs)

    def test_filter_twelvedata_catalog_keeps_only_available_allowed_pairs(self) -> None:
        catalogs = {
            "binance-futures": ["BTCUSDT"],
            "binance-spot": ["ETHUSDT"],
            "twelvedata": ["GBP/USD", "EUR/USD", "USD/JPY"],
        }

        filtered = fetch_symbols.filter_twelvedata_catalog(
            catalogs,
            ["USD/JPY", "EUR/USD", "AUD/USD"],
        )

        self.assertEqual(filtered["binance-futures"], ["BTCUSDT"])
        self.assertEqual(filtered["binance-spot"], ["ETHUSDT"])
        self.assertEqual(filtered["twelvedata"], ["USD/JPY", "EUR/USD"])

    def test_filter_twelvedata_entries_also_restricts_persisted_catalogs(self) -> None:
        entries = [
            ("binance-spot", "BTCUSDT"),
            ("twelvedata", "EUR/USD"),
            ("twelvedata", "AAPL"),
        ]

        self.assertEqual(
            fetch_symbols.filter_twelvedata_entries(entries, ["EUR/USD"]),
            [("binance-spot", "BTCUSDT"), ("twelvedata", "EUR/USD")],
        )


if __name__ == "__main__":
    unittest.main()
