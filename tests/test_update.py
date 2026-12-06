"""Tests for the update checker.

Standard library only and no live network access. Run from the repository root:

    python3 -m unittest discover -s tests -v
"""

import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

import blip


class UpdateTestCase(unittest.TestCase):
    """Clears update-related environment variables around each test."""

    ENV_VARS = (
        blip.UPDATE_DISABLE_ENV,
        blip.UPDATE_INTERVAL_ENV,
        blip.UPDATE_FAKE_LATEST_ENV,
        blip.UPDATE_FAKE_CHANNEL_ENV,
    )

    def setUp(self) -> None:
        self._saved_env = {name: os.environ.get(name) for name in self.ENV_VARS}
        for name in self.ENV_VARS:
            os.environ.pop(name, None)

    def tearDown(self) -> None:
        for name, value in self._saved_env.items():
            if value is None:
                os.environ.pop(name, None)
            else:
                os.environ[name] = value


class VersionTest(UpdateTestCase):
    def test_ordering(self) -> None:
        self.assertTrue(blip.is_newer("v0.3.0", "0.2.0"))
        self.assertTrue(blip.is_newer("0.10.0", "0.9.9"))
        self.assertTrue(blip.is_newer("1.0", "0.9.9"))
        self.assertFalse(blip.is_newer("v0.2.0", "0.2.0"))
        self.assertFalse(blip.is_newer("v0.2.0", "0.2.1"))

    def test_prerelease_sorts_below_stable(self) -> None:
        self.assertFalse(blip.is_newer("v0.3.0-rc1", "0.3.0"))
        self.assertTrue(blip.is_newer("v0.3.0", "0.3.0-rc1"))
        self.assertTrue(blip.is_newer("v0.3.0-rc2", "0.3.0-rc1"))

    def test_build_metadata_is_ignored(self) -> None:
        self.assertFalse(blip.is_newer("v0.3.0+build5", "0.3.0"))

    def test_invalid_tags_never_report_updates(self) -> None:
        self.assertFalse(blip.is_newer("nightly", "0.2.0"))
        self.assertFalse(blip.is_newer("", "0.2.0"))
        self.assertIsNone(blip.parse_version("not-a-version"))


class IntervalTest(UpdateTestCase):
    def test_units(self) -> None:
        self.assertEqual(blip.parse_update_interval("30s"), 30)
        self.assertEqual(blip.parse_update_interval("15m"), 900)
        self.assertEqual(blip.parse_update_interval("6h"), 21600)
        self.assertEqual(blip.parse_update_interval("7d"), 604800)
        self.assertEqual(blip.parse_update_interval("90"), 90)
        self.assertEqual(blip.parse_update_interval("0"), 0)

    def test_defaults(self) -> None:
        default = blip.DEFAULT_UPDATE_INTERVAL
        self.assertEqual(blip.parse_update_interval(None), default)
        self.assertEqual(blip.parse_update_interval(""), default)
        self.assertEqual(blip.parse_update_interval("soon"), default)
        self.assertEqual(blip.parse_update_interval("-5"), default)


