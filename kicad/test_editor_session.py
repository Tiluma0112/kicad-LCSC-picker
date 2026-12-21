"""Real isolated KiCad API servers. Foreground, selection and clipboard are synthetic."""
from contextlib import contextmanager
from pathlib import Path
import tempfile
import shutil
import unittest
from unittest.mock import Mock, patch
import uuid

from kipy.kicad import LibraryType
from kipy.proto.common.types import DocumentType

import cursor
from editor_session import active_board, active_sheet, editor_connection, sheet_key, verify_peer
from pcb_host import insert, paste_footprint
from placement import PARTS, current_sheet, place
from resident import Trace, activation, launch_window, wake_existing
from smoke import connect

CLI = Path("F:/KiCad11.0/11.0/bin/kicad-cli.exe")
PART = dict(lcsc="C25804", mpn=PARTS["C25804"]["mpn"], package="0603", description="M2",
            manufacturer="M2", datasheet="https://example.invalid", library_type="basic")


def repeated(root):
    # Both parents reference the same branch. Consequently the leaf UUID
    # is identical too. Only the middle UUID distinguishes these two pages.
    def child(name, file, uid, x):
        return f'''(sheet (at {x} 30)(size 40 30)(stroke(width 0)(type solid))
            (fill(color 0 0 0 0))(uuid "{uid}")
            (property "Sheetname" "{name}" (at {x} 29 0)(effects(font(size 1.27 1.27))))
            (property "Sheetfile" "{file}" (at {x} 61 0)(effects(font(size 1.27 1.27)))))'''

    def write(name, content):
        path = root / name
        path.write_text(f'(kicad_sch (version 20261130)(generator "eeschema")'
                        f'(uuid "{uuid.uuid4()}")(paper "A4")(lib_symbols){content})')
        return path

    write("Leaf.kicad_sch", "")
    write("Branch.kicad_sch", child("Leaf", "Leaf.kicad_sch", uuid.uuid4(), 30))
    return write("Twin.kicad_sch", child("Left", "Branch.kicad_sch", uuid.uuid4(), 30) +
                 child("Right", "Branch.kicad_sch", uuid.uuid4(), 100) +
                 '(sheet_instances(path "/"(page "1")))')


def endpoint(server):
    server.get_version()
    return server._client._socket_path, server._client._kicad_token, (1, server._server._process.pid)


@contextmanager
def show(k, sheet):
    def documents(kind):
        assert kind == DocumentType.DOCTYPE_SCHEMATIC
        # kipy clears sheet_path on its get_schematic() response.
        doc = sheet.document
        return [type(doc).FromString(doc.SerializeToString())]
    with patch.object(k, "get_open_documents", side_effect=documents):
        yield


