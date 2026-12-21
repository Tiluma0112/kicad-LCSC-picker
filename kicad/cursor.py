"""KiCad 11 Windows schematic selection and native paste handoff."""
import ctypes as ct
from contextlib import contextmanager
from ctypes import wintypes as wt
from functools import lru_cache
import json
from pathlib import Path
import re
import time
import uuid

from placement import current_sheet, native_spec, PARTS
from resident import foreground_identity as identity
from editor_session import active_sheet


@lru_cache(maxsize=4)
def _read_template(source, symbol, mtime_ns, length):
    fragment = source.read_text(encoding="utf-8")
    if not fragment.startswith("(lib_symbols") or f'(lib_id "{symbol}")' not in fragment:
        raise ValueError("原生符号模板损坏")
    return fragment


def template(code):
    source = Path(__file__).with_name("templates") / (code + ".sexp")
    stat = source.stat()
    return _read_template(source, PARTS[code]["symbol"], stat.st_mtime_ns, stat.st_size)


def warm_templates():
    for code in PARTS:
        try:
            template(code)
        except (OSError, ValueError):
            pass  # Report only if the affected part is selected.


def selection(part):
    spec = native_spec(part)
    fragment = template(part["lcsc"])
    fields = {"Datasheet": part["datasheet"], "Description": part["description"],
              "Manufacturer": part["manufacturer"], "Library Type": part["library_type"],
              "LCSC": part["lcsc"], "MPN": part["mpn"],
              "Value": spec["value"], "Footprint": spec["footprint"]}
    def replace(match):
        key = match[1]
        value = str(fields.pop(key)).replace("\0", "").replace("\r", " ").replace("\n", " ")
        return f'(property "{key}" ' + json.dumps(value, ensure_ascii=False)
    fragment = re.sub(r'(?m)^\t\t\(property "([^"]+)" "(?:[^"\\]|\\.)*"',
                      lambda m: "\t\t" + replace(m) if m[1] in fields else m[0], fragment)
    if fields:
        raise ValueError("符号字段不完整")
    return re.sub(r'\(uuid "[^"]+"\)', lambda _: f'(uuid "{uuid.uuid4()}")', fragment)


def check_editor(window, sheet, *, pcb=False):
    hwnd, pid = window
    kernel = ct.windll.kernel32
    kernel.OpenProcess.restype = wt.HANDLE
    handle = wt.HANDLE(kernel.OpenProcess(0x1000, False, pid))
    if not handle:
        raise RuntimeError("无法确认原理图进程")
    try:
        path = ct.create_unicode_buffer(32768)
        length = wt.DWORD(len(path))
        if not kernel.QueryFullProcessImageNameW(handle, 0, path, ct.byref(length)):
            raise ct.WinError()
        if Path(path.value).name.lower() not in {"pcbnew.exe" if pcb else "eeschema.exe", "kicad.exe"}:
            raise RuntimeError("前台窗口不属于 KiCad")
    finally:
        kernel.CloseHandle(handle)
    title = ct.create_unicode_buffer(2048)
    ct.windll.user32.GetWindowTextW(wt.HWND(hwnd), title, len(title))
    project = Path(sheet.document.board_filename).stem if pcb else sheet.document.project.name
    if not project or project.casefold() not in title.value.casefold():
        raise RuntimeError("当前窗口与工程不一致，请从目标编辑器重新启动")


def foreground(window, *, source=None, trace=None):
    active = identity()
    if active == window:
        return
    if source and active != source:
        raise RuntimeError("活动窗口已切换，已停止放置")
    accepted = ct.windll.user32.SetForegroundWindow(wt.HWND(window[0]))
    if trace:
        trace.record["focus_accepted"] = bool(accepted)
    deadline = time.monotonic() + .5
    for attempt in range(55):
        try:
            active = identity()
        except RuntimeError:
            # Windows can have no active window briefly during activation.
            active = None
        if active == window:
            return
        if source and active and active != source:
            raise RuntimeError("活动窗口已切换，已停止放置")
        if time.monotonic() >= deadline:
            break
        time.sleep(.001 if attempt < 5 else .01)
    raise RuntimeError("无法返回编辑器窗口，已停止放置。请从原窗口重新打开选择器")


def _open_clipboard(user, hwnd, attempts=8, delay=0.015):
    """Open the Win32 clipboard, tolerating brief holds by clipboard listeners."""
    for attempt in range(attempts):
        if user.OpenClipboard(hwnd):
            return True
        if attempt + 1 < attempts:
            time.sleep(delay)
    return False


