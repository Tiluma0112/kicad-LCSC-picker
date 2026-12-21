"""One private picker pipe per KiCad editor. The named event only requests focus."""
from contextlib import contextmanager
import ctypes as ct
from ctypes import wintypes as wt
import hashlib
import json
import mmap
import os
import struct
import subprocess
from pathlib import Path
import queue
import threading
import time
from shortcut import Shortcut


def foreground_identity():
    user = ct.windll.user32
    user.GetForegroundWindow.restype = wt.HWND
    hwnd = user.GetForegroundWindow()
    pid = wt.DWORD()
    user.GetWindowThreadProcessId(wt.HWND(hwnd), ct.byref(pid))
    if not hwnd or not pid.value:
        raise RuntimeError("未找到 KiCad 编辑器窗口")
    return hwnd, pid.value


class Trace:
    def __init__(self, path=None, *, window=None, document=None):
        self.path = path
        self.last = 0
        self.record = None
        self.target = {}
        if window and document is not None:
            project = os.path.normcase(os.path.normpath(document.project.path))
            self.target = dict(editor_pid=window[1], hwnd=window[0],
                               project_key=hashlib.sha256(project.encode()).hexdigest()[:16])
            if document.board_filename:
                self.target["board"] = document.board_filename
            else:
                self.target["sheet_ids"] = [item.value for item in document.sheet_path.path]
                self.target["sheet"] = document.sheet_path.path_human_readable

    def start(self, number):
        if number is not None:
            if type(number) is not int or number <= self.last:
                raise RuntimeError("重复或过期的放置请求")
            self.last = number
        self.started = time.perf_counter_ns()
        self.record = dict(pid=os.getpid(), id=number, time_ns=time.time_ns(), elapsed_us={}, **self.target)

    def mark(self, stage):
        self.record["elapsed_us"][stage] = (time.perf_counter_ns() - self.started) // 1000

    def commit(self, ui_us, focus_granted=None):
        self.record["ui_us"] = ui_us
        self.record["focus_granted"] = focus_granted
        self.mark("commit")

    def finish(self, result):
        if self.record is None:
            return
        self.mark(result)
        record, self.record = self.record, None
        if self.path:
            try:
                with Path(self.path).open("a", encoding="utf-8") as out:
                    print(json.dumps(record), file=out)
            except OSError:
                pass  # Diagnostics must never trigger a second paste.

    def activation(self, source, started=None, focused=None):
        if not self.path:
            return
        row = dict(pid=os.getpid(), time_ns=time.time_ns(), source=source, focused=focused, **self.target)
        if started:
            row["elapsed_us"] = (time.perf_counter_ns() - started) // 1000
        try:
            with Path(self.path).with_name("activation.jsonl").open("a", encoding="utf-8") as out:
                print(json.dumps(row), file=out)
        except OSError:
            pass


def session_key(window, socket, token, scope):
    return hashlib.sha256(json.dumps([scope, window, socket, token]).encode()).hexdigest()


def launch_window():
    window = foreground_identity()
    captured = os.environ.pop("LCSC_LAUNCH_WINDOW", "")
    if captured and tuple(json.loads(captured)) != window:
        raise RuntimeError("启动期间活动窗口已切换，请从原窗口重新打开选择器")
    return window


def wake_existing(socket, token, started, window=None, scope="schematic"):
    """Fast path for the toolbar launcher, with no KiCad client or extra host."""
    window = window or foreground_identity()
    kernel = ct.WinDLL("kernel32", use_last_error=True)
    kernel.OpenEventW.restype = wt.HANDLE
    name = "Local\\LCSC11-" + session_key(window, socket, token, scope)
    handle = wt.HANDLE(kernel.OpenEventW(2, False, name))
    if not handle:
        return False
    try:
        with activation(window, socket, token, started, scope) as wake:
            return wake is None
    finally:
        kernel.CloseHandle(handle)


