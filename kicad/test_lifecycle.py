"""No desktop access. Crash only subprocesses created by these tests."""
from concurrent.futures import ThreadPoolExecutor
import ctypes as ct
from ctypes import wintypes as wt
import io
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import Mock, patch

from assets import run_cli
from lifecycle import stop_child
from match_worker import MatchWorker
from pcb_host import ScratchSession
from resident import Trace, run_picker, selected_lines


class LifecycleTests(unittest.TestCase):
    def test_host_crash_reaps_all_descendants(self):
        program = """
import os, subprocess, sys
from lifecycle import protect_tree
protect_tree()
children = [subprocess.Popen([sys.executable,'-c','import time;time.sleep(10)'],
            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL) for _ in range(3)]
print(*(child.pid for child in children), flush=True)
sys.stdin.readline()
os._exit(17)
"""
        kernel = ct.WinDLL("kernel32", use_last_error=True)
        kernel.OpenProcess.restype = wt.HANDLE
        handles = []
        with subprocess.Popen([sys.executable, "-c", program], cwd=Path(__file__).parent,
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE) as proc:
            try:
                for pid in proc.stdout.readline().split():
                    handle = wt.HANDLE(kernel.OpenProcess(0x100000, False, int(pid)))
                    self.assertTrue(handle)
                    handles.append(handle)
                self.assertEqual(len(handles), 3)
                start = time.monotonic()
                proc.stdin.write(b"\n")
                proc.stdin.flush()
                self.assertEqual(proc.wait(timeout=2), 17)
                for handle in handles:
                    self.assertEqual(kernel.WaitForSingleObject(handle, 2000), 0)
                self.assertLess(time.monotonic()-start, 2)
            finally:
                stop_child(proc)
                for handle in handles:
                    kernel.CloseHandle(handle)

    def test_scratch_restart_and_cleanup(self):
        with tempfile.TemporaryDirectory() as tmp, ThreadPoolExecutor(1) as pool:
            slot = ScratchSession(pool, tmp)
            try:
                first = slot.result()
                old = first._server._process
                stop_child(old)
                second = slot.result()
                current = second._server._process
                self.assertNotEqual(first.pcb_root, second.pcb_root)
                self.assertFalse(second.pcb_board.get_footprints())
                start = time.monotonic()
                slot.close()
                self.assertIsNotNone(current.poll())
                self.assertTrue(current.stdout.closed and current.stderr.closed)
                self.assertLess(time.monotonic()-start, 2)
            finally:
                slot.close()

    def test_match_worker_crash_loses_no_new_request(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            run_cli(root, True, "init", "--empty")
            with MatchWorker(root) as worker:
                for attempt in range(2):
                    with self.assertRaises(RuntimeError) as error:
                        run_cli(root, True, "match", "BAD", "--json")
                    self.assertNotIn("匹配服务中断", str(error.exception))
                    if not attempt:
                        first = worker.proc
                        stop_child(first)
                self.assertIsNot(first, worker.proc)
                second = worker.proc
            self.assertIsNotNone(second.poll())

    def test_reader_releases_on_editor_exit(self):
        with subprocess.Popen([sys.executable, "-c", "import time;time.sleep(10)"],
                              stdout=subprocess.PIPE) as proc:
            try:
                with patch("resident.owns", side_effect=[True, False]):
                    self.assertEqual(list(selected_lines(proc, (1, 2))), [])
            finally:
                stop_child(proc)

    def test_timeout_and_crash_do_not_place(self):
        place = Mock()
        for started, reason in ((1, "启动超时"), (None, "意外退出")):
            process = Mock(pid=10, stdout=io.BytesIO())
            process.wait.return_value = 1
            with patch("resident.owns", return_value=True), patch("resident.visible_picker", return_value=None), patch(
                    "resident.ct.windll", Mock()), self.assertRaisesRegex(RuntimeError, reason):
                run_picker(process, None, True, (1, 2), None, lambda: False,
                           lambda: True, place, Trace(), started, pcb=True)
        place.assert_not_called()
