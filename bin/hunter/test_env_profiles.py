from __future__ import annotations

import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from env_profiles import load_direct_profile, validate_prod_environment


class EnvironmentProfileTests(unittest.TestCase):
    def test_loads_dev_values_without_overriding_exported_environment(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            (root / ".env.dev").write_text(
                "HUNTER_MODE=test\nUI_MARKET_URL='http://market.test'\n",
                encoding="utf-8",
            )
            with patch.dict(os.environ, {"APP_ENV": "dev", "HUNTER_MODE": "normal"}, clear=True):
                load_direct_profile(root, "monitor")

                self.assertEqual(os.environ["HUNTER_MODE"], "normal")
                self.assertEqual(os.environ["UI_MARKET_URL"], "http://market.test")

    def test_production_validation_does_not_require_a_password(self) -> None:
        with patch.dict(
            os.environ,
            {"APP_ENV": "prod", "HUNTER_TELEGRAM_BOT_TOKEN": "test-token"},
            clear=True,
        ):
            validate_prod_environment("monitor")


if __name__ == "__main__":
    unittest.main()
