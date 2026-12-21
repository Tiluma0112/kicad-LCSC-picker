"""KiCad 11 Windows toolbar host lifetime. Never attach the editor to our job."""
import ctypes as ct
from ctypes import wintypes as wt
import os
from pathlib import Path
import subprocess
import sys
import threading


class Limits(ct.Structure):
    _fields_ = [("process_time", ct.c_int64), ("job_time", ct.c_int64),
                ("flags", wt.DWORD), ("min_ws", ct.c_size_t), ("max_ws", ct.c_size_t),
                ("active", wt.DWORD), ("affinity", ct.c_size_t), ("priority", wt.DWORD),
                ("scheduling", wt.DWORD), ("io", ct.c_uint64 * 6), ("memory", ct.c_size_t * 4)]


def protect_tree():
    # The host is a dedicated process. Its non-inheritable handle stays open
    # until process exit, so a crash also closes the job's last handle.
    kernel = ct.WinDLL("kernel32", use_last_error=True)
    kernel.CreateJobObjectW.restype = wt.HANDLE
    kernel.GetCurrentProcess.restype = wt.HANDLE
    job = wt.HANDLE(kernel.CreateJobObjectW(None, None))
    if not job:
        raise ct.WinError(ct.get_last_error())
    limits = Limits(flags=0x2000)  # JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
    if not (kernel.SetInformationJobObject(job, 9, ct.byref(limits), ct.sizeof(limits))
            and kernel.AssignProcessToJobObject(job, wt.HANDLE(kernel.GetCurrentProcess()))):
        error = ct.get_last_error()
        kernel.CloseHandle(job)
        raise ct.WinError(error)


def stop_child(proc):
    if proc.poll() is None:
        proc.terminate()
        try:
            proc.wait(timeout=.5)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=.5)


def anchored(main, wx):
    app = wx.App(False)
    app.SetExitOnFrameDelete(False)
    dialog = wx.Dialog(None, title="LCSC Picker", style=0)
    errors = []

    def run():
        try:
            main()
        except BaseException as exc:
            errors.append(exc)
        finally:
            wx.CallAfter(app.ExitMainLoop)

    thread = threading.Thread(target=run, name="lcsc-session", daemon=True)
    wx.CallAfter(thread.start)
    try:
        app.MainLoop()
    finally:
        dialog.Destroy()
    if errors:
        raise errors[0]


def entry(main):
    token = os.environ.get("KICAD_API_TOKEN")
    try:
        protect_tree()
        if os.environ.get("LCSC_WX_ANCHOR") == "1":
            import wx
            anchored(main, wx)
        else:
            main()
    except Exception as exc:
        message = str(exc).replace(token, "***") if token else str(exc)
        directory = os.getenv("LCSC_M2_TEST") or os.getenv("LCSC_LOG_DIR")
        if directory:
            try:
                Path(directory, "last-error.txt").write_text(message, encoding="utf-8")
            except OSError:
                pass
        # All locks and IPC connections are released before notifying the user.
        ct.windll.user32.MessageBoxTimeoutW(None, message, "LCSC · 操作已停止", 0x10, 0, 12000)
        sys.exit(1)
