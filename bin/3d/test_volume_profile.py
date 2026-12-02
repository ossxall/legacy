import sqlite3
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from volume_profile import MIN_MS, Ventana, ahora_ms


class VentanaTests(unittest.TestCase):
    @patch("volume_profile.sqlite3.connect")
    def test_database_setup_failure_does_not_keep_a_partial_connection(self, connect):
        db = connect.return_value
        db.execute.side_effect = sqlite3.OperationalError("database is locked")
        ventana = Ventana("BTCUSDT", "unused.db")

        with self.assertRaises(sqlite3.OperationalError):
            ventana._abrir_db()

        self.assertIsNone(ventana.db)
        db.close.assert_called_once()

    def test_open_db_loads_a_consistent_recent_snapshot(self):
        with tempfile.TemporaryDirectory() as directory:
            db_path = Path(directory) / "ticks.db"
            current_minute = ahora_ms() // MIN_MS
            first_ts = (current_minute - 2) * MIN_MS + 1
            second_ts = first_ts + 1
            with sqlite3.connect(db_path) as db:
                db.execute(
                    "CREATE TABLE ticks "
                    "(a INTEGER PRIMARY KEY, T INTEGER, p REAL, q REAL, m INTEGER)"
                )
                db.executemany(
                    "INSERT INTO ticks VALUES (?, ?, ?, ?, ?)",
                    [
                        (10, first_ts, 100.0, 2.0, 0),
                        (11, second_ts, 101.0, 3.0, 1),
                    ],
                )

            ventana = Ventana("BTCUSDT", db_path)
            try:
                ventana._abrir_db()
                minute = first_ts // MIN_MS

                self.assertEqual(ventana.next_id, 12)
                self.assertEqual(ventana.ultimo_ts, second_ts)
                self.assertEqual(ventana.minutos[minute][100.0], 2.0)
                self.assertEqual(ventana.minutos[minute][101.0], 3.0)
                self.assertEqual(ventana.delta[minute], -1.0)
                self.assertEqual(ventana.cierre[minute], 101.0)
            finally:
                ventana._cerrar_db()


if __name__ == "__main__":
    unittest.main()