@contextmanager
def activation(window, socket, token, started=None, scope="schematic"):
    kernel = ct.WinDLL("kernel32", use_last_error=True)
    kernel.CreateEventW.restype = wt.HANDLE
    key = session_key(window, socket, token, scope)
    ct.set_last_error(0)
    handle = wt.HANDLE(kernel.CreateEventW(None, False, False, "Local\\LCSC11-" + key))
    existing = ct.get_last_error() == 183
    if not handle:
        raise ct.WinError(ct.get_last_error())
    try:
        # Share only the host PID and time of the latest toolbar invocation.
        # Let the foreground launcher's grant reach the already running host.
        shared = mmap.mmap(-1, 12, tagname="Local\\LCSC11-owner-" + key)
        if existing:
            owner = struct.unpack("<I", shared[:4])[0]
            if started and 1 < owner < 0xffffffff:
                ct.windll.user32.AllowSetForegroundWindow(wt.DWORD(owner))
                shared[4:] = struct.pack("<Q", started)
            if not kernel.SetEvent(handle):
                raise ct.WinError(ct.get_last_error())
            yield None
        else:
            shared[:4] = struct.pack("<I", os.getpid())
            def consume():
                result = kernel.WaitForSingleObject(handle, 0)
                if result not in (0, 258):
                    raise ct.WinError(ct.get_last_error())
                return (struct.unpack("<Q", shared[4:])[0] or True) if result == 0 else False
            yield consume
    finally:
        kernel.CloseHandle(handle)
        if "shared" in locals():
            shared.close()


def owns(window):
    pid = wt.DWORD()
    ct.windll.user32.GetWindowThreadProcessId(wt.HWND(window[0]), ct.byref(pid))
    return pid.value == window[1]


def visible_picker(pid):
    """On a second toolbar click the user may have left the picker behind KiCad."""
    user = ct.windll.user32
    windows = []

    @ct.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM)
    def collect(hwnd, _):
        if owns((hwnd, pid)) and user.IsWindowVisible(wt.HWND(hwnd)):
            title = ct.create_unicode_buffer(256)
            user.GetWindowTextW(wt.HWND(hwnd), title, len(title))
            if title.value.startswith("LCSC Picker"):
                windows.append((hwnd, pid))
        return True

    user.EnumWindows(collect, 0)
    return windows[0] if len(windows) == 1 else None


def read_lines(stream, messages):
    try:
        for line in stream:
            if line.startswith(b"LCSC11 "):
                messages.put(line)
    finally:
        messages.put(None)


def selected_lines(process, editor):
    """Single-shot PCB edits must also stop if the editor closes first."""
    messages = queue.Queue()
    threading.Thread(target=read_lines, args=(process.stdout, messages), daemon=True).start()
    while owns(editor):
        try:
            line = messages.get(timeout=.1)
        except queue.Empty:
            continue
        if line is None:
            if process.wait(timeout=.5):
                raise RuntimeError("选择器意外退出，已取消编辑")
            return
        yield line


def raise_picker(user, editor, picker):
    """Restore and focus only our own window, without permanent topmost state."""
    if not picker or not owns(picker):
        return False
    hwnd = wt.HWND(picker[0])
    active = user.GetForegroundWindow()
    if active not in (editor[0], picker[0]):
        return False
    if active == picker[0]:
        return True
    if user.IsIconic(hwnd):
        user.ShowWindow(hwnd, 9)
    elif not user.IsWindowVisible(hwnd):
        user.ShowWindow(hwnd, 5)
    user.SetForegroundWindow(hwnd)
    for delay in (0, .001, .002, .004, .008, .016, .024):
        if delay:
            time.sleep(delay)
        active = user.GetForegroundWindow()
        if active == picker[0]:
            return owns(picker)
        if active and active != editor[0]:
            return False
        if active and delay in (.004, .016):
            user.SetForegroundWindow(hwnd)
    return False


