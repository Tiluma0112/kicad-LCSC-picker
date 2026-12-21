"""Offline regression tests for the Windows toolbar handoff and saved GUI snapshots."""
from pathlib import Path
import re
import unittest
from unittest.mock import patch
from types import SimpleNamespace

import cursor
import placement
from symbols import field_layout, definition
from placement import PARTS

EVIDENCE = Path(__file__).resolve().parents[1] / "docs/m2-cursor"


def part(code="C25804"):
    return dict(lcsc=code, mpn=PARTS[code]["mpn"], package="0603", manufacturer="A (B)",
                library_type="basic", datasheet="", description='test "abc"\n\\end')


class CursorTests(unittest.TestCase):
    def test_official_field_layout(self):
        root = Path("F:/KiCad11.0/11.0/share/kicad/symbols")
        for library, name, expected, left in (
                ("Device", "C", "(at 0.635 -2.54 0)", True),
                ("Device", "D", "(at 0 -2.54 0)", False),
                ("Timer", "NE555D", "(at -10.16 -8.89 0)", True)):
            lib, _, _ = definition(root/(library+".kicad_sym"), name, library)
            layout = field_layout(lib, library+":"+name)
            self.assertIn(expected, layout["Reference"])
            self.assertEqual("(justify left)" in layout["Reference"], left)

    def test_converted_fields_clear_body_and_top_pin(self):
        lib = '(rectangle (start -5 6) (end 5 -6)) (pin input line (at 0 10 270))'
        layout = field_layout(lib, "lcsc-picker:LCSC_C1")
        self.assertIn("(at -5 -14.445 0)", layout["Reference"])
        self.assertIn("(at -5 -11.905 0)", layout["Value"])
    def test_selection(self):
        for code, spec in PARTS.items():
            first = cursor.selection(part(code))
            second = cursor.selection(part(code))
            self.assertTrue(first.startswith("(lib_symbols"))
            self.assertNotIn("(kicad_sch", first)
            self.assertNotIn("(instances", first)
            self.assertIn(f'(lib_id "{spec["symbol"]}")', first)
            self.assertIn(r'test \"abc\" \\end', first)
            ids = lambda s: set(re.findall(r'\(uuid "([^"]+)"', s))
            self.assertEqual(len(ids(first)), 3)
            self.assertFalse(ids(first) & ids(second))

    def test_wrong_package(self):
        with self.assertRaises(ValueError):
            cursor.selection(dict(part(), package="0402"))

    def test_switch_never_copies(self):
        with patch.multiple(cursor, check_editor=lambda *_: None, foreground=lambda *_: None,
                            paste_command=lambda _: 5033), patch.object(cursor, "copy_selection") as copy:
            with patch.object(cursor, "current_sheet", side_effect=RuntimeError("changed")):
                with self.assertRaisesRegex(RuntimeError, "changed"):
                    cursor.handoff(None, None, (1, 2), cursor.selection(part()))
            copy.assert_not_called()

    def test_saved_gui_evidence(self):
        root = (EVIDENCE / "cancel/M2Cursor.kicad_sch").read_bytes()
        blank = (EVIDENCE / "cancel/Child.kicad_sch").read_bytes()
        for content in (root, blank):
            self.assertNotIn(b"(lib_id ", content)
            self.assertNotIn(b"(text ", content)
        for stage, pos in [("rotated", "100.33 76.2 90"), ("plain", "133.35 86.36 0"),
                           ("undo", None), ("plain-undo", None)]:
            self.assertEqual((EVIDENCE / stage / "M2Cursor.kicad_sch").read_bytes(), root)
            child = EVIDENCE / stage / "Child.kicad_sch"
            if pos is None:
                self.assertEqual(child.read_bytes(), blank)
                continue
            data = child.read_text(encoding="utf-8")
            self.assertEqual(data.count("(lib_id "), 1)
            self.assertIn(f'(lib_id "Device:R")\n\t\t(at {pos})', data)
            self.assertIn('(property "LCSC" "C25804"', data)
            self.assertIn('(reference "R1")', data)
            self.assertIn('(property "Footprint" "Resistor_SMD:R_0603_1608Metric"', data)


def asset(part, symbol, footprint, value, x=25.4, y=25.4):
    fields = {"LCSC": part["lcsc"], "Manufacturer": part["manufacturer"],
              "MPN": part["mpn"], "Library Type": part["library_type"]}
    return SimpleNamespace(
        definition=SimpleNamespace(id=symbol), value=value,
        footprint_field=SimpleNamespace(text=SimpleNamespace(value=footprint)),
        datasheet_field=SimpleNamespace(text=SimpleNamespace(value=part["datasheet"])),
        description_field=SimpleNamespace(text=SimpleNamespace(value=part["description"])),
        user_fields=[SimpleNamespace(name=k, text=SimpleNamespace(value=v))
                     for k, v in fields.items()],
        position=SimpleNamespace(x=round(x * 1e6), y=round(y * 1e6)))


class ConvertedPlacementTests(unittest.TestCase):
    """Converted (LCEDA fallback) assets reuse the same verified commit path."""

    def setUp(self):
        self.part = dict(lcsc="C29936", mpn="CL10B105KA8NNNC", package="0603",
                         manufacturer="Samsung Electro-Mechanics", library_type="extended",
                         datasheet="https://example.invalid/C29936.pdf",
                         description='100nF "test"\nline')
        self.asset = ("lcsc-picker:LCSC_C29936", "lcsc-picker:LCSC_C29936",
                      "CL10B105KA8NNNC", 40.64, 30.48)

    def test_convert_asset_verifies_with_its_own_identity(self):
        item = asset(self.part, *self.asset)
        placement.verify_asset(item, self.part, self.asset[0], self.asset[1],
                               self.asset[2], self.asset[3], self.asset[4])

    def test_wrong_asset_identity_or_position_is_rejected(self):
        symbol, footprint, value, x, y = self.asset
        cases = [dict(symbol="Device:C"), dict(footprint="Capacitor_SMD:C_0603_1608Metric"),
                 dict(value="100nF"), dict(x=x + 1), dict(y=y + 1)]
        for override in cases:
            item = asset(self.part, override.get("symbol", symbol),
                         override.get("footprint", footprint), override.get("value", value),
                         override.get("x", x), override.get("y", y))
            with self.assertRaises(RuntimeError):
                placement.verify_asset(item, self.part, symbol, footprint, value, x, y)
        item = asset(self.part, symbol, footprint, value, x, y)
        item.user_fields = [f for f in item.user_fields
                            if f.name not in ("LCSC", "Library Type")]
        with self.assertRaises(RuntimeError):
            placement.verify_asset(item, self.part, symbol, footprint, value, x, y)

    def test_invalid_coordinates_are_rejected_before_touching_the_editor(self):
        symbol, footprint, value = self.asset[:3]
        for x, y in [(0, 30), (-1, 30), (30, float("nan")), (30, 2000.1)]:
            with self.assertRaises(ValueError):
                placement.place_asset(None, self.part, symbol, footprint, value, x, y)

    def test_template_gate_still_requires_a_known_identity(self):
        with self.assertRaises(ValueError):
            placement.native_spec(dict(part(), mpn="unknown"))
        with self.assertRaises(ValueError):
            placement.native_spec(dict(part(), package="0402"))


if __name__ == "__main__":
    unittest.main()
