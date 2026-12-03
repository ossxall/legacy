import unittest

from indicators.squeeze import _mark_divergences, calculate_squeeze


class SqueezeIndicatorTests(unittest.TestCase):
    def test_marks_bullish_divergence_between_momentum_valleys(self):
        rows = divergence_rows(
            values=(0, -2, -1, -1.5, -1),
            lows=(10, 8, 10, 6, 10),
        )

        _mark_divergences(rows, pivot_left=1, pivot_right=1)

        self.assertTrue(rows[3]["bullish_divergence"])
        self.assertEqual(rows[3]["bullish_divergence_from"], 1)
        self.assertFalse(rows[1]["bullish_divergence"])

    def test_marks_bearish_divergence_between_momentum_peaks(self):
        rows = divergence_rows(
            values=(0, 5, 3, 4, 2),
            highs=(10, 12, 10, 15, 10),
        )

        _mark_divergences(rows, pivot_left=1, pivot_right=1)

        self.assertTrue(rows[3]["bearish_divergence"])
        self.assertEqual(rows[3]["bearish_divergence_from"], 1)
        self.assertFalse(rows[1]["bearish_divergence"])

    def test_uses_price_at_momentum_pivot_for_divergence(self):
        bullish = divergence_rows(
            values=(0, -2, -1, -1.5, -1),
            lows=(10, 8, 5, 9, 4),
        )
        bearish = divergence_rows(
            values=(0, 5, 3, 4, 2),
            highs=(10, 12, 15, 11, 18),
        )

        _mark_divergences(bullish, pivot_left=1, pivot_right=1)
        _mark_divergences(bearish, pivot_left=1, pivot_right=1)

        self.assertFalse(bullish[3]["bullish_divergence"])
        self.assertFalse(bearish[3]["bearish_divergence"])

    def test_bollinger_multiplier_is_independent_of_keltner_multiplier(self):
        rows = calculate_squeeze(
            [
                {"high": 11, "low": 9, "close": 10},
                {"high": 21, "low": 19, "close": 20},
            ],
            length=2,
            mult=3.0,
            length_kc=1,
            mult_kc=1.0,
        )

        self.assertEqual(rows[1]["basis"], 15.0)
        self.assertEqual(rows[1]["dev"], 15.0)
        self.assertEqual(rows[1]["upper_bb"], 30.0)
        self.assertEqual(rows[1]["lower_bb"], 0.0)

    def test_keltner_range_matches_true_range_setting(self):
        candles = [
            {"high": 12, "low": 8, "close": 10},
            {"high": 13, "low": 11, "close": 12},
        ]

        with_true_range = calculate_squeeze(
            candles, length=2, length_kc=2, mult_kc=1.0, use_true_range=True
        )
        high_low_only = calculate_squeeze(
            candles, length=2, length_kc=2, mult_kc=1.0, use_true_range=False
        )

        self.assertEqual([row["range"] for row in with_true_range], [4.0, 3.0])
        self.assertEqual(with_true_range[1]["rangema"], 3.5)
        self.assertEqual(with_true_range[1]["upper_kc"], 14.5)
        self.assertEqual(with_true_range[1]["lower_kc"], 7.5)
        self.assertEqual([row["range"] for row in high_low_only], [4.0, 2.0])
        self.assertEqual(high_low_only[1]["rangema"], 3.0)
        self.assertEqual(high_low_only[1]["upper_kc"], 14.0)
        self.assertEqual(high_low_only[1]["lower_kc"], 8.0)

    def test_squeeze_states_follow_strict_band_relationships(self):
        contained = [
            {"high": 11, "low": 9, "close": 10},
            {"high": 11, "low": 9, "close": 10},
        ]
        expanding = [
            {"high": 10, "low": 10, "close": 10},
            {"high": 20, "low": 20, "close": 20},
        ]

        on_row = calculate_squeeze(contained, length=2, length_kc=2)[1]
        off_row = calculate_squeeze(
            expanding, length=2, length_kc=2, mult_kc=1.5
        )[1]
        equal_row = calculate_squeeze(
            expanding, length=2, length_kc=2, mult_kc=2.0
        )[1]

        self.assertTrue(on_row["sqz_on"])
        self.assertFalse(on_row["sqz_off"])
        self.assertFalse(on_row["no_sqz"])
        self.assertEqual(on_row["scolor"], "black")

        self.assertFalse(off_row["sqz_on"])
        self.assertTrue(off_row["sqz_off"])
        self.assertFalse(off_row["no_sqz"])
        self.assertEqual(off_row["scolor"], "gray")

        self.assertFalse(equal_row["sqz_on"])
        self.assertFalse(equal_row["sqz_off"])
        self.assertTrue(equal_row["no_sqz"])
        self.assertEqual(equal_row["scolor"], "blue")

    def test_momentum_uses_linreg_value_at_window_endpoint(self):
        candles = [
            {"high": 20, "low": 0, "close": close}
            for close in (10, 12, 16, 20, 14)
        ]

        rows = calculate_squeeze(candles, length=1, length_kc=3)

        self.assertIsNone(rows[3]["val"])
        self.assertAlmostEqual(rows[4]["val"], 19.0 / 9.0)

    def test_squeeze_rows_always_include_divergence_fields(self):
        rows = calculate_squeeze(
            [{"high": 11, "low": 9, "close": 10}],
            length=1,
            length_kc=1,
        )

        self.assertFalse(rows[0]["bullish_divergence"])
        self.assertIsNone(rows[0]["bullish_divergence_from"])
        self.assertFalse(rows[0]["bearish_divergence"])
        self.assertIsNone(rows[0]["bearish_divergence_from"])

    def test_warmup_matches_pine_na_and_ternary_colors(self):
        row = calculate_squeeze(
            [{"high": 11, "low": 9, "close": 10}],
            length=2,
            length_kc=2,
        )[0]

        self.assertIsNone(row["sqz_on"])
        self.assertIsNone(row["sqz_off"])
        self.assertIsNone(row["no_sqz"])
        self.assertIsNone(row["val"])
        self.assertEqual(row["bcolor"], "maroon")
        self.assertEqual(row["scolor"], "gray")

    def test_rejects_invalid_pivot_widths(self):
        with self.assertRaises(ValueError):
            calculate_squeeze([], pivot_left=0)
        with self.assertRaises(ValueError):
            calculate_squeeze([], pivot_right=True)


def divergence_rows(values, lows=None, highs=None):
    lows = lows or (9,) * len(values)
    highs = highs or (11,) * len(values)
    return [
        {"val": value, "low": low, "high": high}
        for value, low, high in zip(values, lows, highs)
    ]


if __name__ == "__main__":
    unittest.main()
