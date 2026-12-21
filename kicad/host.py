"""Toolbar host. The editor owns saves and the undo stack."""
import os
from pathlib import Path
import time

ROOT = Path(__file__).resolve().parents[1]


def main():
    started = int(os.environ.pop("LCSC_LAUNCH_NS", "0")) or time.perf_counter_ns()
    socket = os.environ.pop("KICAD_API_SOCKET", None)
    token = os.environ.pop("KICAD_API_TOKEN", None)
    if not socket or not token:
        raise RuntimeError("请从 KiCad 11 原理图工具栏启动，缺少编辑器连接信息")
    from resident import activation, launch_window
    window = launch_window()
    if os.environ.get("LCSC_RESIDENT") == "0":
        return run(socket, token, window, None)
    with activation(window, socket, token, started) as wake:
        if wake is not None:
            run(socket, token, window, wake, started)


def run(socket, token, window, wake, started=None):
    from editor_session import editor_connection, active_sheet
    from placement import current_sheet, pick
    from cursor import identity, handoff, check_editor
    from resident import run_picker, Trace, owns
    from match_worker import MatchWorker
    exe = Path(os.getenv("LCSC_BIN_DIR", ROOT / "target/debug")) / "lcsc-picker-ui.exe"
    if os.environ.get("LCSC_M2_TEST"):
        exe = Path(os.environ["LCSC_M2_TEST"]) / exe.name
    data = Path(os.getenv("LCSC_DATA_DIR", ROOT / "target/catalog-full-data"))
    if not exe.is_file() or not (data / "catalog.db").is_file():
        raise RuntimeError("找不到选择器或本地全量元件库")
    with editor_connection(socket, token, window) as k:
        if identity() != window:
            raise RuntimeError("前台窗口已切换，请从目标图页重试")
        original = current_sheet(k)
        active_sheet(k, original)
        check_editor(window, original)
        def guard():
            check_editor(window, original)
            if identity() != window or not owns(window):
                raise RuntimeError("原理图窗口已切换，已停止写入")
            current_sheet(k, original)
            active_sheet(k, original)

        def place(request, trace=None):
            plan, approved = request
            # The native fragment is already prepared. Only conversion may
            # write files. handoff always rechecks the sheet before copying.
            if plan.convert:
                guard()
            fragment = plan.finish(Path(original.document.project.path), guard, approved)
            if trace:
                trace.mark("assets_ready")
            command = handoff(k, original, window, fragment, trace.mark if trace else None,
                              activated=bool(trace and trace.last))
            if trace:
                trace.finish("paste_queued")
            if os.environ.get("LCSC_M2_TEST"):
                with (Path(os.environ["LCSC_M2_TEST"]) / "handoff.log").open("a", encoding="utf-8") as log:
                    print(original.document.project.name, original.document.sheet_path.path_human_readable,
                          window, plan.part["lcsc"], command, identity() == window, file=log)

        if wake is None:
            request = pick(exe, data, original, cursor=True)
            if request:
                place(request)
            return

        timing = os.environ.get("LCSC_PLACEMENT_TRACE")
        if not timing and os.environ.get("LCSC_M2_TEST"):
            timing = Path(os.environ["LCSC_M2_TEST"]) / "placement.jsonl"
        with MatchWorker(data) as worker:
            def same_sheet():
                now = current_sheet(k)
                active_sheet(k, now)
                return now.document == original.document and now.lcsc_file == original.lcsc_file

            def session(proc, root, offline):
                worker.cancelled = lambda: proc.poll() is not None or not owns(window)
                trace = Trace(timing, window=window, document=original.document)
                return run_picker(proc, root, offline, window, original, wake,
                                  same_sheet, place, trace, started)

            while pick(exe, data, original, cursor=True, resident=session):
                # A fresh toolbar invocation targeted a different sheet.
                if identity() != window:
                    return
                original = current_sheet(k)
                active_sheet(k, original)
                check_editor(window, original)
                started = time.perf_counter_ns()


if __name__ == "__main__":
    from lifecycle import entry
    entry(main)
