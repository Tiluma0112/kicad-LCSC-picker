"""Real KiCad 11 headless PCB commits and simulated desktop handoff."""
from io import BytesIO
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch, Mock

from kipy.kicad import LibraryType
from kipy.board_types import FootprintInstance
from kipy.geometry import Angle
from smoke import connect
from pcb_host import (insert, update, snapshot, transaction, fields, library_draft,
                      replace_selected, replacement, mapped_pads, pad_map, cursor_payload,
                      open_scratch, single_footprint, paste_footprint, pcb_session)
from resident import Trace
from placement import PARTS

CLI = Path("F:/KiCad11.0/11.0/bin/kicad-cli.exe")


class BoardTests(unittest.TestCase):
    def test_resident_conversion_retry_and_repeat(self):
        from types import SimpleNamespace
        picker, editor = (14, 15), (12, 13)
        part = {"lcsc": "C70582"}
        messages = []
        for n, actions in enumerate((("cancel",), ("approve",), ("approve", "commit"),
                                      ("commit",)), 1):
            for action in ("prepare", *actions):
                msg = dict(id=n, action=action, part=part, lcsc=part["lcsc"])
                messages.append(b"LCSC11 " + json.dumps(msg).encode() + b"\n")
        proc = SimpleNamespace(pid=15, stdout=BytesIO(b"".join(messages)), stdin=BytesIO(),
                               wait=lambda **kw: 0, poll=lambda: None)
        board, desktop, copy, scratch = Mock(), Mock(), Mock(), Mock()
        desktop.user32.IsIconic.return_value = False
        desktop.user32.IsWindowVisible.return_value = False
        desktop.user32.GetForegroundWindow.side_effect = [12, 12, 12, 14]
        board.get_selection.return_value = []
        board.get_footprints.return_value = []
        asset = Mock(convert=["footprint"], review="approve?", part=part)
        asset.stage.side_effect = [ValueError("conversion failed"), "lib:item"]
        hot = Mock(convert=["footprint"], review="", part=part)
        payloads = [SimpleNamespace(part=part, fragment=str(i), reference="Y1", review="")
                    for i in (1, 2)]
        wake = Mock(side_effect=[False] * 7 + [True, False, False])
        with patch.multiple("pcb_host", footprint_for=Mock(side_effect=[asset]*3 + [hot]),
                            cursor_payload=Mock(side_effect=payloads), identity=Mock(
                                side_effect=[picker, editor, picker, editor]),
                            paste_command=Mock(return_value=5033), copy_selection=copy,
                            clipboard_matches=Mock(return_value=True)), patch(
                "resident.ct.windll", desktop, create=True), patch("resident.owns", return_value=True), patch(
                "cursor.identity", return_value=picker), patch("cursor.foreground") as focus, patch(
                "cursor.check_editor"):
            pcb_session(proc, None, True, board, editor, [], Mock(), scratch, Trace(), wake)
        replies = [json.loads(line)["status"] for line in proc.stdin.getvalue().splitlines()]
        self.assertEqual(replies, ["review", "cancelled", "review", "error", "review", "ready", "ready"])
        self.assertEqual(asset.stage.call_count, 2)
        self.assertEqual(asset.install.call_count, 1)
        self.assertEqual(hot.install.call_count, 1)
        self.assertEqual(focus.call_count, 2)
        self.assertEqual([c.args for c in copy.call_args_list], [(12, "1"), (12, "2")])
        self.assertEqual(desktop.user32.SendMessageTimeoutW.call_count, 2)

    def test_cursor_and_safe_replacement(self):
        code = "C25804"
        part = dict(lcsc=code, package="0603", mpn=PARTS[code]["mpn"],
                    manufacturer="Test (M2)", datasheet="https://example.invalid/part")
        normal = PARTS[code]["footprint"]
        hand = normal + "_Pad0.98x0.95mm_HandSolder"
        guard = lambda: None
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "Board.kicad_pcb"
            path.write_text('(kicad_pcb (version 20241229) (generator "pcbnew") (net 1 "N1") (net 2 "N2"))')
            with connect(CLI, path) as k:
                b = k.get_board()
                k.load_all_libraries(LibraryType.LT_FOOTPRINT)
                k.wait_for_libraries()
                with open_scratch(tmp) as scratch:
                    cache = {}
                    first = cursor_payload(b, scratch.pcb_board, part, normal, templates=cache)
                    with patch.object(scratch.pcb_board, "create_items", side_effect=AssertionError("cache miss")):
                        plan = cursor_payload(b, scratch.pcb_board, part, normal, templates=cache)
                    self.assertNotEqual(first.fragment, plan.fragment)
                    changed = cursor_payload(b, scratch.pcb_board, dict(part, manufacturer="updated"),
                                             normal, templates=cache)
                    self.assertIn("updated", changed.fragment)
                    self.assertEqual(len(cache), 2)
                self.assertFalse(b.get_footprints())
                self.assertTrue(plan.fragment.startswith('(footprint "Resistor_SMD:'))
                with self.assertRaises(ValueError):
                    single_footprint("(kicad_pcb " + plan.fragment * 2 + ")")
                clip = Path(tmp) / "Reparse.kicad_pcb"
                clip.write_text('(kicad_pcb (version 20261217) (generator "pcbnew")' +
                                plan.fragment + ')', encoding="utf-8")
                with connect(CLI, clip) as parsed:
                    doc = parsed.get_board()
                    pasted, = doc.get_footprints()
                    self.assertEqual(snapshot(pasted)[:5], (normal, "R1", "10k", 0, 0))
                    self.assertEqual(pad_map(pasted), [("1", ""), ("2", "")])
                    self.assertTrue(pasted.attributes.not_in_schematic)
                    self.assertEqual(fields(pasted)["LCSC"].text.value, code)
                    pasted.orientation = Angle.from_degrees(90)
                    doc.update_items([pasted])
                    self.assertAlmostEqual(doc.get_footprints()[0].orientation.degrees, 90)

                insert(b, part, 30, 50, guard)
                with patch.object(b, "get_selection", side_effect=b.get_footprints):
                    original = b.get_footprints()
                    self.assertFalse(replace_selected(b, original, part, hand, lambda _: False, guard))
                    self.assertEqual(str(b.get_footprints()[0].definition.id), normal)
                    self.assertTrue(replace_selected(b, original, part, hand, lambda _: True, guard))
                    new, = b.get_footprints()
                    self.assertEqual(new.id.value, original[0].id.value)
                    self.assertEqual(str(new.definition.id), hand)
                    self.assertNotEqual(new.definition.pads[0].position.x,
                                        original[0].definition.pads[0].position.x)
                    self.assertTrue(replace_selected(b, [new], part, normal, lambda _: True, guard))

                # A real board with a locally renamed source and a distinct net on each pad.
                linked, = b.get_footprints()
                linked.definition.id.library = "OldLocal"
                linked.orientation = Angle.from_degrees(90)
                nets = {n.name:n for n in b.get_nets()}
                for pad in linked.definition.pads:
                    pad.net = nets["N" + pad.number]
                b.update_items([linked])
                old, = b.get_footprints()
                before = snapshot(old)
                with self.assertRaisesRegex(ValueError, "中心移动"):
                    replace_selected(b, [old], part, hand, lambda _: True, guard)
                target = library_draft(b, normal, old.position, orientation=old.orientation)
                target.definition.items = list(reversed(target.definition.items))
                remapped, _ = replacement(old, target, part)
                self.assertEqual(pad_map(remapped), [("1", "N1"), ("2", "N2")])
                for number in ("", "3", target.definition.pads[1].number):
                    bad = FootprintInstance(target.proto)
                    bad.definition.pads[0].number = number
                    with self.assertRaises(ValueError):
                        mapped_pads(old, bad)
                bad = FootprintInstance(target.proto)
                bad.definition.pads[0].net = nets["N1" if bad.definition.pads[0].number == "2" else "N2"]
                with self.assertRaisesRegex(ValueError, "网络冲突"):
                    mapped_pads(old, bad)
                with patch.object(b, "get_selection", return_value=[]):
                    with self.assertRaisesRegex(RuntimeError, "选区"):
                        replace_selected(b, [old], part, normal, lambda _: True, guard)
                self.assertEqual(snapshot(b.get_footprints()[0]), before)
                with patch.object(b, "get_selection", side_effect=b.get_footprints):
                    self.assertTrue(replace_selected(b, [old], part, normal, lambda _: True, guard))
                b.save()
            with connect(CLI, path) as reopened:
                result, = reopened.get_board().get_footprints()
                self.assertEqual(result.id.value, old.id.value)
                self.assertEqual(snapshot(result), (normal,) + before[1:])
                self.assertEqual(pad_map(result), [("1", "N1"), ("2", "N2")])

    def test_picker_returns_to_original_board_once(self):
        process, board, desktop, focus, copy = Mock(), Mock(), Mock(), Mock(), Mock()
        process.pid = 15
        process.poll.return_value = None
        process.stdout = BytesIO(
            b'LCSC11 {"action":"prepare","id":1,"part":{"lcsc":"C25804"}}\n'
            b'LCSC11 {"action":"commit","id":1,"lcsc":"C25804","focus_granted":true}\n')
        process.stdin = BytesIO()
        board.get_selection.return_value = []
        board.get_footprints.return_value = []
        plan = Mock(part={"lcsc": "C25804"}, review="", reference="R1", fragment="(footprint)")
        picker, editor = (14, 15), (12, 13)
        with tempfile.TemporaryDirectory() as tmp, patch.multiple(
                "pcb_host", footprint_for=Mock(return_value=Mock(convert=[], review="")),
                cursor_payload=Mock(return_value=plan),
                identity=Mock(side_effect=[picker, picker, editor]), owns=Mock(return_value=True),
                check_editor=Mock(), foreground=focus, paste_command=Mock(return_value=5033),
                copy_selection=copy, clipboard_matches=Mock(return_value=True)), patch(
                "pcb_host.ctypes.windll", desktop, create=True):
            log = Path(tmp) / "trace.jsonl"
            trace = Trace(log)
            pcb_session(process, Path(tmp), True, board, editor, [], Mock(), Mock(), trace)
            self.assertEqual(json.loads(process.stdin.getvalue())["status"], "ready")
            focus.assert_called_once_with(editor, source=picker, trace=trace)
            copy.assert_called_once_with(editor[0], plan.fragment)
            post = desktop.user32.SendMessageTimeoutW
            post.assert_called_once()
            hwnd, *args = post.call_args.args
            self.assertEqual((hwnd.value, args[:3]), (editor[0], [0x0111, 5033, 0]))
            self.assertIn("paste_queued", json.loads(log.read_text())["elapsed_us"])

    def test_clipboard_race_no_paste(self):
        board, plan, desktop = Mock(), Mock(), Mock()
        board.get_selection.return_value = []
        board.get_footprints.return_value = []
        trace = Trace()
        trace.start(1)
        with patch("pcb_host.paste_command", return_value=5033), patch(
                "pcb_host.copy_selection"), patch("pcb_host.clipboard_matches", return_value=False), patch(
                "pcb_host.ctypes.windll", desktop, create=True):
            with self.assertRaisesRegex(RuntimeError, "剪贴板"):
                paste_footprint(board, (10,20), plan, Mock(), trace)
            desktop.user32.SendMessageTimeoutW.assert_not_called()

    def test_placement_and_batch(self):
        code = "C25804"
        part = dict(lcsc=code, package="0603", mpn=PARTS[code]["mpn"],
                    manufacturer="Test", datasheet="https://example.invalid/part")
        footprint = PARTS[code]["footprint"]
        guard = lambda: None
        accept = lambda rows: True
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "Check.kicad_pcb"
            path.write_text('(kicad_pcb (version 20241229) (generator "pcbnew") (net 1 "M2_TEST"))')
            with connect(CLI, path) as k:
                b = k.get_board()
                k.load_all_libraries(LibraryType.LT_FOOTPRINT)
                k.wait_for_libraries()
                for x in (30, 40):
                    insert(b, part, x, 50, guard)
                with self.assertRaises(ValueError):
                    insert(b, part, 30, 50, guard)
                net = next(n for n in b.get_nets() if n.name == "M2_TEST")
                wired = list(b.get_footprints())
                for f in wired:
                    next(p for p in f.definition.pads if p.number == "1").net = net
                b.update_items(wired)
                selected = list(b.get_footprints())
                self.assertEqual(len(selected), 2)
                before = [snapshot(i) for i in selected]
                other = dict(part, manufacturer="Updated", datasheet="")
                with self.assertRaises(ValueError):
                    update(b, selected, other, "Other:Wrong", accept, guard)
                self.assertEqual(update(b, selected, other, footprint, lambda rows: False, guard), 0)
                with patch.object(b, "get_selection", return_value=selected[:1]):
                    with self.assertRaisesRegex(RuntimeError, "选区"):
                        update(b, selected, other, footprint, accept, guard)
                def fail(_):
                    raise RuntimeError("test rollback")
                changed = list(b.get_footprints())
                for item in changed:
                    item.datasheet_field.text.value = "rollback"
                with self.assertRaisesRegex(RuntimeError, "test rollback"):
                    transaction(b, lambda: b.update_items(changed), fail, "rollback")
                self.assertCountEqual([snapshot(i) for i in b.get_footprints()], before)
                with patch.object(b, "get_selection", side_effect=b.get_footprints):
                    self.assertEqual(update(b, selected, other, footprint, accept, guard), 2)
                self.assertEqual(update(b, b.get_footprints(), other, footprint, accept, guard), 0)
                b.save()
            with connect(CLI, path) as k:
                saved = k.get_board().get_footprints()
                self.assertEqual({i.reference_field.text.value for i in saved}, {"R1", "R2"})
                for item in saved:
                    self.assertTrue(item.attributes.not_in_schematic)
                    self.assertEqual({p.number: p.net.name for p in item.definition.pads},
                                     {"1": "M2_TEST", "2": ""})
                    self.assertEqual({n: f.text.value for n, f in fields(item).items()},
                                     {"LCSC": code, "MPN": part["mpn"], "Manufacturer": "Updated",
                                      "Datasheet": part["datasheet"]})
