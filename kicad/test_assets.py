"""Offline integration tests. No desktop, clipboard, live project or network."""
from pathlib import Path
from types import SimpleNamespace
import io
import json
import os
import shutil
import sqlite3
import subprocess
import tempfile
import time
import unittest
from unittest.mock import patch
import uuid

from assets import (cached_state, install_table, package_hint, prepare, run_cli,
                    table_change, RESOLUTION_STATE_VERSION)
from placement import choose_cursor
from match_worker import MatchWorker
from smoke import catalog_part, connect

ROOT = Path(__file__).resolve().parents[1]
FULL = ROOT / "target/catalog-full-data"
KICAD = Path("F:/KiCad11.0/11.0")
FX = ROOT / "tests/fixtures/easyeda"


def session(*messages):
    wire = b"".join(b"LCSC11 " + json.dumps(msg).encode() + b"\n" for msg in messages)
    return SimpleNamespace(stdout=io.BytesIO(wire), stdin=io.BytesIO())


class PlacementTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.data = Path(tmp.name).resolve()
        self.project = self.data / "project"
        self.project.mkdir()
        db = sqlite3.connect((FULL / "catalog.db").as_uri()+"?mode=ro", uri=True)
        db.row_factory = sqlite3.Row
        row=db.execute("SELECT * FROM parts WHERE [LCSC Part]='C25804' LIMIT 1").fetchone()
        self.part = dict(lcsc=row[0],mpn=row[3],package=row[4],manufacturer=row[6],
                         library_type=row[7].lower(),description=row[8],datasheet=row[9])
        self.part["first_category"] = "Resistors"
        db.close()
        run_cli(self.data, True, "init", "--empty")
        db = sqlite3.connect(self.data / "catalog.db")
        db.execute("INSERT INTO parts VALUES(?,?,?,?,?,?,?,?,?,?,?,?)", tuple(row))
        db.commit()
        db.close()

    def targets(self):
        docs = self.data / "targets/C25804"
        docs.mkdir(parents=True)
        for kind, filename in [("symbol","sym-R0603.json"),("footprint","fp-R0603.json")]:
            shutil.copyfile(FX / filename, docs / (kind + ".json"))

    def index(self, syms="Device", fps="Resistor_SMD"):
        run_cli(self.data, True, "index-kicad", KICAD, "--symbol-libs", syms,
                "--footprint-libs", fps)

    def check_kicad(self, fragment, symbol, footprint):
        path = self.project / "Check.kicad_sch"
        path.write_text(f'(kicad_sch(version 20261130)(generator "eeschema")(uuid "{uuid.uuid4()}")'
                        f'(paper "A4")\n{fragment}\n(sheet_instances(path "/"(page "1"))))', encoding="utf-8")
        with connect(KICAD / "bin/kicad-cli.exe", path) as k:
            item, = k.get_schematic().get_symbols()
            self.assertEqual(str(item.definition.id),symbol)
            self.assertEqual(item.footprint_field.text.value,footprint)
            self.assertEqual(dict((f.name,f.text.value) for f in item.user_fields)["LCSC"],"C25804")
            self.assertEqual(item.value,"10k")
            if symbol == "Device:R":
                self.assertTrue(item.fields_autoplaced)
                for field, dy in ((item.reference_field, -6.35), (item.value_field, -3.81)):
                    self.assertTrue(field.visible)
                    self.assertAlmostEqual((field.text.position.x-item.position.x)/1e6, 0, places=3)
                    self.assertAlmostEqual((field.text.position.y-item.position.y)/1e6, dy, places=3)

    def test_template_field_positions(self):
        from cursor import selection
        self.check_kicad(selection(self.part), "Device:R", "Resistor_SMD:R_0603_1608Metric")

    def test_native_match(self):
        self.index()
        self.targets()
        plan = prepare(self.data, self.part, True)
        self.assertFalse(plan.review, plan.review)
        self.assertFalse(plan.convert)
        self.check_kicad(plan.fragment,"Device:R","Resistor_SMD:R_0603_1608Metric")
        self.assertFalse((self.project / "lcsc-picker").exists())

    def test_resident_match_recovery_and_index_change(self):
        self.index()
        self.targets()
        with MatchWorker(self.data) as worker:
            with self.assertRaises(RuntimeError):
                run_cli(self.data, True, "match", "BAD", "--json")
            first = worker.proc
            plan = prepare(self.data, self.part, True)
            self.assertIn('Device:R', plan.fragment)
            again = prepare(self.data, self.part, True)
            self.assertNotEqual(again.fragment, plan.fragment)
            self.index("Connector_Generic", "Package_SO")
            retry = prepare(self.data, self.part, True)
            self.assertEqual(retry.convert, ["footprint", "symbol"])
            self.assertIs(first, worker.proc)
        self.assertIsNotNone(first.poll())

    def test_bound_without_remote(self):
        self.index()
        for kind, name in [("symbol","Device:R"),("footprint","Resistor_SMD:R_0603_1608Metric")]:
            run_cli(self.data,True,"bind","C25804","--kind",kind,name)
        plan = prepare(self.data,self.part,True)
        self.assertTrue(all(plan.state[k]["status"] == "user_bound" for k in ("symbol","footprint")))
        self.assertIn('(lib_id "Device:R")',plan.fragment)

    def test_missing_never_converts(self):
        self.index()
        with self.assertRaisesRegex(ValueError, "目标文档"):
            prepare(self.data,dict(self.part,lcsc="C12345678"),True)
        self.assertFalse((self.project / "lcsc-picker").exists())

    def test_fallback(self):
        self.index("Connector_Generic","Package_SO")
        self.targets()
        plan = prepare(self.data,self.part,True)
        self.assertEqual(plan.convert,["footprint","symbol"])
        if plan.review:
            with self.assertRaises(ValueError):
                plan.finish(self.project,lambda:None)
        self.assertFalse(list(self.project.iterdir()))
        fragment=plan.finish(self.project,lambda:None,approved=True)
        for name in ("sym-lib-table","fp-lib-table"):
            self.assertIn("${KIPRJMOD}",(self.project/name).read_text())
        self.check_kicad(fragment,"lcsc-picker:LCSC_C25804","lcsc-picker:LCSC_C25804")

    def test_pcb_converted_placement_and_replacement(self):
        from pcb_host import (open_scratch, footprint_for, cursor_payload, replace_selected,
                              pad_map, fields)
        from kipy.geometry import Vector2
        import re
        self.index("Connector_Generic", "Package_SO")
        self.targets()
        (self.data / "scratch").mkdir()
        path = self.project / "Check.kicad_pcb"
        path.write_text('(kicad_pcb (version 20241229) (generator "pcbnew") (net 1 "N1"))')
        guard = lambda: None
        cli = KICAD / "bin/kicad-cli.exe"
        with MatchWorker(self.data), open_scratch(self.data / "scratch") as server, connect(cli, path) as k:
            board = k.get_board()
            plan = footprint_for(self.data, self.part, True)
            self.assertEqual(plan.convert, ["footprint"])
            if plan.review:
                with self.assertRaises(ValueError):
                    plan.stage(server, guard, False)
            name = plan.stage(server, guard, True)
            self.assertEqual(name, "lcsc-picker:LCSC_C25804")
            def payload(asset):
                return cursor_payload(board, server.pcb_board, self.part, name, converted=True,
                                      templates=server.pcb_templates, module=asset.preview)
            first = payload(plan)
            self.assertFalse(board.get_footprints())
            self.assertFalse(server.pcb_board.get_footprints())
            clip = self.project / "Clip.kicad_pcb"
            def parse(fragment):
                clip.write_text('(kicad_pcb (version 20261217) (generator "pcbnew")' +
                                fragment + ')', encoding="utf-8")
                with connect(cli, clip) as parsed:
                    item, = parsed.get_board().get_footprints()
                    self.assertEqual(fields(item)["LCSC"].text.value, "C25804")
                    self.assertEqual(str(item.definition.id), name)
                    return item
            source = parse(first.fragment)
            source.definition.id.library = "OldLocal"
            source.position = Vector2.from_xy_mm(30, 45)
            for pad in source.definition.pads:
                if pad.number == "1":
                    pad.net = next(n for n in board.get_nets() if n.name == "N1")
            board.create_items([source])
            original = board.get_footprints()
            with patch.object(board, "get_selection", side_effect=board.get_footprints):
                def replace(ok):
                    return replace_selected(board, original, self.part, name, lambda _: ok, guard,
                                            library=server.pcb_board, install=lambda: plan.install(board, guard))
                self.assertFalse(replace(False))
                self.assertFalse((self.project / "lcsc-picker").exists())
                self.assertTrue(replace(True))
            self.assertTrue((self.project / "fp-lib-table").exists())
            self.assertFalse((self.project / "sym-lib-table").exists())
            with patch("assets.run_cli", side_effect=AssertionError("unexpected conversion")), patch(
                    "pcb_host.library_draft", side_effect=AssertionError("unexpected library read")):
                again = footprint_for(self.data, self.part, True)
                again.stage(server, guard, False)
                second = payload(again)
                again.install(board, guard)
            ids = lambda fragment: set(re.findall(r'\(uuid "([^"]+)"', fragment))
            self.assertTrue(ids(first.fragment))
            self.assertFalse(ids(first.fragment) & ids(second.fragment))
            self.assertEqual(parse(second.fragment).reference_field.text.value, "R2")
            board.save()
        with connect(cli, path) as reopened:
            item, = reopened.get_board().get_footprints()
            self.assertEqual(str(item.definition.id), name)
            self.assertEqual(item.id.value, original[0].id.value)
            self.assertEqual(pad_map(item), [("1", "N1"), ("2", "")])

    def test_repeat_conversion_reuses_only_verified_project_files(self):
        self.index("Connector_Generic","Package_SO")
        self.targets()
        with MatchWorker(self.data):
            first = prepare(self.data, self.part, True)
            fragment = first.finish(self.project, lambda: None, approved=True)
            next_plan = prepare(self.data, self.part, True)
            with patch("assets.run_cli", side_effect=AssertionError("conversion needed")):
                second = next_plan.finish(self.project, lambda: None, approved=True)
                self.assertNotEqual(fragment, second)
                other = self.data / "another-project"
                other.mkdir()
                with self.assertRaisesRegex(AssertionError, "conversion needed"):
                    next_plan.finish(other, lambda: None, approved=True)
                mod = self.project / "lcsc-picker/footprints/lcsc-picker.pretty/LCSC_C25804.kicad_mod"
                mod.write_bytes(mod.read_bytes() + b"\n")
                with self.assertRaisesRegex(AssertionError, "conversion needed"):
                    next_plan.finish(self.project, lambda: None, approved=True)

    def test_review_cancel_then_retry(self):
        self.index("Connector_Generic","Resistor_SMD")
        self.targets()
        plan=prepare(self.data,self.part,True)
        self.assertTrue(plan.review)
        proc=session({"action":"prepare","part":self.part},{"action":"cancel"},
                     {"action":"prepare","part":self.part},{"action":"approve"},
                     {"action":"commit","lcsc":"C25804"})
        plan, approved=choose_cursor(proc,self.data,True)
        self.assertEqual([json.loads(s)["status"] for s in proc.stdin.getvalue().splitlines()],
                         ["review","cancelled","review","ready"])
        self.assertEqual(plan.convert,["symbol"])
        self.assertTrue(approved)
        fragment=plan.finish(self.project,lambda:None,approved)
        self.check_kicad(fragment,"lcsc-picker:LCSC_C25804","Resistor_SMD:R_0603_1608Metric")

    def test_table_conflict_and_backup(self):
        path=self.project/"fp-lib-table"
        path.write_text('(fp_lib_table (lib (name "lcsc-picker")(uri "elsewhere")))')
        with self.assertRaises(ValueError):
            table_change(self.project,"footprint")
        old=b'(fp_lib_table (version 7)(lib(name "other")(uri "other")))'
        path.write_bytes(old)
        install_table(table_change(self.project,"footprint"))
        self.assertIsNone(table_change(self.project,"footprint"))
        backup,=(self.project/"lcsc-picker/backups").glob("*/fp-lib-table")
        self.assertEqual(backup.read_bytes(),old)