def run_picker(process, data, offline, editor, original, wake, same_sheet, place, trace,
               started=None, *, pcb=False, prepare=None, on_approve=None):
    from cursor import identity, check_editor, foreground, warm_templates
    from placement import choose_cursor

    messages = queue.Queue()
    threading.Thread(target=read_lines, args=(process.stdout, messages), daemon=True).start()
    if started and not pcb:
        threading.Thread(target=warm_templates, daemon=True).start()
    picker = None
    hidden = False
    switched = False
    user = ct.windll.user32
    shortcut = Shortcut(data / "picker-hotkey.txt", editor, user, trace.activation) if data else None

    def lines():
        nonlocal hidden, switched, picker
        next_check = 0
        opening = started
        while owns(editor):
            signal = wake()
            pressed = shortcut.poll() if shortcut and not opening else False
            if opening:
                picker = visible_picker(process.pid)
                if not picker and time.perf_counter_ns() - opening > 10_000_000_000:
                    trace.activation("startup_timeout", opening, False)
                    raise RuntimeError("选择器启动超时，请检查安装后重新打开")
                if picker:
                    trace.activation("startup", opening, raise_picker(user, editor, picker))
                    opening = None
            elif (signal or pressed) and user.GetForegroundWindow() == editor[0]:
                since = signal if type(signal) is int else time.perf_counter_ns()
                if shortcut:
                    shortcut.release()
                if not same_sheet():
                    switched = True
                    return
                if not picker or not owns(picker):
                    picker = visible_picker(process.pid)
                focused = raise_picker(user, editor, picker)
                trace.activation("toolbar" if signal else "shortcut", since, focused)
                if focused or (picker and owns(picker) and user.IsWindowVisible(wt.HWND(picker[0]))):
                    hidden = False
            try:
                # Tighter wake latency when hidden/opening so toolbar and hotkey
                # re-activation feel instantaneous without spinning idle CPU.
                line = messages.get(timeout=.004 if hidden or opening or
                                    (shortcut and shortcut.registered) else .03)
            except queue.Empty:
                if time.monotonic() >= next_check:
                    next_check = time.monotonic() + .75
                    try:
                        check_editor(editor, original, pcb=pcb)
                    except RuntimeError:
                        return
                continue
            if line is None:
                try:
                    status = process.wait(timeout=.5)
                except subprocess.TimeoutExpired as exc:
                    raise RuntimeError("选择器通信已中断，请从工具栏重新打开") from exc
                if status:
                    raise RuntimeError("选择器意外退出")
                return
            if hidden:
                raise RuntimeError("选择器已隐藏，已拒绝迟到请求")
            if shortcut:
                shortcut.release()
            opening = None
            yield line

    stream = lines()
    try:
        while True:
            request = choose_cursor(process, data, offline, trace=trace, lines=stream,
                                    prepare=prepare, on_approve=on_approve)
            if request is None:
                return switched
            # Older staged picker binaries close themselves after commit.
            if not trace.last:
                if process.wait(timeout=2):
                    raise RuntimeError("选择器意外退出，已取消")
                place(request, trace)
                return False
            picker = identity()
            if picker[1] != process.pid or not owns(editor):
                raise RuntimeError("活动窗口已切换，已取消放置")
            check_editor(editor, original, pcb=pcb)
            # Keep the foreground picker visible until the editor actually
            # owns focus. Hiding first can activate an unrelated application.
            foreground(editor, source=picker, trace=trace)
            trace.mark("editor_active")
            if not user.ShowWindowAsync(wt.HWND(picker[0]), 0):
                user.ShowWindow(wt.HWND(picker[0]), 0)
            trace.mark("hide_requested")
            hidden = True
            try:
                place(request, trace)
            except Exception as exc:
                if trace.record is not None:
                    trace.record["error_type"] = type(exc).__name__
                    trace.finish("handoff_failed")
                raise
    finally:
        if shortcut:
            shortcut.release()
        trace.finish("aborted")
