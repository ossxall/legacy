import sqlite3
import unittest
from datetime import datetime, timezone
from email.utils import format_datetime

from collector_utils import prune_old_ticks, retry_after_seconds


class CollectorUtilsTests(unittest.TestCase):
    def test_retry_after_accepts_seconds_and_invalid_values(self):
        self.assertEqual(retry_after_seconds("12"), 12.0)
        self.assertEqual(retry_after_seconds("0"), 1.0)
        self.assertEqual(retry_after_seconds("invalid", default=7), 7)
        self.assertEqual(retry_after_seconds(None, default=9), 9)

    def test_retry_after_accepts_http_date(self):
        now = datetime(2026, 1, 1, tzinfo=timezone.utc)
        value = format_datetime(datetime(2026, 1, 1, 0, 2, tzinfo=timezone.utc), usegmt=True)

        self.assertEqual(retry_after_seconds(value, now=now), 120.0)

    def test_prune_old_ticks_is_batched_and_preserves_recent_rows(self):
        with sqlite3.connect(":memory:") as db:
            db.execute(
                "CREATE TABLE ticks (a INTEGER PRIMARY KEY, T INTEGER NOT NULL)"
            )
            db.execute("CREATE INDEX idx_ticks_T ON ticks (T)")
            db.executemany(
                "INSERT INTO ticks VALUES (?, ?)",
                [(1, 10), (2, 20), (3, 30), (4, 200)],
            )

            deleted = prune_old_ticks(db, cutoff_ms=100, batch_size=2, max_batches=1)
            remaining = db.execute("SELECT a FROM ticks ORDER BY a").fetchall()

        self.assertEqual(deleted, 2)
        self.assertEqual(remaining, [(3,), (4,)])


if __name__ == "__main__":
    unittest.main()