class CachedStateTest(unittest.TestCase):
    """A reused resolution must be rejected when its inputs changed."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.index = self.root / "kicad-index.json"
        self.index.write_text("{}")
        self.source = self.root / "Device.kicad_sym"
        self.source.write_text("(kicad_symbol_lib)")
        # Fixed, deterministic timestamps: cached_state compares nanoseconds,
        # and NTFS coalescing makes "just written" files unreliable fixtures.
        for path in (self.index, self.source):
            os.utime(path, ns=(1_000_000_000, 1_000_000_000))
        self.part = dict(lcsc="C29936", package="0603")
        self.stamp = 2_000_000_000
        self.state = dict(
            lcsc="C29936", resolver_version=RESOLUTION_STATE_VERSION,
            index_loaded=True, package_hint="0603",
            symbol_checked=True, footprint_checked=True,
            symbol=self.block("kicad_matched"), footprint=self.block("kicad_matched"))

    def block(self, status="kicad_matched", selected=True):
        return dict(status=status, requires_confirmation=False,
                    selected=dict(library="Device", asset_name="C",
                                  source_path=str(self.source)) if selected else None,
                    candidates=[])

    def check(self, state=None, part=None, mapped=None, stamp=None):
        return cached_state(state or self.state, part or self.part, self.index, {},
                            stamp if stamp is not None else self.stamp, mapped or {})

    def test_current_state_is_reused(self):
        self.assertTrue(self.check())
        self.assertEqual(package_hint(self.part), "0603")
        self.assertEqual(RESOLUTION_STATE_VERSION, 3)

    def test_older_saved_verdicts_are_recomputed(self):
        legacy = {k: v for k, v in self.state.items() if k != "resolver_version"}
        self.assertFalse(self.check(legacy))
        self.assertFalse(self.check(dict(self.state, resolver_version=1)))
        self.assertTrue(self.check(dict(self.state, resolver_version=3)))

    def test_different_package_hint_forces_a_fresh_match(self):
        stale = dict(self.state, package_hint="C0603")
        self.assertFalse(self.check(stale))
        self.assertFalse(self.check(dict(self.state, package_hint="")))
        self.assertTrue(self.check(dict(self.state, package_hint="0603".upper())))

    def test_placeholder_package_ignores_the_hint(self):
        for value in ("", "-", "  "):
            self.assertEqual(package_hint(dict(self.part, package=value)), "")
            self.assertTrue(self.check(dict(self.state, package_hint="C0603"),
                                       part=dict(self.part, package=value)))

    def test_stale_inputs_bindings_and_files_are_rejected(self):
        self.assertFalse(self.check(dict(self.state, lcsc="C999999")))
        self.assertFalse(self.check(dict(self.state, index_loaded=False)))
        self.assertFalse(self.check(stamp=0))
        self.assertFalse(self.check(dict(self.state, footprint_checked=False)))
        self.assertFalse(self.check(dict(self.state, symbol=self.block("kicad_matched", False))))
        # Review and missing verdicts stay reusable: they drive the review
        # dialog and the native-first fallback conversion.
        self.assertTrue(self.check(dict(self.state, symbol=self.block("pending_user", False))))
        for kind in ("symbol", "footprint"):
            self.assertTrue(self.check(dict(self.state, **{kind: self.block("missing", False)})))
        bound = dict(self.state, symbol=self.block("user_bound"))
        self.assertFalse(self.check(bound))
        self.assertTrue(self.check(bound, mapped={"symbol": "Device:C"}))
        self.assertFalse(self.check(bound, mapped={"symbol": "Device:R"}))
        self.source.unlink()
        self.assertFalse(self.check())

    def test_matched_without_selection_is_rejected(self):
        for kind in ("symbol", "footprint"):
            state = dict(self.state, **{kind: self.block("kicad_matched", False)})
            self.assertFalse(self.check(state))


if __name__ == "__main__":
    unittest.main()
