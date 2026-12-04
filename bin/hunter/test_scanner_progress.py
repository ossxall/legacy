from __future__ import annotations

from pathlib import Path
import tempfile
import unittest

from scanner_progress import ScannerProgress


class ScannerProgressTests(unittest.TestCase):
    def test_persists_catalog_and_index_between_instances(self) -> None:
        entries = [
            ("binance-futures", "BTCUSDT"),
            ("binance-spot", "ETHUSDT"),
        ]
        with tempfile.TemporaryDirectory() as temp_dir:
            database_path = Path(temp_dir) / "nested" / "hunter.db"

            first_run = ScannerProgress(database_path)
            self.assertEqual(first_run.save_catalog(entries), 0)
            first_run.save_index(1)

            recovered_entries, current_index = ScannerProgress(database_path).load()

        self.assertEqual(recovered_entries, entries)
        self.assertEqual(current_index, 1)

    def test_same_catalog_preserves_index_but_changed_catalog_resets_it(self) -> None:
        entries = [
            ("binance-futures", "BTCUSDT"),
            ("binance-spot", "ETHUSDT"),
        ]
        with tempfile.TemporaryDirectory() as temp_dir:
            progress = ScannerProgress(Path(temp_dir) / "hunter.db")
            progress.save_catalog(entries)
            progress.save_index(1)

            self.assertEqual(progress.save_catalog(entries), 1)
            self.assertEqual(
                progress.save_catalog([("binance-futures", "SOLUSDT")]),
                0,
            )

    def test_rejects_an_index_outside_the_saved_catalog(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            progress = ScannerProgress(Path(temp_dir) / "hunter.db")
            progress.save_catalog([("binance-futures", "BTCUSDT")])

            with self.assertRaises(ValueError):
                progress.save_index(1)


if __name__ == "__main__":
    unittest.main()
