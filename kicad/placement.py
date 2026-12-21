"""KiCad 11 native-symbol placement. Only explicitly reviewed catalog identities."""
import math
import os
import json
import subprocess
from pathlib import Path

from kipy.geometry import Vector2
from kipy.proto.common.types import DocumentType
from kipy.schematic_types import SchematicField
from editor_session import sheet_key, writable
from lifecycle import stop_child

PARTS = {
    "C25804": dict(mpn="0603WAF1002T5E", symbol="Device:R", value="10k",
                   footprint="Resistor_SMD:R_0603_1608Metric"),
    "C14663": dict(mpn="CC0603KRX7R9BB104", symbol="Device:C", value="100nF",
                   footprint="Capacitor_SMD:C_0603_1608Metric"),
}


def current_sheet(k, expected=None):
    docs = k.get_open_documents(DocumentType.DOCTYPE_SCHEMATIC)
    if len(docs) != 1 or not docs[0].sheet_path.path or not docs[0].project.path:
        raise RuntimeError("无法唯一确定当前工程和图页，已停止放置")
    doc = docs[0]
    sch = k.get_schematic()
    if doc.project != sch.document.project:
        raise RuntimeError("工程已切换")
    hierarchy = list(sch.iter_sheets())
    path = sheet_key(doc)[2]
    if not all(path):
        raise RuntimeError("当前图页实例路径不完整")
    nodes = {tuple(i.value for i in s.path.proto.path): s for s in hierarchy}
    if len(nodes) != len(hierarchy) or path not in nodes:
        raise RuntimeError("当前图页不在层次结构中")
    sheet = sch.for_sheet(nodes[path])
    if expected is not None and sheet_key(sheet.document) != sheet_key(expected.document):
        raise RuntimeError("工程或图页已切换，已取消。请在目标图页重新打开选择器")
    # Repeated sub-sheets share their backing file. Only the ordered chain of
    # sheet instance UUIDs identifies which copy the user is viewing.
    files = {}
    for key in sorted(nodes, key=len):
        if (not key or not nodes[key].proto.filename or
                (len(key) > 1 and key[:-1] not in files)):
            raise RuntimeError("无法唯一确认图页层次路径")
        parent = Path(doc.project.path) if len(key) == 1 else files[key[:-1]].parent
        files[key] = Path(os.path.normpath(parent / nodes[key].proto.filename))
    for depth in range(1, len(path)+1):
        writable(doc, files[path[:depth]])
    sheet.lcsc_file = files[path].resolve()
    sheet.lcsc_instances = sum(f == files[path] for f in files.values())
    if expected is not None and getattr(expected, "lcsc_file", sheet.lcsc_file) != sheet.lcsc_file:
        raise RuntimeError("图页文件已切换，已取消放置")
    sheet.lcsc_page = nodes[path].proto.page_number
    return sheet


