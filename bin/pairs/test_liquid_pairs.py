from datetime import datetime, timedelta, timezone
import unittest
from zoneinfo import ZoneInfo

from liquid_pairs import matching_quote_volumes, normalize_country
from market_schedule import _forex_is_open, format_market_recommendations


class LiquidPairsTests(unittest.TestCase):
    def test_country_normalization_removes_accents(self):
        self.assertEqual(normalize_country("  ESPAÑA "), "espana")

    def test_matching_volumes_use_local_weekday_hour_and_closed_candles(self):
        local_timezone = ZoneInfo("America/Bogota")
        target = datetime(2026, 3, 16, 14, tzinfo=local_timezone)  # lunes
        now_utc = target.astimezone(timezone.utc) + timedelta(minutes=10)

        def candle(local_open, quote_volume, close_offset_ms=3_599_999):
            open_utc = local_open.astimezone(timezone.utc)
            open_ms = int(open_utc.timestamp() * 1000)
            return [open_ms, "0", "0", "0", "0", "0", open_ms + close_offset_ms, quote_volume]

        klines = [
            candle(target - timedelta(days=7), "100"),
            candle(target - timedelta(days=14), "200"),
            candle(target - timedelta(days=21), "300"),
            candle(target - timedelta(days=1), "900"),  # día distinto
            candle(target, "1000"),  # vela de la hora consultada aún abierta
        ]

        self.assertEqual(
            matching_quote_volumes(klines, target, now_utc, local_timezone),
            [100.0, 200.0, 300.0],
        )

    def test_closed_candle_at_the_selected_hour_is_included(self):
        local_timezone = ZoneInfo("America/Bogota")
        target = datetime(2026, 3, 16, 14, tzinfo=local_timezone)
        open_utc = target.astimezone(timezone.utc)
        open_ms = int(open_utc.timestamp() * 1000)
        candle = [
            open_ms,
            "0",
            "0",
            "0",
            "0",
            "0",
            open_ms + 3_599_999,
            "123",
        ]

        self.assertEqual(
            matching_quote_volumes(
                [candle],
                target,
                target.astimezone(timezone.utc) + timedelta(hours=1),
                local_timezone,
            ),
            [123.0],
        )

    def test_forex_week_open_and_close(self):
        cot = ZoneInfo("America/Bogota")
        self.assertFalse(_forex_is_open(datetime(2026, 12, 6, 16, 59, tzinfo=cot)))
        self.assertTrue(_forex_is_open(datetime(2026, 12, 6, 17, 0, tzinfo=cot)))
        self.assertFalse(_forex_is_open(datetime(2026, 12, 12, 12, 0, tzinfo=cot)))
        self.assertTrue(_forex_is_open(datetime(2026, 12, 11, 16, 59, tzinfo=cot)))
        self.assertFalse(_forex_is_open(datetime(2026, 12, 11, 17, 0, tzinfo=cot)))

    def test_us_dst_moves_new_york_overlap_in_colombia_time(self):
        cot = ZoneInfo("America/Bogota")
        before_us_dst = datetime(2027, 3, 8, 7, 30, tzinfo=cot)
        after_us_dst = datetime(2027, 3, 15, 7, 30, tzinfo=cot)

        self.assertNotIn(
            "Solape Londres–Nueva York",
            format_market_recommendations(before_us_dst),
        )
        self.assertIn(
            "Solape Londres–Nueva York",
            format_market_recommendations(after_us_dst),
        )

    def test_schedule_requires_timezone_aware_datetime(self):
        with self.assertRaises(ValueError):
            format_market_recommendations(datetime(2026, 12, 1, 8, 0))

    def test_crypto_weekend_window_starts_at_friday_fx_close(self):
        cot = ZoneInfo("America/Bogota")
        schedule = format_market_recommendations(
            datetime(2026, 12, 11, 17, 0, tzinfo=cot)
        )
        self.assertIn("fin de semana: suele bajar la liquidez", schedule)


if __name__ == "__main__":
    unittest.main()
