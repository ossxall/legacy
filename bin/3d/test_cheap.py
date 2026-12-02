import sqlite3
import tempfile
import unittest
from contextlib import closing
from pathlib import Path
from types import SimpleNamespace

from cheap.cheap import (
    BAR_MS,
    TickCollector,
    calculate_indicators,
    create_figure,
    create_ohlcv_figure,
    load_bars,
    now_ms,
)


class CheapChartTests(unittest.TestCase):
    def test_load_bars_aggregates_price_and_aggressor_from_aggtrades(self):
        with tempfile.TemporaryDirectory() as directory:
            db_path = Path(directory) / "ticks.db"
            with closing(sqlite3.connect(db_path)) as db, db:
                db.execute(
                    "CREATE TABLE ticks "
                    "(a INTEGER PRIMARY KEY, T INTEGER, p REAL, q REAL, m INTEGER)"
                )
                db.executemany(
                    "INSERT INTO ticks VALUES (?, ?, ?, ?, ?)",
                    [
                        (1, 10_000, 100.0, 2.0, 0),
                        (2, 20_000, 101.0, 3.0, 1),
                        (3, 30_000, 99.0, 4.0, 1),
                        (4, BAR_MS, 102.0, 5.0, 0),
                    ],
                )

            bars = load_bars(db_path, start_ms=0)

        self.assertEqual(len(bars), 2)
        first = bars[0]
        self.assertEqual((first["open"], first["close"]), (100.0, 99.0))
        self.assertEqual((first["high"], first["low"]), (101.0, 99.0))
        self.assertEqual((first["volume"], first["buy"], first["sell"]), (9, 2, 7))
        self.assertEqual(bars[1]["time"], BAR_MS)

    def test_database_open_loads_recent_bars_and_cursor(self):
        with tempfile.TemporaryDirectory() as directory:
            db_path = Path(directory) / "ticks.db"
            bucket = now_ms() // BAR_MS * BAR_MS
            with closing(sqlite3.connect(db_path)) as db, db:
                db.execute(
                    "CREATE TABLE ticks "
                    "(a INTEGER PRIMARY KEY, T INTEGER, p REAL, q REAL, m INTEGER)"
                )
                db.executemany(
                    "INSERT INTO ticks VALUES (?, ?, ?, ?, ?)",
                    [
                        (10, bucket + 10_000, 100.0, 2.0, 0),
                        (11, bucket + 20_000, 101.0, 3.0, 1),
                    ],
                )

            collector = TickCollector("BTCUSDT", db_path)
            try:
                collector._open_db()
                self.assertEqual(collector.next_id, 12)
                self.assertEqual(collector.last_ts, bucket + 20_000)
                self.assertEqual(len(collector.snapshot(0)), 1)
                self.assertEqual(collector.snapshot(0)[0]["sell"], 3.0)
            finally:
                collector._close_db()

    def test_indicators_use_recent_history_and_20_bar_relative_volume(self):
        bars = []
        for index in range(330):
            close = 40_000.0 - index
            volume = 100.0 if index == 329 else 10.0
            bars.append(
                {
                    "time": index * BAR_MS,
                    "open": close + 1.0,
                    "high": close + 2.0,
                    "low": close - 2.0,
                    "close": close,
                    "volume": volume,
                    "buy": 0.0,
                    "sell": volume,
                }
            )

        points = calculate_indicators(bars)

        self.assertTrue(points)
        self.assertEqual(points[-1]["time"], bars[-1]["time"])
        self.assertAlmostEqual(points[-1]["percentile"], 100 / 288)
        self.assertGreater(points[-1]["relative_volume"], 1.5)
        self.assertGreaterEqual(points[-1]["score"], 3)

    def test_expensive_score_mirrors_cheap_conditions(self):
        bars = []
        for index in range(330):
            close = 40_000.0 + index
            volume = 100.0 if index == 329 else 10.0
            bars.append(
                {
                    "time": index * BAR_MS,
                    "open": close - 1.0,
                    "high": close + 2.0,
                    "low": close - 2.0,
                    "close": close,
                    "volume": volume,
                    "buy": volume,
                    "sell": 0.0,
                }
            )

        point = calculate_indicators(bars)[-1]
        figure = create_ohlcv_figure(
            bars, SimpleNamespace(symbol="BTCUSDT"), "prueba"
        )

        self.assertGreaterEqual(point["expensive_score"], 3)
        self.assertGreater(point["expensive_score"], point["score"])
        heatmap = next(trace for trace in figure.data if trace.type == "heatmap")
        heat_values = [value for row in heatmap.z for value in row if value is not None]
        self.assertLess(min(heat_values), 0)

    def test_figure_has_3d_scatter_and_cheap_zone(self):
        bars = []
        for index in range(330):
            close = 40_000.0 - index
            bars.append(
                {
                    "time": index * BAR_MS,
                    "open": close + 1.0,
                    "high": close + 2.0,
                    "low": close - 2.0,
                    "close": close,
                    "volume": 10.0,
                    "buy": 2.0,
                    "sell": 8.0,
                }
            )
        args = SimpleNamespace(symbol="BTCUSDT")

        figure = create_figure(bars, args, "prueba")

        self.assertEqual(figure.data[0].type, "mesh3d")
        self.assertTrue(any(trace.type == "scatter3d" for trace in figure.data))
        self.assertIn("aggTrades USDⓈ-M", figure.layout.title.text)
        figure.to_json()

    def test_ohlcv_chart_has_volume_and_cheap_background_heatmap(self):
        bars = []
        for index in range(330):
            close = 40_000.0 - index
            bars.append(
                {
                    "time": index * BAR_MS,
                    "open": close + 1.0,
                    "high": close + 2.0,
                    "low": close - 2.0,
                    "close": close,
                    "volume": 10.0,
                    "buy": 0.0,
                    "sell": 10.0,
                }
            )
        figure = create_ohlcv_figure(
            bars, SimpleNamespace(symbol="BTCUSDT"), "prueba"
        )

        heatmap = next(trace for trace in figure.data if trace.type == "heatmap")
        heat_values = [value for row in heatmap.z for value in row if value is not None]
        self.assertGreater(max(heat_values), 0)
        self.assertEqual(heatmap.colorbar.ticktext, ("Cara", "Neutral", "Barata"))
        self.assertTrue(any(trace.type == "candlestick" for trace in figure.data))
        self.assertTrue(any(trace.type == "bar" for trace in figure.data))
        self.assertIn("fondo 3D", figure.layout.title.text)
        figure.to_json()


if __name__ == "__main__":
    unittest.main()
