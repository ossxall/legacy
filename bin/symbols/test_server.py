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
            "binance",
            [
                service.SymbolRecord(
                    1,
                    "BTCUSDT",
                    100.0,
                    "bitcoin",
                    source_data={"binance_contract": {"symbol": "BTCUSDT"}},
                ),
                service.SymbolRecord(
                    2,
                    "ETHUSDT",
                    50.0,
                    "ethereum",
                    source_data={"binance_contract": {"symbol": "ETHUSDT"}},
                ),
            ],
            2,
        )
        self.store.replace_source(
            "coingecko",
            [
                service.SymbolRecord(
                    1,
                    "fIgR_HeLoC",
                    100.0,
                    "figure-heloc",
                    source_data={"coingecko_market": {"current_price": 1.25}},
                )
            ],
            1,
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

    def test_lists_coin_symbols_without_changing_their_case(self) -> None:
        response = self.get_json("/symbols?source=coingecko")

        self.assertEqual(response["source"], "coingecko")
        self.assertEqual(response["symbols"], ["fIgR_HeLoC"])
        self.assertEqual(response["count"], 1)
        self.assertEqual(response["requested_top_n"], 1)
        self.assertIsNotNone(response["updated_at"])
        self.assertIsNone(response["records"][0]["source_data"])

    def test_source_can_be_selected_in_the_path(self) -> None:
        response = self.get_json("/symbols/binance")

        self.assertEqual(response["symbols"], ["BTCUSDT", "ETHUSDT"])

    def test_without_source_returns_both_isolated_lists(self) -> None:
        response = self.get_json("/symbols")

        self.assertEqual(response["binance"]["symbols"], ["BTCUSDT", "ETHUSDT"])
        self.assertEqual(response["coingecko"]["symbols"], ["fIgR_HeLoC"])
        self.assertIsNone(response["binance"]["records"][0]["source_data"])
        self.assertIsNone(response["coingecko"]["records"][0]["source_data"])

    def test_source_data_can_be_requested_explicitly(self) -> None:
        for path, source, expected_payload in (
            (
                "/symbols?source=binance&include_source_data=true",
                "binance",
                {"binance_contract": {"symbol": "BTCUSDT"}},
            ),
            (
                "/symbols?source=coingecko&include_source_data=true",
                "coingecko",
                {"coingecko_market": {"current_price": 1.25}},
            ),
        ):
            with self.subTest(path=path):
                response = self.get_json(path)
                self.assertEqual(response["source"], source)
                self.assertEqual(response["records"][0]["source_data"], expected_payload)

    def test_readiness_endpoint_checks_the_store(self) -> None:
        with patch.object(
            self.store,
            "get_snapshot",
            side_effect=AssertionError("readiness must not load symbol snapshots"),
        ):
            self.assertEqual(self.get_json("/readyz"), {"status": "ready"})

    def test_invalid_source_returns_bad_request(self) -> None:
        with self.assertRaises(HTTPError) as error:
            urlopen(f"{self.base_url}/symbols?source=unknown", timeout=5)

        self.assertEqual(error.exception.code, 400)


if __name__ == "__main__":
    unittest.main()
