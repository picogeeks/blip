"""Tests for install.sh branding and Unicode selection. No network is used."""

import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
INSTALLER = ROOT / "install.sh"
CLEARED_ENV = {
    "BLIP_INSTALL_DIR",
    "BLIP_NO_UNICODE",
    "BLIP_REPO",
    "BLIP_VERSION",
    "LC_ALL",
    "LC_CTYPE",
    "LANG",
    "NO_COLOR",
    "TERM",
}


def make_fake_uname(directory: Path) -> Path:
    """Make `uname` report Linux so the tests are host-independent."""
    bin_dir = directory / "fake-bin"
    bin_dir.mkdir()
    script = bin_dir / "uname"
    script.write_text(
        "#!/bin/sh\n"
        "case \"$1\" in\n"
        "  -m) echo aarch64 ;;\n"
        "  -s) echo Linux ;;\n"
        "  *) echo Linux ;;\n"
        "esac\n",
        encoding="utf-8",
    )
    script.chmod(0o755)
    return bin_dir


def run_installer(*args: str, env: dict | None = None) -> subprocess.CompletedProcess:
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        bin_dir = make_fake_uname(root)
        home = root / "home"
        install_dir = root / "install"
        home.mkdir()
        install_dir.mkdir()

        merged = {key: value for key, value in os.environ.items() if key not in CLEARED_ENV}
        merged.update(
            {
                "PATH": f"{bin_dir}:{os.environ.get('PATH', '')}",
                "HOME": str(home),
                "BLIP_INSTALL_DIR": str(install_dir),
                "LC_ALL": "C",
                "LANG": "C",
                "TERM": "xterm-256color",
                "NO_COLOR": "1",
            }
        )
        if env:
            merged.update(env)
        return subprocess.run(
            ["bash", str(INSTALLER), "--dry-run", *args],
            cwd=ROOT,
            env=merged,
            capture_output=True,
            text=True,
            timeout=30,
        )


class InstallerLogoTest(unittest.TestCase):
    def test_help_lists_unicode_flags(self) -> None:
        result = run_installer("--help")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("--unicode", result.stdout)
        self.assertIn("--no-unicode", result.stdout)
        self.assertIn("BLIP_NO_UNICODE", result.stdout)

    def test_defaults_to_block_even_with_c_locale_on_linux(self) -> None:
        result = run_installer()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("██╗", result.stdout)
        self.assertIn("╚═════╝", result.stdout)

    def test_no_unicode_flag_uses_the_shared_ascii_fallback(self) -> None:
        result = run_installer("--no-unicode")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(result.stdout.isascii(), result.stdout)
        self.assertIn("| |__ | (_)_ __", result.stdout)
        self.assertNotIn("____  _     ___ ____", result.stdout)

    def test_env_no_unicode_uses_the_shared_ascii_fallback(self) -> None:
        result = run_installer(env={"BLIP_NO_UNICODE": "1"})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(result.stdout.isascii(), result.stdout)
        self.assertIn("| |__ | (_)_ __", result.stdout)

    def test_dumb_terminal_auto_falls_back(self) -> None:
        result = run_installer(env={"TERM": "dumb"})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(result.stdout.isascii(), result.stdout)
        self.assertIn("| |__ | (_)_ __", result.stdout)

    def test_explicit_unicode_overrides_dumb_terminal(self) -> None:
        result = run_installer("--unicode", env={"TERM": "dumb"})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("██╗", result.stdout)

    def test_last_unicode_flag_wins(self) -> None:
        ascii_result = run_installer("--unicode", "--no-unicode")
        block_result = run_installer("--no-unicode", "--unicode")
        self.assertTrue(ascii_result.stdout.isascii(), ascii_result.stdout)
        self.assertIn("██╗", block_result.stdout)


class InstallerLogoSyncTest(unittest.TestCase):
    def test_generated_block_is_in_sync(self) -> None:
        result = subprocess.run(
            [sys.executable, str(ROOT / "scripts" / "sync_install_logo.py"), "--check"],
            cwd=ROOT,
            capture_output=True,
            text=True,
            timeout=30,
        )
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_installer_has_only_the_two_shared_designs(self) -> None:
        text = INSTALLER.read_text(encoding="utf-8")
        self.assertIn("BLIP_LOGO_UNICODE_HEAD", text)
        self.assertIn("BLIP_LOGO_ASCII_HEAD", text)
        self.assertNotIn("____  _", text)


if __name__ == "__main__":
    unittest.main()
