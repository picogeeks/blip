"""Tests for ~/.blip/config.json loading and precedence."""

import argparse
import json
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

import blip


def namespace(**overrides: object) -> argparse.Namespace:
    values = {"size": None, "privacy": None, "no_color": None, "unicode": None, "db": None}
    values.update(overrides)
    return argparse.Namespace(**values)


class ConfigLoadTest(unittest.TestCase):
    def test_missing_file_is_fine(self) -> None:
        self.assertEqual(blip.load_config(Path("/nonexistent/blip/config.json")), ({}, []))

    def test_valid_settings(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "config.json"
            path.write_text(
                json.dumps(
                    {
                        "size": 50,
                        "privacy": True,
                        "color": False,
                        "unicode": False,
                        "db": "~/custom.db",
                        "update_interval": "1h",
                    }
                ),
                encoding="utf-8",
            )
            settings, issues = blip.load_config(path)
        self.assertEqual(issues, [])
        self.assertEqual(settings["size"], 50)
        self.assertTrue(settings["privacy"])
        self.assertFalse(settings["color"])
        self.assertFalse(settings["unicode"])
        self.assertEqual(settings["update_interval"], "1h")

    def test_invalid_and_unknown_keys_are_reported(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "config.json"
            path.write_text(
                json.dumps(
                    {
                        "size": 12,
                        "privacy": "yes",
                        "nope": 1,
                        "db": "",
                        "update_interval": "soon",
                    }
                ),
                encoding="utf-8",
            )
            settings, issues = blip.load_config(path)
        self.assertEqual(settings, {})
        self.assertEqual(len(issues), 5)

    def test_invalid_json(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "config.json"
            path.write_text("{not json", encoding="utf-8")
            settings, issues = blip.load_config(path)
        self.assertEqual(settings, {})
        self.assertTrue(issues)

    def test_env_override(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "custom.json"
            with mock.patch.dict(os.environ, {blip.CONFIG_ENV: str(path)}):
                self.assertEqual(blip.config_path(), path)


class ResolveSettingsTest(unittest.TestCase):
    def tearDown(self) -> None:
        os.environ.pop("BLIP_NO_UNICODE", None)

    def test_defaults(self) -> None:
        settings = blip.resolve_settings(namespace(), {})
        self.assertEqual(settings["size"], 25)
        self.assertEqual(settings["db"], blip.DB_PATH)
        self.assertFalse(settings["privacy"])
        self.assertFalse(settings["no_color"])
        self.assertTrue(settings["unicode"])

    def test_config_values(self) -> None:
        config = {"size": 100, "privacy": True, "color": False, "unicode": False, "db": "~/x.db"}
        settings = blip.resolve_settings(namespace(), config)
        self.assertEqual(settings["size"], 100)
        self.assertTrue(settings["privacy"])
        self.assertTrue(settings["no_color"])
        self.assertFalse(settings["unicode"])
        self.assertEqual(settings["db"], Path("~/x.db").expanduser())

    def test_cli_overrides_config(self) -> None:
        config = {"size": 25, "privacy": False, "color": True, "unicode": True}
        args = namespace(size=100, privacy=True, no_color=True, unicode=False)
        settings = blip.resolve_settings(args, config)
        self.assertEqual(settings["size"], 100)
        self.assertTrue(settings["privacy"])
        self.assertTrue(settings["no_color"])
        self.assertFalse(settings["unicode"])

    def test_env_disables_unicode_but_cli_can_force_it(self) -> None:
        with mock.patch.dict(os.environ, {"BLIP_NO_UNICODE": "1"}):
            self.assertFalse(blip.resolve_settings(namespace(), {})["unicode"])
            self.assertTrue(blip.resolve_settings(namespace(unicode=True), {})["unicode"])

    def test_color_flag_can_override_config(self) -> None:
        config = {"color": False}
        self.assertTrue(blip.resolve_settings(namespace(), config)["no_color"])
        self.assertFalse(blip.resolve_settings(namespace(no_color=False), config)["no_color"])


if __name__ == "__main__":
    unittest.main()