class SessionTests(unittest.TestCase):
    def test_cloned_schematics_with_identical_instance_uuids(self):
        with tempfile.TemporaryDirectory() as tmp:
            first, second = Path(tmp)/"a", Path(tmp)/"b"
            first.mkdir()
            source = repeated(first)
            shutil.copytree(first, second)
            paths = [source, second/source.name]
            with (connect(CLI, paths[0]) as a, connect(CLI, paths[1]) as b,
                  editor_connection(*endpoint(a)) as ka, editor_connection(*endpoint(b)) as kb):
                sessions = (ka, kb)
                schematics = [k.get_schematic() for k in sessions]
                leaves = [s.for_sheet(list(s.iter_sheets())[-1]) for s in schematics]
                self.assertEqual(sheet_key(leaves[0].document)[1:], sheet_key(leaves[1].document)[1:])
                targets = [Trace(window=(1, 2), document=s.document).target for s in leaves]
                self.assertNotEqual(targets[0]["project_key"], targets[1]["project_key"])
                self.assertEqual(targets[0]["sheet_ids"], targets[1]["sheet_ids"])
                for k in sessions:
                    k.load_all_libraries(LibraryType.LT_SYMBOL)
                for k in sessions:
                    k.wait_for_libraries()
                for x in (40, 65):
                    for i, k in enumerate(sessions):
                        with show(k, leaves[i]):
                            with self.assertRaisesRegex(RuntimeError, "切换"):
                                current_sheet(k, leaves[1-i])
                            target = current_sheet(k, leaves[i])
                            active_sheet(k, target)
                        part = dict(PART, manufacturer="AB"[i])
                        place(target, part, x, 40, test_reference=f"R{x}")
                for sch in schematics:
                    sch.save()
            for path, label in zip(paths, "AB"):
                with connect(CLI, path) as server:
                    sch = server.get_schematic()
                    pages = [sch.for_sheet(s) for s in sch.iter_sheets()]
                    self.assertFalse(pages[0].get_symbols())
                    for leaf in (pages[2], pages[4]):
                        tags = [field.text.value for item in leaf.get_symbols()
                                for field in item.user_fields if field.name == "Manufacturer"]
                        self.assertEqual(tags, [label, label])

    def test_same_basename_two_instances_and_wrong_token(self):
        with tempfile.TemporaryDirectory() as tmp:
            paths = [Path(tmp)/s/"Twin.kicad_pcb" for s in ("a", "b")]
            for path in paths:
                path.parent.mkdir()
                path.write_text('(kicad_pcb (version 20241229)(generator "pcbnew"))')
            with connect(CLI, paths[0]) as left, connect(CLI, paths[1]) as right:
                a, b = endpoint(left), endpoint(right)
                self.assertNotEqual(a[0], b[0])
                for bad in ((a[0], b[1], b[2]), (a[0], b[1], a[2]),
                            (a[0], a[1], b[2]), (b[0], "", b[2])):
                    with self.assertRaisesRegex(RuntimeError, "IPC") as error:
                        with editor_connection(*bad):
                            self.fail("wrong endpoint accepted")
                    for token in (a[1], b[1]):
                        self.assertNotIn(token, str(error.exception))
                with editor_connection(*a) as ka, editor_connection(*b) as kb:
                    ba, bb = ka.get_board(), kb.get_board()
                    self.assertEqual(Trace(window=a[2], document=ba.document).target["board"], paths[0].name)
                    for session in (ka, kb):
                        session.load_all_libraries(LibraryType.LT_FOOTPRINT)
                    for session in (ka, kb):
                        session.wait_for_libraries()
                    for session, board, other, label in [(ka, ba, bb, "A"), (kb, bb, ba, "B")]:
                        with self.assertRaisesRegex(RuntimeError, "工程"):
                            active_board(session, other)
                        for x in (20, 40):
                            insert(board, dict(PART, description=label, manufacturer=label), x, 30,
                                   lambda: active_board(session, board))
                        if label == "A":
                            self.assertFalse(bb.get_footprints())
                        board.save()
                    with patch.object(ka, "lcsc_peer", (a[2][1], -1)):
                        with self.assertRaisesRegex(RuntimeError, "冲突"):
                            verify_peer(ka)
            from pcb_host import fields
            for path, label in zip(paths, ("A", "B")):
                with connect(CLI, path) as k:
                    self.assertEqual([fields(f)["Manufacturer"].text.value
                                      for f in k.get_board().get_footprints()], [label, label])

    def test_nested_shared_leaf_and_switch_during_handoff(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = repeated(Path(tmp))
            with connect(CLI, path) as server, editor_connection(*endpoint(server)) as k:
                sch = k.get_schematic()
                root, _, left, _, right = [sch.for_sheet(s) for s in sch.iter_sheets()]
                self.assertEqual(sheet_key(left.document)[2][-1], sheet_key(right.document)[2][-1])
                self.assertNotEqual(sheet_key(left.document), sheet_key(right.document))
                with show(k, right):
                    target = current_sheet(k)
                    self.assertEqual(target.lcsc_instances, 2)
                    active_sheet(k, target)
                    with self.assertRaisesRegex(RuntimeError, "切换"):
                        current_sheet(k, left)
                    with patch("cursor.check_editor"), patch("cursor.identity", return_value=(1, 2)), patch(
                            "cursor.paste_command", return_value=5033), patch(
                            "cursor.copy_selection", side_effect=lambda *_: right.document.CopyFrom(left.document)), patch(
                            "cursor.dispatch_paste") as send:
                        with self.assertRaisesRegex(RuntimeError, "切换"):
                            cursor.handoff(k, target, (1, 2), "test", activated=True)
                        send.assert_not_called()
                k.load_all_libraries(LibraryType.LT_SYMBOL)
                k.wait_for_libraries()
                for x in (40, 65):
                    with show(k, target):
                        verified = current_sheet(k, target)
                        active_sheet(k, verified)
                    item = place(verified, PART, x, 40, test_reference=f"R{x}")
                    self.assertEqual(item.path.proto.path, target.document.sheet_path.path)
                self.assertFalse(root.get_symbols())
                sch.save()
            with connect(CLI, path) as k:
                sch = k.get_schematic()
                pages = [sch.for_sheet(s) for s in sch.iter_sheets()]
                for i, page in enumerate(pages):
                    symbols = page.get_symbols()
                    self.assertEqual(len(symbols), 2 if i in (2, 4) else 0)
                    for symbol in symbols:
                        self.assertEqual(symbol.path.proto.path, page.document.sheet_path.path)

    def test_pcb_switch_after_copy(self):
        board = Mock()
        board.get_selection.return_value = board.get_footprints.return_value = []
        guard = Mock(side_effect=[None, None, RuntimeError("工程已切换")])
        with patch("pcb_host.paste_command", return_value=5033), patch(
                "pcb_host.copy_selection"), patch("pcb_host.dispatch_paste") as send:
            with self.assertRaisesRegex(RuntimeError, "切换"):
                paste_footprint(board, (1, 2), Mock(), guard, Mock())
            send.assert_not_called()

    def test_window_and_scope_are_pinned(self):
        window = (101, 202)
        with patch.dict("os.environ", {"LCSC_LAUNCH_WINDOW": "[101,203]"}), patch(
                "resident.foreground_identity", return_value=window):
            with self.assertRaisesRegex(RuntimeError, "切换"):
                launch_window()
        socket = uuid.uuid4().hex
        with activation(window, socket, "a") as wake:
            self.assertFalse(wake_existing(socket, "a", 1, window, "pcb"))
            self.assertFalse(wake_existing(socket, "a", 1, (102, 202)))
            self.assertFalse(wake())

    def test_clipboard_turn_and_timeout_do_not_retry(self):
        def take():
            with cursor.clipboard_turn():
                pass
        with cursor.clipboard_turn():
            from concurrent.futures import ThreadPoolExecutor
            with ThreadPoolExecutor(1) as pool:
                with self.assertRaisesRegex(RuntimeError, "另一个"):
                    pool.submit(take).result(timeout=2)
        take()
        with patch("cursor.ct.windll", Mock()) as desktop:
            desktop.user32.SendMessageTimeoutW.return_value = 0
            with self.assertRaisesRegex(RuntimeError, "未自动重试"):
                cursor.dispatch_paste((1, 2), 5033)
            desktop.user32.SendMessageTimeoutW.assert_called_once()
