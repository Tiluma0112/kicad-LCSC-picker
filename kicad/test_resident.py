"""No editor or desktop access. Window calls are mocked."""
import io
import json
import os
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch, Mock
import uuid

from placement import choose_cursor
from resident import Trace, activation, run_picker, raise_picker, wake_existing
from shortcut import Shortcut, chord, HOTKEY_ID
import cursor


def line(action, number, **fields):
    return b"LCSC11 " + json.dumps(dict(action=action, id=number, **fields)).encode() + b"\n"


class SessionTests(unittest.TestCase):
    @unittest.skipUnless(os.name == "nt", "Windows named event")
    def test_toolbar_direct_wake(self):
        editor = (101, 202)
        key = uuid.uuid4().hex
        with patch("resident.foreground_identity", return_value=editor), patch(
                "resident.ct.windll", Mock()) as desktop:
            self.assertFalse(wake_existing(key, "a", 1234))
            with activation(editor, key, "a") as wake:
                self.assertFalse(wake_existing(key, "b", 1234))
                self.assertTrue(wake_existing(key, "a", 1234))
                self.assertEqual(wake(), 1234)
                self.assertFalse(wake())
                self.assertEqual(desktop.user32.AllowSetForegroundWindow.call_args.args[0].value,
                                 os.getpid())

    def test_shortcut_settings(self):
        self.assertEqual(chord("ctrl + Alt + l"), (0x4003, ord("L")))
        self.assertEqual(chord("Ctrl+Shift+F6"), (0x4006, 0x75))
        self.assertEqual(chord("Alt+F12"), (0x4001, 0x7B))
        self.assertEqual(chord("Alt+Space"), (0x4001, 0x20))
        self.assertEqual(chord("Shift+F9"), (0x4004, 0x78))
        for value in ("", "L", "shift+a", "ctrl+ctrl+l", "ctrl++", "ctrl+Esc"):
            self.assertIsNone(chord(value))

    def test_shortcut_only_for_active_editor(self):
        user = Mock()
        user.GetForegroundWindow.return_value = 42
        user.PeekMessageW.return_value = 0
        with tempfile.TemporaryDirectory() as root:
            path = Path(root) / "picker-hotkey.txt"
            listener = Shortcut(path, (42, 5), user, Mock())
            self.assertFalse(listener.poll())
            user.RegisterHotKey.assert_called_once_with(None, HOTKEY_ID, 0x4003, ord("L"))
            user.GetForegroundWindow.return_value = 43
            self.assertFalse(listener.poll())
            user.UnregisterHotKey.assert_called_once()
            path.write_text("", encoding="utf-8")
            user.GetForegroundWindow.return_value = 42
            self.assertFalse(listener.poll())
            self.assertEqual(user.RegisterHotKey.call_count, 1)
            listener.release()
            path.write_text("Alt+F8", encoding="utf-8")
            with patch.object(listener, "_drain", return_value=True):
                self.assertTrue(listener.poll())
            user.RegisterHotKey.assert_called_with(None, HOTKEY_ID, 0x4001, 0x77)
            listener.release()

    def test_shortcut_conflict_does_not_trigger(self):
        user, report = Mock(), Mock()
        user.GetForegroundWindow.return_value = 42
        user.RegisterHotKey.return_value = False
        with tempfile.TemporaryDirectory() as root:
            listener = Shortcut(Path(root)/"key", (42, 5), user, report)
            self.assertFalse(listener.poll())
            self.assertFalse(listener.poll())
            report.assert_called_once_with("shortcut_unavailable")
            user.PeekMessageW.assert_not_called()

    def test_minimized_picker_restores_and_verifies_focus(self):
        user = Mock()
        user.GetForegroundWindow.side_effect = [12, 12, 14]
        user.IsIconic.return_value = True
        with patch("resident.owns", return_value=True):
            self.assertTrue(raise_picker(user, (12, 13), (14, 15)))
        self.assertEqual(user.ShowWindow.call_args.args[1], 9)
        user.SetForegroundWindow.assert_called_once()

    def test_unrelated_app_keeps_focus(self):
        user = Mock()
        user.GetForegroundWindow.return_value = 55
        with patch("resident.owns", return_value=True):
            self.assertFalse(raise_picker(user, (12, 13), (14, 15)))
        user.ShowWindow.assert_not_called()
        user.SetForegroundWindow.assert_not_called()

    @unittest.skipUnless(os.name == "nt", "Windows named event")
    def test_activation_scoped_and_consumed_once(self):
        key = uuid.uuid4().hex
        with activation((1, 2), key, "a") as wake:
            with activation((1, 2), key, "b") as other:
                self.assertFalse(other())
            self.assertFalse(wake())
            with activation((1, 2), key, "a") as secondary:
                self.assertIsNone(secondary)
            self.assertTrue(wake())
            self.assertFalse(wake())
        with activation((1, 2), key, "a") as again:
            self.assertFalse(again())

    def test_stale_commit(self):
        part = {"lcsc": "C1"}
        proc = SimpleNamespace(stdin=io.BytesIO(), stdout=io.BytesIO(
            line("prepare", 1, part=part) + line("commit", 2, lcsc="C1")))
        with patch("assets.prepare", return_value=SimpleNamespace(part=part, review="")):
            with self.assertRaisesRegex(RuntimeError, "失效"):
                choose_cursor(proc, None, True, trace=Trace())
        self.assertEqual(json.loads(proc.stdin.getvalue())["id"], 1)

    def test_replay(self):
        trace = Trace()
        trace.start(9)
        trace.finish("cancelled")
        with self.assertRaisesRegex(RuntimeError, "重复"):
            trace.start(9)

    def run_sequence(self, same_sheet, pcb=False):
        editor, picker = (12, 13), (14, 15)
        part = {"lcsc": "C1"}
        stream = b"".join(line("prepare", i, part=part) +
                          line("commit", i, lcsc="C1", ui_us=75) for i in (1, 2))
        proc = SimpleNamespace(pid=15, stdout=io.BytesIO(stream), stdin=io.BytesIO(),
                               wait=lambda **kw: 0)
        calls = []
        def place(request, trace):
            calls.append(trace.last)
            trace.finish("paste_queued")

        desktop = Mock()
        desktop.user32.GetForegroundWindow.side_effect = [12, 12, 12, 14]
        desktop.user32.IsIconic.return_value = False
        desktop.user32.IsWindowVisible.return_value = False
        with tempfile.TemporaryDirectory() as tmp, patch(
                "resident.ct.windll", desktop, create=True), patch(
                "resident.owns", return_value=True), patch(
                "cursor.check_editor") as check, patch(
                "cursor.identity", side_effect=[picker, picker, editor,
                                                picker, picker, editor]), patch(
                "assets.prepare", return_value=SimpleNamespace(part=part, review="")):
            log = Path(tmp) / "trace"
            changed = run_picker(proc, None, True, editor, None,
                                 Mock(side_effect=[False, False, True, False, False]),
                                 lambda: same_sheet, place, Trace(log), pcb=pcb)
            check.assert_called_with(editor, None, pcb=pcb)
            records = [json.loads(s) for s in log.read_text().splitlines()]
            self.assertEqual([r["id"] for r in records], calls)
            self.assertTrue(all("paste_queued" in r["elapsed_us"] for r in records))
            self.assertEqual(changed, not same_sheet)
            self.assertEqual(calls, [1, 2] if same_sheet else [1])
            events = [(name, args[0].value) for name, args, _ in desktop.user32.mock_calls
                      if name in ("SetForegroundWindow", "ShowWindow", "ShowWindowAsync")]
            transfer = [("SetForegroundWindow", 12), ("ShowWindowAsync", 14)]
            restore = [("ShowWindow", 14), ("SetForegroundWindow", 14)]
            self.assertEqual(events, transfer + (restore + transfer if same_sheet else []))
            self.assertTrue(all("editor_active" in r["elapsed_us"] for r in records))

    def test_foreground_transition_transient_null(self):
        editor, picker = (12, 13), (14, 15)
        with patch("resident.ct.windll", Mock(), create=True), patch(
                "cursor.identity", side_effect=[picker, RuntimeError(), editor]), patch(
                "cursor.time.sleep"):
            cursor.foreground(editor, source=picker)

    def test_denied_activation_does_not_hide_or_place(self):
        picker = (14, 15)
        part = {"lcsc": "C1"}
        proc = SimpleNamespace(pid=15, stdout=io.BytesIO(
            line("prepare", 1, part=part) + line("commit", 1, lcsc="C1", focus_granted=False)),
            stdin=io.BytesIO())
        desktop, place = Mock(), Mock()
        desktop.user32.SetForegroundWindow.return_value = 0
        with patch("resident.ct.windll", desktop, create=True), patch(
                "resident.owns", return_value=True), patch("cursor.check_editor"), patch(
                "cursor.identity", return_value=picker), patch("cursor.time.sleep"), patch(
                "assets.prepare", return_value=SimpleNamespace(part=part, review="")):
            with self.assertRaisesRegex(RuntimeError, "无法返回"):
                run_picker(proc, None, True, (12, 13), None, lambda: False,
                           lambda: True, place, Trace())
        desktop.user32.ShowWindow.assert_not_called()
        place.assert_not_called()

    def test_switched_away_after_activation_never_refocuses_or_copies(self):
        with patch("cursor.check_editor"), patch("cursor.identity", return_value=(99, 22)), patch(
                "cursor.foreground") as focus, patch("cursor.copy_selection") as copy:
            with self.assertRaisesRegex(RuntimeError, "窗口已切换"):
                cursor.handoff(None, None, (12, 13), "unused", activated=True)
            focus.assert_not_called()
            copy.assert_not_called()

    def test_second_use(self):
        self.run_sequence(True)

    def test_changed_sheet_discards_old_stream(self):
        self.run_sequence(False)

    def test_pcb_repeat_and_change_to_selection(self):
        self.run_sequence(True, pcb=True)
        self.run_sequence(False, pcb=True)
