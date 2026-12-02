import unittest

from indicators.reversal import find_traps


class FindTrapsTests(unittest.TestCase):
    def test_trap_window_counts_closes_not_wicks(self):
        rows = [
            {
                "close": 10.0,
                "high": 11.0,
                "low": 5.0,
                "upper_band": 10.0,
                "lower_band": 0.0,
            },
            {
                "close": 9.0,
                "high": 11.0,
                "low": 5.0,
                "upper_band": 10.0,
                "lower_band": 0.0,
            },
            {
                "close": 9.0,
                "high": 11.0,
                "low": 5.0,
                "upper_band": 10.0,
                "lower_band": 0.0,
            },
        ]

        find_traps(rows, trap_window=1, signal_gap=1)

        self.assertEqual(rows[2]["raw_bear_trap"], 1)
        self.assertEqual(rows[2]["bear_trap"], 1)


if __name__ == "__main__":
    unittest.main()
