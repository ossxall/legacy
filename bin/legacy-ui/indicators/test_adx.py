import math
import unittest

from indicators.adx import _mark_downward_reversals, calculate_adx


class CalculateAdxTests(unittest.TestCase):
    def test_outputs_start_at_wilder_lookbacks(self):
        rows = calculate_adx(rising_candles(20), timeperiod=5)

        self.assertTrue(all(row["plus_di"] is None for row in rows[:5]))
        self.assertTrue(all(row["minus_di"] is None for row in rows[:5]))
        self.assertTrue(all(row["adx"] is None for row in rows[:9]))
        self.assertEqual(rows[5]["plus_di"], 50.0)
        self.assertEqual(rows[5]["minus_di"], 0.0)
        self.assertEqual(rows[9]["adx"], 100.0)
        self.assertEqual(rows[-1]["adx"], 100.0)

    def test_flat_prices_do_not_divide_by_zero(self):
        candles = [{"high": 10.0, "low": 10.0, "close": 10.0}] * 20
        rows = calculate_adx(candles, timeperiod=5)

        self.assertEqual(rows[5]["plus_di"], 0.0)
        self.assertEqual(rows[5]["minus_di"], 0.0)
        self.assertEqual(rows[9]["adx"], 0.0)

    def test_preserves_candle_fields(self):
        candles = rising_candles(20)
        rows = calculate_adx(candles, timeperiod=3)

        self.assertEqual(rows[4]["timestamp"], candles[4]["timestamp"])

    def test_marks_downward_reversals_at_adx_peaks(self):
        rows = [
            {
                "adx": value,
                "downward_reversal": False,
                "downward_reversal_above_keylevel": False,
            }
            for value in (None, None, 10.0, 12.0, 15.0, 15.0, 14.0, 13.0, 16.0, 14.0)
        ]
        _mark_downward_reversals(rows)

        reversals = [
            index for index, row in enumerate(rows) if row["downward_reversal"]
        ]
        self.assertEqual(reversals, [5, 8])

    def test_marks_only_reversals_with_peak_above_keylevel(self):
        rows = [
            {
                "adx": value,
                "downward_reversal": False,
                "downward_reversal_above_keylevel": False,
            }
            for value in (None, None, 10.0, 19.0, 21.0, 20.0, 18.0)
        ]
        _mark_downward_reversals(rows)

        reversals_above_keylevel = [
            index
            for index, row in enumerate(rows)
            if row["downward_reversal_above_keylevel"]
        ]
        self.assertEqual(reversals_above_keylevel, [4])

    def test_rejects_invalid_periods_and_prices(self):
        for period in (True, 1, 100_001, 2.5):
            with self.subTest(period=period):
                with self.assertRaises(ValueError):
                    calculate_adx([], timeperiod=period)

        invalid_candles = [
            {"high": math.inf, "low": 1.0, "close": 1.0},
            {"high": 1.0, "low": 2.0, "close": 1.5},
            {"high": 2.0, "low": 1.0},
        ]
        for candle in invalid_candles:
            with self.subTest(candle=candle):
                with self.assertRaises(ValueError):
                    calculate_adx([candle])


def rising_candles(count):
    return [
        {
            "timestamp": index,
            "high": 101.0 + index,
            "low": 99.0 + index,
            "close": 100.0 + index,
        }
        for index in range(count)
    ]


if __name__ == "__main__":
    unittest.main()
