import unittest

from indicators.squeeze import _mark_divergences, calculate_squeeze


class SqueezeDivergenceTests(unittest.TestCase):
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
