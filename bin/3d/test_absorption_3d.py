import sqlite3
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

from absorption_3d import (
    BAR_MS,
    TickCollector,
    absorption_points,
    absorption_surface,
    create_figure,
    load_candles,
)


class AbsorptionTests(unittest.TestCase):
    @patch("absorption_3d.sqlite3.connect")
    def test_database_setup_failure_does_not_keep_a_partial_connection(self, connect):
        db = connect.return_value
        db.execute.side_effect = sqlite3.OperationalError("database is locked")
        collector = TickCollector("BTCUSDT", "unused.db")

        with self.assertRaises(sqlite3.OperationalError):
            collector._open_db()

        self.assertIsNone(collector.db)
        db.close.assert_called_once()

    def test_buy_pressure_rejected_near_high_is_sell_absorption(self):
        candle = {
            "time": 0,
            "open": 100.0,
            "close": 99.5,
            "high": 102.0,
            "low": 99.0,
            "buy": 800.0,
            "sell": 200.0,
            "levels": [
                {"price": 101.5, "buy": 500.0, "sell": 10.0},
                {"price": 100.5, "buy": 200.0, "sell": 20.0},
            ],
        }

        events = absorption_points([candle], price_step=0.1)

        self.assertTrue(events)
        self.assertTrue(all(event["kind"] == "buy" for event in events))
        self.assertTrue(all(event["price"] >= 100.5 for event in events))

    def test_sell_pressure_rejected_near_low_is_buy_absorption(self):
        candle = {
            "time": 0,
            "open": 100.0,
            "close": 100.6,
            "high": 101.0,
            "low": 98.0,
            "buy": 200.0,
            "sell": 800.0,
            "levels": [
                {"price": 98.5, "buy": 10.0, "sell": 500.0},
                {"price": 99.2, "buy": 20.0, "sell": 200.0},
            ],
        }

        events = absorption_points([candle], price_step=0.1)

        self.assertTrue(events)
        self.assertTrue(all(event["kind"] == "sell" for event in events))
        self.assertTrue(all(event["price"] <= 99.5 for event in events))

    def test_strong_delta_with_matching_price_progress_is_not_absorption(self):
        candle = {
            "time": 0,
            "open": 100.0,
            "close": 101.0,
            "high": 101.0,
            "low": 100.0,
            "buy": 900.0,
            "sell": 100.0,
            "levels": [{"price": 100.75, "buy": 900.0, "sell": 100.0}],
        }

        self.assertEqual(absorption_points([candle], price_step=0.1), [])

    def test_max_points_caps_events_during_collection(self):
        candle = {
            "time": 0,
            "open": 100.0,
            "close": 100.6,
            "high": 101.0,
            "low": 98.0,
            "buy": 200.0,
            "sell": 800.0,
            "levels": [
                {"price": 98.5, "buy": 10.0, "sell": 500.0},
                {"price": 99.2, "buy": 20.0, "sell": 200.0},
                {"price": 99.4, "buy": 5.0, "sell": 100.0},
            ],
        }

        events = absorption_points([candle], price_step=0.1, max_points=1)

        self.assertEqual(len(events), 1)

    def test_load_candles_uses_utc_five_minute_boundaries(self):
        with tempfile.TemporaryDirectory() as directory:
            db_path = Path(directory) / "ticks.db"
            with sqlite3.connect(db_path) as db:
                db.execute(
                    "CREATE TABLE ticks "
                    "(a INTEGER PRIMARY KEY, T INTEGER, p REAL, q REAL, m INTEGER)"
                )
                db.executemany(
                    "INSERT INTO ticks VALUES (?, ?, ?, ?, ?)",
                    [
                        (1, 10_000, 100.0, 2.0, 0),
                        (2, 20_000, 101.0, 3.0, 1),
                        (3, BAR_MS, 102.0, 4.0, 0),
                    ],
                )

            candles = load_candles(db_path, start_ms=0)

        self.assertEqual(len(candles), 2)
        self.assertEqual(candles[0]["time"], 0)
        self.assertEqual((candles[0]["open"], candles[0]["close"]), (100.0, 101.0))
        self.assertEqual((candles[0]["buy"], candles[0]["sell"]), (2.0, 3.0))
        self.assertEqual(candles[1]["time"], BAR_MS)

    def test_surface_forms_positive_and_negative_relief_by_absorption_side(self):
        candles = [
            {"time": 0, "low": 98.0, "high": 102.0},
            {"time": BAR_MS, "low": 98.0, "high": 102.0},
        ]
        events = [
            {"time": 0, "price": 99.0, "score": 4.0, "kind": "sell"},
            {"time": BAR_MS, "price": 101.0, "score": 3.0, "kind": "buy"},
        ]

        _, relief = absorption_surface(candles, events, price_bins=9)

        self.assertGreater(max(max(row) for row in relief), 0)
        self.assertLess(min(min(row) for row in relief), 0)

    def test_figure_renders_surface_with_contour_lines(self):
        candle = {
            "time": 0,
            "open": 100.0,
            "close": 100.6,
            "high": 101.0,
            "low": 98.0,
            "buy": 200.0,
            "sell": 800.0,
            "levels": [
                {"price": 98.5, "buy": 10.0, "sell": 500.0},
                {"price": 99.2, "buy": 20.0, "sell": 200.0},
            ],
        }
        args = SimpleNamespace(
            symbol="BTCUSDT",
            price_bins=12,
            price_step=0,
            min_strength=0.08,
            max_points=100,
            hours=1,
        )

        figure = create_figure([candle], args, "prueba")

        self.assertEqual(figure.data[0].type, "surface")
        self.assertTrue(figure.data[0].contours.z.show)
        self.assertEqual(len(figure.data[0].z), 1)
        figure.to_json()


if __name__ == "__main__":
    unittest.main()
