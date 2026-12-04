from __future__ import annotations

from http.server import ThreadingHTTPServer
import json
from pathlib import Path
import tempfile
from threading import Thread
import unittest
from urllib.error import HTTPError
from urllib.request import urlopen
from unittest.mock import patch

import service
import server


class SymbolsServerTests(unittest.TestCase):
    def setUp(self) -> None:
        self.temp_dir = tempfile.TemporaryDirectory()
        self.store = service.SymbolStore(Path(self.temp_dir.name) / "symbols.db")
        self.store.replace_source(
            "binance-futures",
            [
                service.SymbolRecord(
                    1,
                    "BTCUSDT",
                    100.0,
                    source_data={"binance_futures_ticker_24h": {"quoteVolume": "100"}},
                    price_tick_size="0.05000000",
                ),
                service.SymbolRecord(
                    2,
                    "ETHUSDT",
                    50.0,
                    source_data={"binance_futures_ticker_24h": {"quoteVolume": "50"}},
                ),
            ],
        )
        self.store.replace_source(
            "binance-spot",
            [service.SymbolRecord(1, "BTCUSDT", 80.0)],
        )
        self.store.replace_source(
            "twelvedata",
            [
                service.SymbolRecord(
                    1,
                    "EUR/USD",
                    0.0,
                    source_data={"catalog": "forex_pairs"},
                )
            ],
        )
        self.http_server = ThreadingHTTPServer(
            ("127.0.0.1", 0),
            server.make_handler(self.store),
        )
        self.thread = Thread(target=self.http_server.serve_forever, daemon=True)
        self.thread.start()
        self.base_url = f"http://127.0.0.1:{self.http_server.server_port}"

    def tearDown(self) -> None:
        self.http_server.shutdown()
        self.http_server.server_close()
        self.thread.join(timeout=2)
        self.temp_dir.cleanup()

    def get_json(self, path: str) -> object:
        with urlopen(f"{self.base_url}{path}", timeout=5) as response:
            return json.loads(response.read().decode("utf-8"))

    def test_source_can_be_selected_in_the_path(self) -> None:
        response = self.get_json("/symbols/binance-futures")

        self.assertEqual(response["symbols"], ["BTCUSDT", "ETHUSDT"])
        self.assertEqual(response["records"][0]["quote_volume_24h"], 100.0)
        self.assertEqual(response["records"][0]["price_tick_size"], "0.05000000")
        self.assertIsNone(response["records"][0]["source_data"])
        self.assertNotIn("requested_top_n", response)

    def test_twelvedata_source_can_be_selected(self) -> None:
        response = self.get_json("/symbols/twelvedata")

        self.assertEqual(response["source"], "twelvedata")
        self.assertEqual(response["symbols"], ["EUR/USD"])
        self.assertEqual(response["records"][0]["quote_volume_24h"], 0.0)

    def test_without_source_returns_all_catalogs(self) -> None:
        response = self.get_json("/symbols")

        self.assertEqual(
            set(response),
            {"binance-futures", "binance-spot", "twelvedata"},
        )
        self.assertEqual(
            response["binance-futures"]["symbols"],
            ["BTCUSDT", "ETHUSDT"],
        )
        self.assertEqual(response["binance-spot"]["symbols"], ["BTCUSDT"])
        self.assertEqual(response["twelvedata"]["symbols"], ["EUR/USD"])
        self.assertIsNone(response["binance-futures"]["records"][0]["source_data"])

    def test_source_data_can_be_requested_explicitly(self) -> None:
        response = self.get_json(
            "/symbols?source=binance-futures&include_source_data=true"
        )

        self.assertEqual(response["source"], "binance-futures")
        self.assertEqual(
            response["records"][0]["source_data"],
            {"binance_futures_ticker_24h": {"quoteVolume": "100"}},
        )

    def test_symbols_response_is_cached_until_ttl_expires(self) -> None:
        with patch("server.monotonic", side_effect=[100, 159, 160, 161]):
            first = self.get_json("/symbols/binance-futures")
            self.store.replace_source(
                "binance-futures",
                [service.SymbolRecord(1, "SOLUSDT", 25.0)],
            )
            still_cached = self.get_json("/symbols?source=binance-futures")
            refreshed = self.get_json("/symbols/binance-futures")

        self.assertEqual(first["symbols"], ["BTCUSDT", "ETHUSDT"])
        self.assertEqual(still_cached["symbols"], ["BTCUSDT", "ETHUSDT"])
        self.assertEqual(refreshed["symbols"], ["SOLUSDT"])

    def test_unsupported_source_is_not_allowed(self) -> None:
        with self.assertRaises(HTTPError) as error:
            urlopen(f"{self.base_url}/symbols?source=unknown", timeout=5)

        self.assertEqual(error.exception.code, 400)
        payload = json.loads(error.exception.read().decode("utf-8"))
        self.assertEqual(
            payload["allowed_sources"],
            ["binance-futures", "binance-spot", "twelvedata"],
        )

    def test_readiness_endpoint_checks_the_store(self) -> None:
        self.assertEqual(self.get_json("/readyz"), {"status": "ready"})

    def test_invalid_source_returns_bad_request(self) -> None:
        with self.assertRaises(HTTPError) as error:
            urlopen(f"{self.base_url}/symbols?source=unknown", timeout=5)

        self.assertEqual(error.exception.code, 400)


if __name__ == "__main__":
    unittest.main()
