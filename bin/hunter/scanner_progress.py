"""Persistencia SQLite del catálogo y la posición del escáner Hunter."""

from __future__ import annotations

from contextlib import closing
import json
from pathlib import Path
import sqlite3


Entry = tuple[str, str]


class ScannerProgress:
    """Guarda el catálogo usado por el escáner y el índice en curso."""

    def __init__(self, database_path: Path) -> None:
        self.database_path = Path(database_path).expanduser()
        self.database_path.parent.mkdir(parents=True, exist_ok=True)
        with closing(sqlite3.connect(self.database_path, timeout=5)) as connection:
            connection.execute(
                """
                CREATE TABLE IF NOT EXISTS scanner_progress (
                    id INTEGER PRIMARY KEY CHECK (id = 1),
                    symbols_json TEXT NOT NULL,
                    current_index INTEGER NOT NULL CHECK (current_index >= 0)
                )
                """
            )
            connection.commit()

    def load(self) -> tuple[list[Entry], int]:
        with closing(sqlite3.connect(self.database_path, timeout=5)) as connection:
            row = connection.execute(
                "SELECT symbols_json, current_index "
                "FROM scanner_progress WHERE id = 1"
            ).fetchone()

        if row is None:
            return [], 0
        try:
            raw_entries = json.loads(row[0])
            if not isinstance(raw_entries, list):
                raise ValueError("el catálogo no es una lista")
            entries = []
            for entry in raw_entries:
                if (
                    not isinstance(entry, list)
                    or len(entry) != 2
                    or any(not isinstance(value, str) or not value for value in entry)
                ):
                    raise ValueError("el catálogo contiene una entrada no válida")
                entries.append((entry[0], entry[1]))
            current_index = int(row[1])
        except (TypeError, ValueError, json.JSONDecodeError) as error:
            raise RuntimeError(
                f"el progreso guardado en {self.database_path} no es válido: {error}"
            ) from error

        if not entries or not 0 <= current_index < len(entries):
            current_index = 0
        return entries, current_index

    def save_catalog(self, entries: list[Entry]) -> int:
        """Guarda el catálogo; conserva el índice si el catálogo es el mismo."""
        if not entries:
            raise ValueError("el catálogo debe contener al menos un símbolo")
        serialized = json.dumps(entries, ensure_ascii=False, separators=(",", ":"))

        with closing(sqlite3.connect(self.database_path, timeout=5)) as connection:
            with connection:
                row = connection.execute(
                    "SELECT symbols_json, current_index "
                    "FROM scanner_progress WHERE id = 1"
                ).fetchone()
                current_index = 0
                if row is not None and row[0] == serialized:
                    saved_index = int(row[1])
                    if 0 <= saved_index < len(entries):
                        current_index = saved_index
                connection.execute(
                    """
                    INSERT INTO scanner_progress (id, symbols_json, current_index)
                    VALUES (1, ?, ?)
                    ON CONFLICT(id) DO UPDATE SET
                        symbols_json = excluded.symbols_json,
                        current_index = excluded.current_index
                    """,
                    (serialized, current_index),
                )
        return current_index

    def save_index(self, current_index: int) -> None:
        with closing(sqlite3.connect(self.database_path, timeout=5)) as connection:
            with connection:
                row = connection.execute(
                    "SELECT symbols_json FROM scanner_progress WHERE id = 1"
                ).fetchone()
                if row is None:
                    raise RuntimeError("no hay un catálogo guardado para el escáner")
                entries = json.loads(row[0])
                if not 0 <= current_index < len(entries):
                    raise ValueError("el índice está fuera del catálogo guardado")
                connection.execute(
                    "UPDATE scanner_progress SET current_index = ? WHERE id = 1",
                    (current_index,),
                )