class CacheTest(UpdateTestCase):
    def test_roundtrip_and_corruption(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "update.json"
            blip._write_update_cache({"checked_at": 123, "latest": "v9.9.9", "url": "x"}, path)
            data = blip._read_update_cache(path)
            self.assertIsNotNone(data)
            self.assertEqual(data["latest"], "v9.9.9")

            path.write_text("{not json", encoding="utf-8")
            self.assertIsNone(blip._read_update_cache(path))

    def test_offline_read_uses_fresh_cache(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "update.json"
            blip._write_update_cache({"checked_at": int(blip.time.time()), "latest": "v9.9.9"}, path)
            info = blip.check_for_update(network=False, cache_path=path, interval=86400)
            self.assertTrue(info["update_available"])
            self.assertTrue(info["cached"])
            self.assertFalse(info["stale"])
            self.assertIsNone(info["error"])

    def test_offline_stale_cache_is_marked(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "update.json"
            blip._write_update_cache({"checked_at": 1, "latest": "v9.9.9"}, path)
            info = blip.check_for_update(network=False, cache_path=path, interval=86400)
            self.assertTrue(info["stale"])

    def test_fake_latest_bypasses_cache(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "update.json"
            with mock.patch.dict(os.environ, {blip.UPDATE_FAKE_LATEST_ENV: "v9.9.9"}):
                info = blip.check_for_update(cache_path=path)
            self.assertEqual(info["latest"], "v9.9.9")
            self.assertTrue(info["update_available"])
            self.assertFalse(path.exists())


class FetchTest(UpdateTestCase):
    class _Response:
        status = 302

        def getheader(self, name: str) -> str:
            return "https://github.com/picogeeks/blip/releases/tag/v0.3.0"

        def read(self, amount: int | None = None) -> bytes:
            return b""

    class _Connection:
        def __init__(self, *args: object, **kwargs: object) -> None:
            pass

        def request(self, *args: object, **kwargs: object) -> None:
            pass

        def getresponse(self) -> "FetchTest._Response":
            return FetchTest._Response()

        def close(self) -> None:
            pass

    def test_redirect_header_is_parsed(self) -> None:
        with mock.patch.object(blip.http.client, "HTTPSConnection", self._Connection):
            result = blip.fetch_latest_release()
        self.assertEqual(
            result,
            ("v0.3.0", "https://github.com/picogeeks/blip/releases/tag/v0.3.0"),
        )


class ChannelTest(UpdateTestCase):
    def _channel(self, argv0: str, frozen: bool = False, module_file: str | None = None) -> str:
        with mock.patch.object(blip.sys, "argv", [argv0]):
            if frozen:
                with mock.patch.object(blip.sys, "frozen", True, create=True):
                    return blip.detect_install_channel()
            with mock.patch.object(blip, "__file__", module_file or argv0):
                return blip.detect_install_channel()

    def test_frozen_binary(self) -> None:
        self.assertEqual(self._channel("/home/me/.local/bin/blip", frozen=True), "standalone")

    def test_homebrew(self) -> None:
        self.assertEqual(
            self._channel("/opt/homebrew/Cellar/blip-speedtest/0.2.0/bin/blip"),
            "homebrew",
        )

    def test_pipx(self) -> None:
        self.assertEqual(
            self._channel("/tmp/pipx/venvs/blip-speedtest/bin/blip"),
            "pipx",
        )

    def test_source_checkout(self) -> None:
        self.assertEqual(
            self._channel("/usr/local/bin/blip", module_file=str(Path(blip.__file__).resolve())),
            "source",
        )

    def test_unknown_install_falls_back_to_pip(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            module_file = str(Path(tmp) / "site-packages" / "blip.py")
            self.assertEqual(
                self._channel("/usr/local/bin/blip", module_file=module_file),
                "pip",
            )

    def test_fake_channel_override(self) -> None:
        with mock.patch.dict(os.environ, {blip.UPDATE_FAKE_CHANNEL_ENV: "homebrew"}):
            self.assertEqual(blip.detect_install_channel(), "homebrew")

    def test_auto_check_skips_source_and_respects_opt_out(self) -> None:
        with mock.patch.dict(os.environ, {blip.UPDATE_FAKE_CHANNEL_ENV: "source"}):
            self.assertFalse(blip.auto_update_check_enabled())
        with mock.patch.dict(os.environ, {blip.UPDATE_FAKE_CHANNEL_ENV: "pipx"}):
            self.assertTrue(blip.auto_update_check_enabled())
        with mock.patch.dict(
            os.environ,
            {blip.UPDATE_FAKE_CHANNEL_ENV: "pipx", blip.UPDATE_DISABLE_ENV: "1"},
        ):
            self.assertFalse(blip.auto_update_check_enabled())


class UpgradeCommandTest(UpdateTestCase):
    def test_commands(self) -> None:
        self.assertIn("install.sh", blip.upgrade_command("standalone"))
        self.assertEqual(blip.upgrade_command("homebrew"), "brew upgrade blip-speedtest")
        self.assertEqual(blip.upgrade_command("pipx"), "pipx upgrade blip-speedtest")
        self.assertIn("yay", blip.upgrade_command("aur"))
        self.assertIn("pip install", blip.upgrade_command("pip"))
        self.assertIn("git pull", blip.upgrade_command("source"))
        self.assertIn("releases/latest", blip.upgrade_command("unknown"))


class BadgeTest(UpdateTestCase):
    def test_badge(self) -> None:
        self.assertEqual(
            blip.update_badge_text({"update_available": True, "latest": "v0.3.0"}),
            "↑ v0.3.0 available · [U] upgrade",
        )
        self.assertEqual(blip.update_badge_text(None), "")
        self.assertEqual(blip.update_badge_text({"update_available": False, "latest": "v0.2.0"}), "")


class DismissTest(UpdateTestCase):
    def test_dismiss_persists_and_is_reported(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "update.json"
            blip._write_update_cache(
                {"checked_at": int(blip.time.time()), "latest": "v9.9.9"}, path
            )
            blip.dismiss_update_version("v9.9.9", path)
            info = blip.check_for_update(network=False, cache_path=path, interval=86400)
            self.assertEqual(info["dismissed"], "v9.9.9")

    def test_empty_version_is_a_noop(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "update.json"
            blip.dismiss_update_version("", path)
            self.assertFalse(path.exists())

    def test_refresh_keeps_match_and_clears_newer(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "update.json"
            blip._write_update_cache(
                {"checked_at": 1, "latest": "v9.9.9", "dismissed": "v9.9.9"}, path
            )
            with mock.patch.object(
                blip, "fetch_latest_release", return_value=("v9.9.9", "u")
            ):
                blip.check_for_update(force=True, cache_path=path)
            self.assertEqual(blip._read_update_cache(path).get("dismissed"), "v9.9.9")

            blip._write_update_cache(
                {"checked_at": 1, "latest": "v9.9.9", "dismissed": "v9.9.9"}, path
            )
            with mock.patch.object(
                blip, "fetch_latest_release", return_value=("v10.0.0", "u")
            ):
                blip.check_for_update(force=True, cache_path=path)
            self.assertIsNone(blip._read_update_cache(path).get("dismissed"))


class AutoPromptTest(UpdateTestCase):
    BASE = {"update_available": True, "latest": "v9.9.9"}

    def test_prompts_when_update_available(self) -> None:
        self.assertTrue(
            blip.should_auto_prompt_update(self.BASE, max_y=30, max_x=100)
        )

    def test_skips_when_prompted_testing_or_modal(self) -> None:
        self.assertFalse(
            blip.should_auto_prompt_update(self.BASE, True, max_y=30, max_x=100)
        )
        self.assertFalse(
            blip.should_auto_prompt_update(self.BASE, testing=True, max_y=30, max_x=100)
        )
        self.assertFalse(
            blip.should_auto_prompt_update(self.BASE, modal_open=True, max_y=30, max_x=100)
        )
        self.assertFalse(blip.should_auto_prompt_update(None, max_y=30, max_x=100))

    def test_skips_dismissed_version(self) -> None:
        self.assertFalse(
            blip.should_auto_prompt_update(
                {**self.BASE, "dismissed": "v9.9.9"}, max_y=30, max_x=100
            )
        )

    def test_skips_when_modal_would_not_fit(self) -> None:
        self.assertFalse(blip.should_auto_prompt_update(self.BASE, max_y=15, max_x=100))
        self.assertFalse(blip.should_auto_prompt_update(self.BASE, max_y=30, max_x=50))

    def test_skips_when_no_update(self) -> None:
        self.assertFalse(
            blip.should_auto_prompt_update(
                {"update_available": False, "latest": "v9.9.9"}, max_y=30, max_x=100
            )
        )


class ClipboardTest(UpdateTestCase):
    class _Proc:
        returncode = 0

    def test_copy_uses_a_clipboard_tool(self) -> None:
        with mock.patch.object(
            blip.subprocess, "run", return_value=self._Proc()
        ) as run:
            self.assertTrue(blip.copy_to_clipboard("pip install -U blip-speedtest"))
        self.assertTrue(run.called)

    def test_copy_falls_back_when_tool_missing(self) -> None:
        with mock.patch.object(blip.subprocess, "run", side_effect=FileNotFoundError):
            self.assertFalse(blip.copy_to_clipboard("x"))

    def test_copy_fails_on_nonzero_exit(self) -> None:
        proc = self._Proc()
        proc.returncode = 1
        with mock.patch.object(blip.subprocess, "run", return_value=proc):
            self.assertFalse(blip.copy_to_clipboard("x"))

    def test_open_url_uses_darwin_opener(self) -> None:
        with mock.patch.object(blip.platform, "system", return_value="Darwin"):
            with mock.patch.object(blip.subprocess, "Popen") as popen:
                self.assertTrue(blip.open_url("https://example.com"))
        self.assertEqual(popen.call_args[0][0], ["open", "https://example.com"])

    def test_open_url_uses_linux_opener(self) -> None:
        with mock.patch.object(blip.platform, "system", return_value="Linux"):
            with mock.patch.object(blip.subprocess, "Popen") as popen:
                self.assertTrue(blip.open_url("https://example.com"))
        self.assertEqual(popen.call_args[0][0], ["xdg-open", "https://example.com"])

    def test_open_url_handles_missing_opener(self) -> None:
        with mock.patch.object(blip.subprocess, "Popen", side_effect=OSError):
            self.assertFalse(blip.open_url("https://example.com"))


if __name__ == "__main__":
    unittest.main()
