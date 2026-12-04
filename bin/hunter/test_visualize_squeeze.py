from __future__ import annotations

import json
import os
from pathlib import Path
import sys
import tempfile
from types import ModuleType, SimpleNamespace
import unittest
from unittest.mock import Mock, patch
from urllib.parse import parse_qs, urlsplit

import visualize_squeeze


class VisualizeSqueezeTests(unittest.TestCase):
    def test_env_file_loads_defaults_without_overriding_exported_values(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            env_path = Path(temp_dir) / ".env.dev"
            env_path.write_text(
                "HUNTER_MODE=test\nUI_MARKET_URL='http://market.test'\n",
                encoding="utf-8",
            )
            with patch.dict(os.environ, {"HUNTER_MODE": "normal"}, clear=True):
                visualize_squeeze.load_env_file(env_path)

                self.assertEqual(os.environ["HUNTER_MODE"], "normal")
                self.assertEqual(os.environ["UI_MARKET_URL"], "http://market.test")

    def test_parse_args_supports_normal_telegram_mode(self) -> None:
        args = visualize_squeeze.parse_args(
            [
                "--mode",
                "normal",
                "--interval-seconds",
                "60",
                "--subscriber-poll-seconds",
                "5",
            ]
        )

        self.assertEqual(args.mode, "normal")
        self.assertEqual(args.interval_seconds, 60)
        self.assertEqual(args.subscriber_poll_seconds, 5)

    def test_test_mode_passes_timeout_to_symbol_catalog_ui(self) -> None:
        matplotlib = ModuleType("matplotlib")
        matplotlib.__path__ = []
        matplotlib.use = Mock()
        pyplot = ModuleType("matplotlib.pyplot")
        pyplot.style = SimpleNamespace(use=Mock())
        dates = ModuleType("matplotlib.dates")
        matplotlib.pyplot = pyplot
        matplotlib.dates = dates
        catalogs = {
            "binance-futures": [],
            "binance-spot": [],
            "twelvedata": ["EUR/USD", "AAPL"],
        }

        with (
            patch.dict(
                sys.modules,
                {
                    "matplotlib": matplotlib,
                    "matplotlib.pyplot": pyplot,
                    "matplotlib.dates": dates,
                },
            ),
            patch.object(visualize_squeeze, "load_env_file"),
            patch.object(
                visualize_squeeze.fetch_symbols,
                "fetch_symbols",
                return_value=catalogs,
            ),
            patch.object(
                visualize_squeeze.fetch_symbols,
                "load_twelvedata_pairs",
                return_value=["EUR/USD"],
            ),
            patch.object(visualize_squeeze, "_plot_symbol_catalog") as plot_ui,
        ):
            result = visualize_squeeze.main(
                [
                    "--mode",
                    "test",
                    "--market-url",
                    "http://market.test",
                    "--limit",
                    "75",
                    "--timeout",
                    "17",
                ]
            )

        self.assertEqual(result, 0)
        plot_ui.assert_called_once_with(
            {
                "binance-futures": [],
                "binance-spot": [],
                "twelvedata": ["EUR/USD"],
            },
            "http://market.test",
            75,
            17.0,
            pyplot,
            dates,
        )

    def test_detects_red_valley_color_change(self) -> None:
        rows = [
            {"val": -1.0, "bcolor": "red"},
            {"val": -2.0, "bcolor": "red"},
            {"val": -3.0, "bcolor": "red"},
            {"val": 0.5, "bcolor": "green"},
        ]

        self.assertEqual(
            visualize_squeeze._detect_color_change_signal(rows),
            "valle rojo",
        )

    def test_ignores_old_red_valley_when_current_valley_is_still_red(self) -> None:
        rows = [
            {"val": -1.0, "bcolor": "red"},
            {"val": -0.5, "bcolor": "maroon"},
            {"val": 0.5, "bcolor": "lime"},
            {"val": 1.0, "bcolor": "green"},
            {"val": -1.0, "bcolor": "red"},
            {"val": -2.0, "bcolor": "red"},
        ]

        self.assertIsNone(visualize_squeeze._detect_color_change_signal(rows))

    def test_requires_all_bars_in_active_red_valley_to_be_red(self) -> None:
        rows = [
            {"val": -1.0, "bcolor": "red"},
            {"val": -0.5, "bcolor": "maroon"},
            {"val": -1.0, "bcolor": "red"},
            {"val": 0.5, "bcolor": "lime"},
        ]

        self.assertIsNone(visualize_squeeze._detect_color_change_signal(rows))

    def test_detects_green_valley_color_change(self) -> None:
        rows = [
            {"val": 1.0, "bcolor": "lime"},
            {"val": 2.0, "bcolor": "lime"},
            {"val": 3.0, "bcolor": "lime"},
            {"val": 2.5, "bcolor": "green"},
        ]

        self.assertEqual(
            visualize_squeeze._detect_color_change_signal(rows),
            "valle verde",
        )

    def test_detects_current_red_valley_even_if_same_pattern_appeared_earlier(self) -> None:
        rows = [
            {"val": -1.0, "bcolor": "red"},
            {"val": -2.0, "bcolor": "red"},
            {"val": 0.5, "bcolor": "lime"},
            {"val": -1.0, "bcolor": "red"},
            {"val": -2.0, "bcolor": "red"},
            {"val": 0.5, "bcolor": "green"},
        ]

        self.assertEqual(
            visualize_squeeze._detect_color_change_signal(rows),
            "valle rojo",
        )

    def test_detects_current_red_valley_after_an_earlier_green_valley(self) -> None:
        rows = [
            {"val": 1.0, "bcolor": "lime"},
            {"val": 0.5, "bcolor": "green"},
            {"val": -1.0, "bcolor": "red"},
            {"val": -2.0, "bcolor": "red"},
            {"val": 0.5, "bcolor": "lime"},
        ]

        self.assertEqual(
            visualize_squeeze._detect_color_change_signal(rows),
            "valle rojo",
        )

    def test_detection_range_excludes_the_previous_valley(self) -> None:
        rows = [
            {"val": 1.0, "bcolor": "lime"},
            {"val": 0.5, "bcolor": "green"},
            {"val": -1.0, "bcolor": "red"},
            {"val": -2.0, "bcolor": "red"},
            {"val": 0.5, "bcolor": "green"},
        ]

        self.assertEqual(
            visualize_squeeze._color_change_detection(rows),
            ("valle rojo", 2, 4),
        )

    def test_active_range_is_available_before_the_signal_is_confirmed(self) -> None:
        rows = [
            {"val": 1.0, "bcolor": "lime"},
            {"val": 0.5, "bcolor": "green"},
            {"val": -1.0, "bcolor": "red"},
            {"val": -2.0, "bcolor": "red"},
        ]

        self.assertEqual(visualize_squeeze._active_valley_range(rows), (2, 3))
        self.assertIsNone(visualize_squeeze._detect_color_change_signal(rows))

    def test_example_ohlcv_triggers_the_red_valley_signal_on_last_bar(self) -> None:
        chart = visualize_squeeze._make_example_chart()

        self.assertEqual(len(chart["candles"]), 60)
        self.assertEqual(
            visualize_squeeze._detect_color_change_signal(chart["indicators"]),
            "valle rojo",
        )
        self.assertEqual(chart["example_signal"], "valle rojo")
        detection = visualize_squeeze._color_change_detection(chart["indicators"])
        self.assertEqual(detection[0], "valle rojo")
        self.assertEqual(detection[2], len(chart["indicators"]) - 1)
        self.assertTrue(
            all(
                row["bcolor"] == "red"
                for row in chart["indicators"][detection[1] : detection[2]]
            )
        )
        self.assertIn(chart["indicators"][detection[2]]["bcolor"], ("lime", "green"))

    def test_ignores_color_changes_without_a_valid_turning_pattern(self) -> None:
        cases = (
            [],
            [{"val": -2.0, "bcolor": "red"}],
            [
                {"val": 1.5, "bcolor": "green"},
                {"val": 2.0, "bcolor": "lime"},
            ],
            [
                {"val": -2.0, "bcolor": "red"},
                {"val": 0.5, "bcolor": "maroon"},
            ],
            [
                {"val": None, "bcolor": "red"},
                {"val": -1.5, "bcolor": "maroon"},
            ],
        )

        for rows in cases:
            with self.subTest(rows=rows):
                self.assertIsNone(
                    visualize_squeeze._detect_color_change_signal(rows)
                )

    def test_parse_market_candles_validates_and_preserves_rows(self) -> None:
        candles = [
            {
                "open_time": 1_700_000_000_000,
                "open": "100",
                "high": "110",
                "low": "90",
                "close": "105",
                "volume": "12.5",
            }
        ]

        self.assertEqual(
            visualize_squeeze.parse_market_candles({"candles": candles}),
            candles,
        )

    def test_parse_market_candles_rejects_invalid_values(self) -> None:
        with self.assertRaisesRegex(RuntimeError, "campos OHLCV"):
            visualize_squeeze.parse_market_candles(
                {"candles": [{"open_time": 1, "close": "10"}]}
            )
        with self.assertRaisesRegex(RuntimeError, "no finitos"):
            visualize_squeeze.parse_market_candles(
                {
                    "candles": [
                        {
                            "open_time": 1,
                            "open": "1",
                            "high": "nan",
                            "low": "0",
                            "close": "1",
                            "volume": "1",
                        }
                    ]
                }
            )

    @patch("visualize_squeeze.urlopen")
    def test_fetch_market_candles_requests_selected_market_and_timeframe(
        self,
        urlopen_mock,
    ) -> None:
        payload = {
            "candles": [
                {
                    "open_time": 1_700_000_000_000,
                    "open": "100",
                    "high": "110",
                    "low": "90",
                    "close": "105",
                    "volume": "12.5",
                }
            ]
        }
        response = urlopen_mock.return_value.__enter__.return_value
        response.read.return_value = json.dumps(payload).encode("utf-8")

        candles = visualize_squeeze.fetch_market_candles(
            "http://market.test/",
            "binance-spot",
            "BTCUSDT",
            timeframe="4h",
            limit=250,
        )

        request = urlopen_mock.call_args.args[0]
        self.assertEqual(urlsplit(request.full_url).path, "/live/market/klines")
        self.assertEqual(
            parse_qs(urlsplit(request.full_url).query),
            {
                "symbol": ["BTCUSDT"],
                "timeframe": ["4h"],
                "limit": ["250"],
                "source": ["binance-spot"],
            },
        )
        self.assertEqual(len(candles), 1)

    @patch("visualize_squeeze.urlopen", side_effect=TimeoutError("timed out"))
    def test_fetch_market_candles_reports_timeout_duration(self, _urlopen_mock) -> None:
        with self.assertRaisesRegex(
            visualize_squeeze.MarketTimeoutError,
            "timeout esperando.*2 s",
        ):
            visualize_squeeze.fetch_market_candles(
                "http://market.test",
                "binance-futures",
                "BTCUSDT",
                timeout=2,
            )

if __name__ == "__main__":
    unittest.main()
