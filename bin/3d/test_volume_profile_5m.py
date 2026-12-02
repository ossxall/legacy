import unittest
from types import SimpleNamespace

import numpy as np

from absorption_3d import BAR_MS
from volume_profile_5m import (
    create_figure,
    create_panel,
    value_area,
    volume_surface,
)


class VolumeProfile5mTests(unittest.TestCase):
    def setUp(self):
        self.candles = [
            {
                "time": 0,
                "open": 100.0,
                "close": 101.0,
                "low": 100.0,
                "high": 102.0,
                "buy": 4.0,
                "sell": 2.0,
                "levels": [
                    {"price": 100.0, "volume": 2.0},
                    {"price": 101.0, "volume": 3.0},
                ],
            },
            {
                "time": 2 * BAR_MS,
                "open": 101.0,
                "close": 102.0,
                "low": 101.0,
                "high": 102.0,
                "buy": 5.0,
                "sell": 1.0,
                "levels": [{"price": 102.0, "volume": 4.0}],
            },
        ]

    def test_surface_has_a_row_for_each_five_minute_bucket(self):
        times, prices, surface = volume_surface(
            self.candles, start_ms=0, end_ms=2 * BAR_MS, price_bins=4
        )

        self.assertEqual(times, [0, BAR_MS, 2 * BAR_MS])
        self.assertEqual(surface.shape, (3, 4))
        self.assertEqual(float(surface[1].sum()), 0.0)
        self.assertAlmostEqual(float(surface.sum()), 9.0)
        self.assertEqual(len(prices), 4)

    def test_value_area_starts_at_the_point_of_control(self):
        prices = np.asarray([1.0, 2.0, 3.0, 4.0])

        poc, vah, val = value_area(np.asarray([1.0, 8.0, 2.0, 1.0]), prices)

        self.assertEqual(poc, 2.0)
        self.assertGreaterEqual(vah, poc)
        self.assertLessEqual(val, poc)

    def test_figures_render_the_profile_and_five_minute_panel(self):
        args = SimpleNamespace(symbol="BTCUSDT", hours=1, price_bins=8)
        figure = create_figure(
            self.candles, args, "prueba", start_ms=0, end_ms=2 * BAR_MS
        )
        panel = create_panel(self.candles, "BTCUSDT", "prueba")

        self.assertEqual(figure.data[0].type, "surface")
        self.assertEqual(len(figure.data[0].z), 3)
        self.assertEqual(len(panel.data), 3)
        figure.to_json()
        panel.to_json()


if __name__ == "__main__":
    unittest.main()
