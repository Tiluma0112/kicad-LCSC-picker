"""Register one configured chord only while the originating editor is active."""
import ctypes as ct
from ctypes import wintypes as wt
import time

DEFAULT = "Ctrl+Alt+L"
HOTKEY_ID = 0x4C43
WM_HOTKEY = 0x0312
MOD_NOREPEAT = 0x4000


NAMED_VK = {
    "SPACE": 0x20,
    "ENTER": 0x0D,
    "RETURN": 0x0D,
    "TAB": 0x09,
    "BACKSPACE": 0x08,
    "DELETE": 0x2E,
    "DEL": 0x2E,
    "INSERT": 0x2D,
    "INS": 0x2D,
    "HOME": 0x24,
    "END": 0x23,
    "PAGEUP": 0x21,
    "PGUP": 0x21,
    "PAGEDOWN": 0x22,
    "PGDN": 0x22,
    "LEFT": 0x25,
    "UP": 0x26,
    "RIGHT": 0x27,
    "DOWN": 0x28,
    "SEMICOLON": 0xBA,
    "EQUALS": 0xBB,
    "COMMA": 0xBC,
    "MINUS": 0xBD,
    "PERIOD": 0xBE,
    "SLASH": 0xBF,
    "BACKTICK": 0xC0,
    "BRACKETLEFT": 0xDB,
    "BACKSLASH": 0xDC,
    "BRACKETRIGHT": 0xDD,
    "QUOTE": 0xDE,
}


def chord(text):
    keys = [s.strip().upper() for s in text.split("+")]
    key = keys.pop()
    mods = {"CTRL": 2, "ALT": 1, "SHIFT": 4}
    if not keys or len(keys) != len(set(keys)) or not set(keys) <= mods.keys():
        return None
    is_fn = key in {f"F{i}" for i in range(1, 13)}
    if len(key) == 1 and key.isascii() and key.isalnum():
        vk = ord(key)
    elif is_fn:
        vk = 0x6F + int(key[1:])
    elif key in NAMED_VK:
        vk = NAMED_VK[key]
    else:
        return None
    if not ({"ALT", "CTRL"} & set(keys)) and not (is_fn and "SHIFT" in keys):
        return None
    return MOD_NOREPEAT | sum(mods[k] for k in keys), vk


class Shortcut:
    def __init__(self, path, editor, user, report):
        self.path = path
        self.editor = editor
        self.user = user
        self.report = report
        self.registered = False
        self.retry = 0
        self.conflict = False

    def release(self):
        if self.registered:
            self.user.UnregisterHotKey(None, HOTKEY_ID)
            self.registered = False
            self._drain()
        self.retry = 0

    def _drain(self):
        msg = wt.MSG()
        pressed = False
        while self.user.PeekMessageW(ct.byref(msg), None, WM_HOTKEY, WM_HOTKEY, 1):
            pressed |= msg.wParam == HOTKEY_ID
        return pressed

    def poll(self):
        if self.user.GetForegroundWindow() != self.editor[0]:
            self.release()
            return False
        if not self.registered and time.monotonic() >= self.retry:
            try:
                value = self.path.read_text(encoding="utf-8").strip()
            except FileNotFoundError:
                value = DEFAULT
            except (OSError, UnicodeError):
                value = ""
            combo = chord(value)
            self.retry = time.monotonic() + 1
            if not combo:
                return False
            self.registered = bool(self.user.RegisterHotKey(None, HOTKEY_ID, *combo))
            if not self.registered and not self.conflict:
                self.report("shortcut_unavailable")
            self.conflict = not self.registered
        return self.registered and self._drain()