def choose_cursor(process, data, offline, *, trace=None, lines=None, prepare=None, on_approve=None):
    if prepare is None:
        from assets import prepare

    def reply(status, message=""):
        payload = json.dumps(dict(id=request_id, status=status, message=message)) + "\n"
        process.stdin.write(payload.encode())
        process.stdin.flush()

    plan = None
    approved = False
    request_id = None
    for line in process.stdout if lines is None else lines:
        if not line.startswith(b"LCSC11 "):
            continue
        request = json.loads(line.removeprefix(b"LCSC11 "))
        action = request["action"]
        if action != "prepare" and request.get("id") != request_id:
            raise RuntimeError("放置请求已失效")
        if action == "prepare" and plan is None:
            request_id = request.get("id")
            if trace:
                trace.start(request_id)
                trace.record["lcsc"] = request["part"].get("lcsc")
                trace.record["offline"] = offline
            try:
                plan = prepare(data, request["part"], offline)
            except Exception as exc:
                if trace:
                    trace.record["error_type"] = type(exc).__name__
                    if isinstance(exc, ValueError):
                        trace.record["reason"] = str(exc)[:200]
                    trace.finish("prepare_error")
                if hasattr(process, "poll") and process.poll() is not None:
                    return None
                reply("error", str(exc))
                continue
            if trace:
                trace.mark("prepared")
            approved = False
            if plan.review:
                reply("review", plan.review)
            else:
                reply("ready")
        elif action == "cancel" and plan is not None:
            if trace:
                trace.finish("cancelled")
            plan = None
            reply("cancelled")
        elif action == "approve" and plan is not None and plan.review:
            if trace:
                trace.mark("approved")
            if on_approve:
                try:
                    plan = on_approve(plan)
                except Exception as exc:
                    plan = None
                    if trace:
                        trace.record["error_type"] = type(exc).__name__
                        trace.finish("prepare_error")
                    reply("error", str(exc))
                    continue
            approved = True
            reply("ready")
        elif (action == "commit" and plan is not None and (approved or not plan.review)
              and request["lcsc"] == plan.part["lcsc"]):
            if trace:
                trace.commit(request.get("ui_us"), request.get("focus_granted"))
            return plan, approved
        else:
            raise RuntimeError("放置请求顺序不一致，已取消")
    return None


def pick(exe, data, sheet, *, test=False, cursor=False, resident=None, pcb_count=None):
    doc = sheet.document
    env = os.environ.copy()
    env.pop("LCSC_RESIDENT_PIPE", None)
    env.pop("LCSC_SHORTCUT_PATH", None)
    for key in ("KICAD_API_TOKEN", "KICAD_API_SOCKET"):
        env.pop(key, None)
    target = (f"PCB · {doc.board_filename}" if pcb_count is not None else
              doc.project.name + " · " + doc.sheet_path.path_human_readable)
    if pcb_count is None and getattr(sheet, "lcsc_page", None):
        target += f" · 第 {sheet.lcsc_page} 页"
        if sheet.lcsc_instances > 1:
            target += f" · 共享子图（{sheet.lcsc_instances} 个实例同步）"
    env["LCSC_PICKER_KICAD11"] = json.dumps({
        "target": target,
        "pcb_count": pcb_count,
        "parts": PARTS,
        "cursor": cursor,
    })
    args = ["--data-dir", data]
    if (cursor or pcb_count is not None) and env.get("LCSC_M2_TEST"):
        test_dir = Path(env["LCSC_M2_TEST"])
        args = ["--catalog", data / "catalog.db", "--data-dir", test_dir]
        if pcb_count is None or env.get("LCSC_PCB_ONLINE") != "1":
            args.append("--offline")
        if not any((test_dir / "picker").glob("*/view-v1.json")):
            args.extend(["--keyword", "C25804"])
    if test:
        env["LCSC_BENCH_CATALOG"] = str((data / "catalog.db").resolve())
        args = ["--ignored", "--nocapture", "kicad_confirm_from_real_catalog"]
    if cursor or resident:
        if resident:
            env["LCSC_RESIDENT_PIPE"] = str(os.getpid())
            if pcb_count is None or cursor:
                env["LCSC_SHORTCUT_PATH"] = str(data / "picker-hotkey.txt")
        with subprocess.Popen([exe, *args], env=env, stdin=subprocess.PIPE,
                              stdout=subprocess.PIPE) as process:
            try:
                if resident:
                    return resident(process, data, "--offline" in args)
                result = choose_cursor(process, data, "--offline" in args)
                if process.wait(timeout=2) != 0:
                    raise RuntimeError("选择器意外退出，已取消")
                return result
            finally:
                stop_child(process)
    result = subprocess.run([exe, *args], env=env,
                            stdout=subprocess.PIPE, check=True)
    lines = [line.removeprefix(b"LCSC11 ") for line in result.stdout.splitlines()
             if line.startswith(b"LCSC11 ")]
    if not lines:
        if test:
            raise RuntimeError(result.stdout.decode(errors="replace"))
        return None
    line, = lines
    return json.loads(line)