def copy_selection(hwnd, text):
    kernel, user = ct.windll.kernel32, ct.windll.user32
    kernel.GlobalAlloc.restype = kernel.GlobalLock.restype = wt.HANDLE
    user.SetClipboardData.restype = wt.HANDLE
    raw = (text + "\0").encode("utf-16-le")
    block = wt.HANDLE(kernel.GlobalAlloc(2, len(raw)))
    if not block:
        raise MemoryError()
    try:
        ptr = kernel.GlobalLock(block)
        if not ptr:
            raise ct.WinError()
        ct.memmove(ptr, raw, len(raw))
        kernel.GlobalUnlock(block)
        if not _open_clipboard(user, wt.HWND(hwnd)):
            raise RuntimeError("剪贴板正被占用，请重试")
        try:
            if not user.EmptyClipboard() or not user.SetClipboardData(13, block):
                raise ct.WinError()
            block = None
        finally:
            user.CloseClipboard()
    finally:
        if block:
            kernel.GlobalFree(block)


def clipboard_matches(text):
    kernel, user = ct.windll.kernel32, ct.windll.user32
    user.GetClipboardData.restype = kernel.GlobalLock.restype = wt.HANDLE
    kernel.GlobalSize.restype = ct.c_size_t
    if not _open_clipboard(user, None):
        return False
    try:
        block = wt.HANDLE(user.GetClipboardData(13))
        ptr = kernel.GlobalLock(block) if block else None
        if not ptr:
            return False
        try:
            raw = (text + "\0").encode("utf-16-le")
            return kernel.GlobalSize(block) >= len(raw) and ct.string_at(ptr, len(raw)) == raw
        finally:
            kernel.GlobalUnlock(block)
    finally:
        user.CloseClipboard()


def paste_command(hwnd):
    """Find the editor's actual Paste menu ID, never guess a wx command ID."""
    user = ct.windll.user32
    user.GetMenu.restype = user.GetSubMenu.restype = wt.HMENU
    menu = wt.HMENU(user.GetMenu(wt.HWND(hwnd)))
    matches = []
    for i in range(user.GetMenuItemCount(menu)):
        sub = wt.HMENU(user.GetSubMenu(menu, i))
        for j in range(user.GetMenuItemCount(sub)):
            label = ct.create_unicode_buffer(256)
            user.GetMenuStringW(sub, j, label, len(label), 0x400)
            title, _, shortcut = label.value.replace("&", "").partition("\t")
            if shortcut.strip().lower() == "ctrl+v" and (
                    title.strip().lower() == "paste" or title.strip().startswith("粘贴")):
                command = user.GetMenuItemID(sub, j)
                if 0 < command <= 65535:
                    matches.append(command)
    if len(matches) != 1:
        return None
    return matches[0]


@contextmanager
def clipboard_turn():
    """One clipboard owner across every PCB and schematic picker on this desktop."""
    kernel = ct.WinDLL("kernel32", use_last_error=True)
    kernel.CreateMutexW.restype = wt.HANDLE
    handle = wt.HANDLE(kernel.CreateMutexW(None, False, r"Local\LCSC11-Paste"))
    if not handle:
        raise ct.WinError(ct.get_last_error())
    try:
        if kernel.WaitForSingleObject(handle, 0) not in (0, 0x80):
            raise RuntimeError("另一个 KiCad 窗口正在放置，请重新选用")
        try:
            yield
        finally:
            kernel.ReleaseMutex(handle)
    finally:
        kernel.CloseHandle(handle)


def dispatch_paste(window, command):
    # Hold the clipboard turn until the editor handles WM_COMMAND. Never
    # enqueue a second command if the editor is busy or the outcome is unknown.
    # KiCad may spend >1.5s parsing large footprints or warming caches on the
    # UI thread right after window focus; use a 5s timeout to avoid false alarms.
    result = ct.c_size_t()
    if not ct.windll.user32.SendMessageTimeoutW(
            wt.HWND(window[0]), 0x0111, command, 0, 0x23, 5000, ct.byref(result)):
        err = ct.get_last_error()
        detail = "（编辑器响应超时）" if err == 1460 else f"（Win32 错误 {err}）" if err else ""
        raise RuntimeError(f"无法确认编辑器已处理粘贴命令{detail}，请检查原窗口。未自动重试")


def handoff(k, original, window, fragment, mark=None, *, activated=False):
    check_editor(window, original)
    if activated:
        if identity() != window:
            raise RuntimeError("准备期间活动窗口已切换，已停止放置")
    else:
        foreground(window)
    if mark:
        mark("focused")
    command = paste_command(window[0])
    current_sheet(k, original)
    if not command:
        raise RuntimeError("未找到唯一的原理图粘贴命令，已停止")
    with clipboard_turn():
        active_sheet(k, original)
        if identity() != window:
            raise RuntimeError("活动窗口已切换，已停止放置")
        if mark:
            mark("verified")
        copy_selection(window[0], fragment)
        active_sheet(k, original)
        if identity() != window:
            raise RuntimeError("活动窗口已切换，已停止放置")
        if not clipboard_matches(fragment):
            raise RuntimeError("剪贴板内容已变化或被其他程序占用，已停止放置")
        if mark:
            mark("clipboard")
        dispatch_paste(window, command)
    return command
