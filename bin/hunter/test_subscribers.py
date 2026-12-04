from __future__ import annotations

import tempfile
import unittest
from pathlib import Path

from monitor.subscribers import SubscriberStore


class SubscriberStoreTests(unittest.TestCase):
    def test_saves_and_reloads_chat_ids(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            store = SubscriberStore(Path(temp_dir) / "subscribers.json")

            store.save({123, 456})

            self.assertEqual(store.load(), {123, 456})

    def test_missing_file_means_no_subscribers(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            store = SubscriberStore(Path(temp_dir) / "missing.json")

            self.assertEqual(store.load(), set())

    def test_rejects_invalid_subscriber_file(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "subscribers.json"
            path.write_text('{"chat_ids":["not-an-id"]}', encoding="utf-8")

            with self.assertRaisesRegex(RuntimeError, "formato inválido"):
                SubscriberStore(path).load()


if __name__ == "__main__":
    unittest.main()