def native_spec(part):
    spec = PARTS.get(part["lcsc"])
    if not spec or part["mpn"] != spec["mpn"] or part["package"] != "0603":
        raise ValueError("料号、型号或封装与已核实的原生映射不符")
    return spec


def validate(part, x, y):
    spec = native_spec(part)
    if not all(math.isfinite(v) and 0 < v <= 2000 for v in (x, y)):
        raise ValueError("无效的毫米坐标")
    return spec


def verify(item, part, x, y):
    spec = validate(part, x, y)
    verify_asset(item, part, spec["symbol"], spec["footprint"], spec["value"], x, y)


def verify_asset(item, part, symbol, footprint, value, x, y):
    if not all(math.isfinite(v) and 0 < v <= 2000 for v in (x, y)):
        raise ValueError("无效的毫米坐标")
    fields = {f.name: f.text.value for f in item.user_fields}
    if (str(item.definition.id) != symbol or item.value != value
            or item.footprint_field.text.value != footprint
            or item.datasheet_field.text.value != part["datasheet"]
            or item.description_field.text.value != part["description"]
            or any(fields.get(k) != part[v] for k, v in
                   [("LCSC", "lcsc"), ("Manufacturer", "manufacturer"), ("MPN", "mpn"),
                    ("Library Type", "library_type")])
            or abs(item.position.x - x * 1e6) > 100 or abs(item.position.y - y * 1e6) > 100):
        raise RuntimeError("回读元件坐标或字段不一致")


def _insert(sheet, part, symbol, footprint, value, x, y, test_reference, check):
    if not all(math.isfinite(v) and 0 < v <= 2000 for v in (x, y)):
        raise ValueError("无效的毫米坐标")
    pos = Vector2.from_xy_mm(x, y)
    if any(abs(s.position.x - pos.x) < 1000 and abs(s.position.y - pos.y) < 1000
           for s in sheet.get_symbols()):
        raise ValueError("目标坐标已有元件，请选择空白位置")
    # KiCad 11 RC cannot UpdateItems on an uncommitted PlaceSymbolFromLibrary.
    # Obtain KiCad's own initialized instance, discard the draft, then submit
    # one CreateItems containing every field in a separate undoable commit.
    draft = sheet.begin_commit()
    try:
        item = sheet.place_symbol_from_library(symbol, pos, reference=test_reference)
    finally:
        sheet.drop_commit(draft)
    commit = sheet.begin_commit()
    try:
        item.value = value
        item.footprint_field.text.value = footprint
        item.datasheet_field.text.value = part["datasheet"]
        item.description_field.text.value = part["description"]
        fields = {f.name: f for f in item.user_fields}
        for name, key in [("LCSC", "lcsc"), ("MPN", "mpn"), ("Manufacturer", "manufacturer"),
                          ("Library Type", "library_type")]:
            field = fields.setdefault(name, SchematicField())
            field.name = name
            field.text.value = part[key]
            field.visible = False
            field.allow_auto_place = True
        item.user_fields = list(fields.values())
        updated, = sheet.create_items([item])
        if updated.path.proto.path != sheet.document.sheet_path.path:
            raise RuntimeError("回读的元件或图页不符")
        check(updated)
    except Exception:
        sheet.drop_commit(commit)
        raise
    sheet.push_commit(commit, "LCSC " + part["lcsc"])
    return updated


def place(sheet, part, x, y, *, test_reference=None):
    spec = validate(part, x, y)
    return _insert(sheet, part, spec["symbol"], spec["footprint"], spec["value"], x, y,
                   test_reference, lambda item: verify(item, part, x, y))


def place_asset(sheet, part, symbol, footprint, value, x, y, *, test_reference=None):
    """Place any verified native or converted library asset with the same
    commit/rollback path as the template coordinate entry."""
    return _insert(sheet, part, symbol, footprint, value, x, y, test_reference,
                   lambda item: verify_asset(item, part, symbol, footprint, value, x, y))
