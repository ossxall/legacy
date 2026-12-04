from __future__ import annotations

import unittest
from unittest.mock import patch

import hunter_telegram


class TelegramPhotoTests(unittest.TestCase):
    @patch("hunter_telegram.urlopen")
    def test_sends_photo_with_chat_id_and_caption(self, urlopen_mock) -> None:
        response = urlopen_mock.return_value.__enter__.return_value
        response.read.return_value = b'{"ok":true,"result":{}}'

        hunter_telegram.send_photo(
            "fake-token",
            "123456",
            b"png-data",
            "BTCUSDT Squeeze",
        )

        request = urlopen_mock.call_args.args[0]
        self.assertEqual(
            request.full_url,
            "https://api.telegram.org/botfake-token/sendPhoto",
        )
        self.assertIn(b'name="chat_id"\r\n\r\n123456', request.data)
        self.assertIn(b'name="caption"\r\n\r\nBTCUSDT Squeeze', request.data)
        self.assertIn(b'filename="squeeze.png"', request.data)
        self.assertIn(b"png-data", request.data)

    @patch("hunter_telegram.urlopen")
    def test_raises_when_telegram_rejects_the_photo(self, urlopen_mock) -> None:
        response = urlopen_mock.return_value.__enter__.return_value
        response.read.return_value = (
            b'{"ok":false,"description":"chat not found"}'
        )

        with self.assertRaisesRegex(RuntimeError, "chat not found"):
            hunter_telegram.send_photo("fake-token", "123456", b"png", "caption")


if __name__ == "__main__":
    unittest.main()
