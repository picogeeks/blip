"""Tests for pure helpers, glyph modes, and interface normalization."""

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

import blip


class UnicodeModeTest(unittest.TestCase):
    def setUp(self) -> None:
        self._saved = blip.USE_UNICODE

    def tearDown(self) -> None:
        blip.set_unicode(self._saved)

    def test_ascii_logo_is_ascii_and_bounded(self) -> None:
        blip.set_unicode(False)
        lines = blip.build_logo_lines("●")
        self.assertEqual(len(lines), 5)
        for line in lines:
            self.assertTrue(line.isascii(), line)
            self.assertLessEqual(len(line), 22, line)
        self.assertIn("*", lines[0])

    def test_unicode_logo_uses_blocks(self) -> None:
        blip.set_unicode(True)
        lines = blip.build_logo_lines("●")
        self.assertTrue(any("█" in line for line in lines))

    def test_ascii_bar(self) -> None:
        blip.set_unicode(False)
        self.assertEqual(blip.render_thick_bar(10, 0.0), "-" * 10)
        self.assertEqual(blip.render_thick_bar(10, 0.5), "#" * 5 + "-" * 5)
        self.assertEqual(blip.render_thick_bar(10, 1.0), "#" * 10)
        self.assertEqual(len(blip.render_thick_bar(13, 0.33)), 13)
        self.assertEqual(blip.render_thick_bar(10, 2.0), "#" * 10)

    def test_unicode_bar_length(self) -> None:
        blip.set_unicode(True)
        bar = blip.render_thick_bar(10, 0.5)
        self.assertEqual(len(bar), 10)
        self.assertTrue(set(bar) <= set("█░▏▎▍▌▋▊▉ "))

    def test_translation_and_glyphs(self) -> None:
        blip.set_unicode(False)
        self.assertEqual(blip.to_ascii("╭─╮│•↑↓♥"), "+-+||^v<3")
        self.assertEqual(blip.g("heart"), "<3")
        self.assertEqual(blip.g("lock"), "[LOCK]")

        blip.set_unicode(True)
        self.assertEqual(blip.to_ascii("↑"), "↑")
        self.assertEqual(blip.g("heart"), "♥")


class ColoTest(unittest.TestCase):
    def test_dict(self) -> None:
        self.assertEqual(
            blip.parse_colo_info({"iata": "hyd", "city": "Hyderabad", "cca2": "in"}),
            ("HYD", "HYD (Hyderabad, IN)"),
        )

    def test_json_string(self) -> None:
        self.assertEqual(
            blip.parse_colo_info('{"iata": "BOM", "city": "Mumbai", "cca2": "IN"}'),
            ("BOM", "BOM (Mumbai, IN)"),
        )

    def test_literal_dict_string(self) -> None:
        self.assertEqual(blip.parse_colo_info("{'iata': 'DEL'}"), ("DEL", "DEL (New Delhi, IN)"))

    def test_iata_lookup(self) -> None:
        self.assertEqual(blip.parse_colo_info("BLR"), ("BLR", "BLR (Bengaluru, IN)"))

    def test_already_formatted(self) -> None:
        self.assertEqual(blip.parse_colo_info("HYD (Hyderabad, IN)"), ("HYD", "HYD (Hyderabad, IN)"))

    def test_empty_values(self) -> None:
        self.assertEqual(blip.parse_colo_info(""), ("--", "Detecting..."))
        self.assertEqual(blip.parse_colo_info(None), ("--", "Detecting..."))

    def test_privacy_formatting(self) -> None:
        self.assertEqual(blip.format_edge_node("BLR", privacy=True), "••• (Location Hidden)")
        self.assertEqual(blip.format_edge_node("BLR"), "BLR (Bengaluru, IN)")


class CancelTest(unittest.TestCase):
    def test_cancel_sets_the_event(self) -> None:
        runner = blip.SpeedTestRunner()
        runner.cancel_event.clear()
        self.assertFalse(runner.cancel_event.is_set())
        runner.cancel()
        self.assertTrue(runner.cancel_event.is_set())


class InterfaceTest(unittest.TestCase):
    def test_legacy_vpn_suffix(self) -> None:
        self.assertEqual(
            blip.split_legacy_iface_vpn("Wi-Fi (en0) + VPN(utun0)", ""),
            ("Wi-Fi (en0)", "utun0"),
        )

    def test_dedicated_vpn_column(self) -> None:
        self.assertEqual(
            blip.split_legacy_iface_vpn("Wi-Fi (en0)", "utun0"),
            ("Wi-Fi (en0)", "utun0"),
        )

    def test_empty_values(self) -> None:
        self.assertEqual(blip.split_legacy_iface_vpn("", ""), ("Unknown", ""))


if __name__ == "__main__":
    unittest.main()