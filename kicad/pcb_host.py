"""KiCad 11 PCB toolbar. Only the editor owns save and undo."""
import ctypes
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import os
from pathlib import Path
import re
import tempfile
import time
from types import SimpleNamespace
import uuid

from google.protobuf.json_format import MessageToDict
from kipy.board_types import Field, FootprintInstance
from kipy.geometry import Vector2
from kipy.kicad import LibraryType
from editor_session import active_board, editor_connection, TemporaryKiCad

from assets import (Plan, prepare as prepare_assets, ref, designator_prefix,
                    table_change, install_table, install_stamp)
from match_worker import MatchWorker, active_worker
from cursor import (identity, check_editor, foreground, paste_command,
                    copy_selection, clipboard_matches, clipboard_turn, dispatch_paste)
from placement import native_spec, pick, validate, choose_cursor, PARTS
from resident import Trace, owns, activation, run_picker, launch_window, selected_lines

ROOT = Path(__file__).resolve().parents[1]
KEYS = {"LCSC": "lcsc", "MPN": "mpn", "Manufacturer": "manufacturer", "Datasheet": "datasheet"}


class FootprintPlan(Plan):
    def render(self, project):
        if self.state is None:
            return native_spec(self.part)["footprint"]
        if self.convert:
            return "lcsc-picker:LCSC_" + self.part["lcsc"]
        candidate = self.state["footprint"]["selected"]
        if candidate.get("hard_conflicts"):
            raise ValueError("原生封装存在硬冲突")
        return ref(candidate)

    def module(self, project):
        return (project / "lcsc-picker/footprints/lcsc-picker.pretty" /
                f"LCSC_{self.part['lcsc']}.kicad_mod")

    def stage(self, server, guard, approved):
        root = server.pcb_root
        self.staging = root
        name = self.finish(root, guard, approved)
        self.preview = self.module(root).read_bytes()
        digest = hashlib.sha256(self.preview).digest()
        if server.pcb_sources.setdefault(name, digest) != digest:
            raise ValueError("同名封装在本次会话中发生变化，请关闭选择器后重新打开")
        # KiCad 11's headless server lacks ReloadLibrary. The private .pretty
        # directory is registered before startup and new entries load by name.
        if not server.pcb_loaded:
            server.load_all_libraries(LibraryType.LT_FOOTPRINT)
            server.wait_for_libraries()
            server.pcb_loaded = True
        return name

    def install(self, board, guard):
        project = Path(board.document.project.path)
        previous = self.state
        self.finish(project, guard, approved=True)
        if self.module(project).read_bytes() != self.preview:
            raise RuntimeError("项目封装与预览不一致，已停止 PCB 写入")
        # Installing identical geometry into a second project advances the CLI
        # timestamp. Rebase only our private staging stamp after a byte comparison.
        worker = active_worker.get()
        if worker and worker.data == self.data and previous != self.state and (
                dict(previous, updated_at=self.state.get("updated_at")) == self.state):
            code = self.part["lcsc"]
            key = (self.staging.resolve(), code, tuple(self.convert))
            stamp = install_stamp(self.staging, code, self.convert, self.state, self.part)
            if stamp and key in worker.installs and worker.installs[key][1] == stamp[1]:
                worker.installs[key] = stamp


def footprint_for(data, part, offline):
    return prepare_assets(data, part, offline, kinds=("footprint",), plan_type=FootprintPlan)


def fields(item):
    result = {}
    for field in item.texts_and_fields:
        if isinstance(field, Field) and field.name in KEYS:
            if field.name in result:
                raise ValueError("封装中有同名重复字段")
            result[field.name] = field
    return result


def set_fields(item, part):
    known = fields(item)
    next_id = 1 + max(f.id for f in item.texts_and_fields if isinstance(f, Field))
    changes = []
    for name, key in KEYS.items():
        value = (part.get(key) or "").strip()
        if not value or value in ("-", "~"):
            continue
        field = known.get(name)
        old = field.text.value if field else ""
        if old == value:
            continue
        if field is None:
            field = Field(proto=item.datasheet_field.proto)
            field.proto.text.id.value = str(uuid.uuid4())
            field.proto.id.id = next_id
            next_id += 1
            field.name = name
            field.visible = False
            item.definition.add_item(field)
        field.text.value = value
        changes.append(f"{name}  {old or '空'} → {value}")
    return changes


def pad_map(item):
    return sorted((p.number, p.net.name) for p in item.definition.pads)


def snapshot(item):
    return (str(item.definition.id), item.reference_field.text.value, item.value_field.text.value,
            item.position.x, item.position.y, item.layer, item.orientation.degrees, pad_map(item),
            {k: f.text.value for k, f in fields(item).items()},
            item.description_field.text.value)


def transaction(board, action, verify, message):
    commit = board.begin_commit()
    try:
        result = action()
        verify(result)
    except Exception:
        board.drop_commit(commit)
        raise
    board.push_commit(commit, message)
    return result


def library_draft(board, name, pos, **kwargs):
    """Read an initialized instance. Never push a temporary object to the user's board."""
    draft = board.begin_commit()
    try:
        item = board.place_footprint_from_library(name, pos, **kwargs)
    finally:
        board.drop_commit(draft)
    if str(item.definition.id) != name:
        raise ValueError("载入的封装标识与请求不符")
    return item


class ScratchSession:
    """Replace a failed disposable server on the next explicit selection only."""
    def __init__(self, pool, directory):
        self.pool, self.directory = pool, directory
        self.future = None
        self.start()

    def start(self):
        folder = Path(self.directory) / uuid.uuid4().hex
        folder.mkdir()
        self.future = self.pool.submit(open_scratch, folder)

    def result(self):
        if self.future is None:
            self.start()
        try:
            server = self.future.result()
        except Exception:
            self.future = None
            raise
        if server._server._process.poll() is not None:
            self.close()
            self.start()
            return self.future.result()
        return server

    def close(self):
        future, self.future = self.future, None
        if future and not future.cancel() and not future.exception():
            future.result().close()


def open_scratch(directory):
    path = Path(directory) / "Clipboard.kicad_pcb"
    path.with_suffix(".kicad_pro").write_text("{}", encoding="utf-8")
    (path.parent / "lcsc-picker/footprints/lcsc-picker.pretty").mkdir(parents=True, exist_ok=True)
    install_table(table_change(path.parent, "footprint"))
    path.write_text('(kicad_pcb (version 20241229) (generator "pcbnew"))', encoding="utf-8")
    cli = os.environ.get("LCSC_KICAD_CLI", "F:/KiCad11.0/11.0/bin/kicad-cli.exe")
    server = TemporaryKiCad(headless=True, kicad_cli_path=cli, file_path=str(path),
                            kicad_token="", timeout_ms=10000)
    server.pcb_loaded = False
    server.pcb_root = path.parent.resolve()
    try:
        server.pcb_board = server.get_board()
    except Exception:
        server.close()
        raise
    server.pcb_templates = {}
    server.pcb_sources = {}
    return server


def single_footprint(text):
    """Extract just the one top-level footprint, without the scratch board settings."""
    depth = 0
    start = fragment = None
    for token in re.finditer(r'"(?:\\.|[^"\\])*"|[()]', text):
        if token[0] == "(":
            if depth == 1 and text.startswith("(footprint ", token.start()):
                if fragment is not None:
                    raise ValueError("临时板包含多余封装")
                start = token.start()
            depth += 1
        elif token[0] == ")":
            depth -= 1
            if depth == 1 and start is not None:
                fragment = text[start:token.end()]
                start = None
    if depth or not fragment or not re.search(r"\(attr\s+[^()]*\bboard_only\b", fragment):
        raise ValueError("无法生成独立 PCB 封装选区")
    return fragment


def next_reference(board, part):
    preset = PARTS.get(part["lcsc"], {})
    prefix = designator_prefix(part) or preset.get("symbol", "U").split(":")[-1]
    refs = {f.reference_field.text.value for f in board.get_footprints()}
    return next(f"{prefix}{i}" for i in range(1, len(refs)+2) if f"{prefix}{i}" not in refs)


def fresh_fragment(template, reference):
    # Only use KiCad's own serialized, standalone footprints. Never
    # substitute arbitrary substrings inside MPNs, descriptions or other fields.
    fragment, count = re.subn(r'(?m)^(\s*\(property "Reference" )"[A-Z]+[0-9]+"',
                              lambda m: m[1] + '"' + reference + '"', template)
    if count != 1 or "(group " in fragment:
        return None
    fragment, count = re.subn(r'(?m)^(\s*\(uuid )"[a-fA-F0-9-]{36}"\)',
                              lambda m: m[1] + '"' + str(uuid.uuid4()) + '")', fragment)
    return fragment if count and count == template.count("(uuid ") else None


def native_signature(item):
    # Canonicalize only generated ID fields. Retain the relationship between
    # child and parent IDs and all geometry, text, and board-specific overrides.
    ids = {}
    def normalize(value):
        if isinstance(value, list):
            for child in value:
                normalize(child)
        elif isinstance(value, dict):
            for key, child in value.items():
                if (key in ("id", "parent") and isinstance(child, dict) and
                        set(child) == {"value"} and re.fullmatch("[0-9a-f-]{36}", str(child["value"]))):
                    child["value"] = ids.setdefault(child["value"], len(ids))
                else:
                    normalize(child)
    data = MessageToDict(item.proto)
    normalize(data)
    return json.dumps(data, sort_keys=True).encode()


def cursor_payload(board, scratch, part, name, *, converted=False, templates=None, module=None):
    if scratch.document == board.document:
        raise RuntimeError("临时板与目标板相同，已停止")
    reference = next_reference(board, part)
    item = None
    if not converted:
        item = library_draft(board, name, Vector2.from_xy_mm(0, 0))
        if templates is not None and len(item.definition.pads) <= 32:
            module = native_signature(item)
    cacheable = templates is not None and bool(module)
    if cacheable:
        key = (converted, name, json.dumps(part, sort_keys=True), hashlib.sha256(module).digest())
        if key in templates:
            fragment = fresh_fragment(templates[key], reference)
            if fragment:
                return SimpleNamespace(part=part, review="", fragment=fragment, reference=reference)
    if scratch.get_footprints():
        raise RuntimeError("无法确认临时板为空，已停止")
    if item is None:
        item = library_draft(scratch, name, Vector2.from_xy_mm(0, 0))
    if not item.definition.pads or any(p.net.name for p in item.definition.pads):
        raise ValueError("库封装缺少焊盘或携带预设网络")
    preset = PARTS.get(part["lcsc"], {})
    item.reference_field.text.value = reference
    item.value_field.text.value = (preset.get("value") if preset.get("mpn") == part["mpn"]
                                   else None) or part["mpn"] or part["lcsc"]
    item.attributes.not_in_schematic = True
    if part.get("description"):
        item.description_field.text.value = part["description"]
    set_fields(item, part)
    result, = scratch.create_items([item])
    try:
        if snapshot(result) != snapshot(item) or not result.attributes.not_in_schematic:
            raise RuntimeError("临时板回读封装或字段不一致")
        fragment = single_footprint(scratch.get_as_string())
    finally:
        scratch.remove_items([result])
    if cacheable:
        if len(templates) >= 16:
            templates.pop(next(iter(templates)))
        templates[key] = fragment
    return SimpleNamespace(part=part, review="", fragment=fragment, reference=reference)


def paste_footprint(board, window, plan, guard, trace):
    guard()
    if board.get_selection() or any(f.reference_field.text.value == plan.reference
                                    for f in board.get_footprints()):
        raise RuntimeError("PCB 选区或位号已变化，请重新选用")
    command = paste_command(window[0])
    if not command:
        raise RuntimeError("未找到唯一的 PCB 粘贴命令，已停止")
    with clipboard_turn():
        guard()
        trace.mark("verified")
        copy_selection(window[0], plan.fragment)
        guard()
        if not clipboard_matches(plan.fragment) or identity() != window:
            raise RuntimeError("剪贴板或 PCB 窗口已变化，已停止放置")
        trace.mark("clipboard")
        dispatch_paste(window, command)
    trace.finish("paste_queued")


def insert(board, part, x, y, guard):
    spec = validate(part, x, y)
    pos = Vector2.from_xy_mm(x, y)
    existing = board.get_footprints()
    if any(abs(f.position.x-pos.x) < 1000 and abs(f.position.y-pos.y) < 1000 for f in existing):
        raise ValueError("指定位置已有封装")
    prefix = spec["symbol"].split(":")[-1]
    refs = {f.reference_field.text.value for f in existing}
    reference = next(f"{prefix}{i}" for i in range(1, len(refs)+2) if f"{prefix}{i}" not in refs)
    guard()
    item = library_draft(board, spec["footprint"], pos)
    if str(item.definition.id) != spec["footprint"] or pad_map(item) != [("1", ""), ("2", "")]:
        raise ValueError("原生封装或焊盘与已验证的映射不符")
    item.reference_field.text.value = reference
    item.value_field.text.value = spec["value"]
    item.attributes.not_in_schematic = True
    set_fields(item, part)
    expected = snapshot(item)
    def verify(result):
        if len(result) != 1 or snapshot(result[0]) != expected or not result[0].attributes.not_in_schematic:
            raise RuntimeError("封装放置回读不一致")
    guard()
    return transaction(board, lambda: board.create_items([item]), verify, "LCSC 添加独立封装")[0]


def selection_key(items):
    if not all(isinstance(i, FootprintInstance) and not i.locked for i in items):
        raise ValueError("请只选择未锁定的完整封装")
    return {i.id.value: i.proto.SerializeToString(deterministic=True) for i in items}


def update(board, original, part, footprint, confirm, guard):
    if not original:
        raise ValueError("请先选择封装")
    before = selection_key(original)
    updates, preview = [], []
    for source in original:
        if str(source.definition.id) != footprint:
            raise ValueError(f"{source.reference_field.text.value} 与所选料号封装不一致，未修改任何字段")
        item = FootprintInstance(source.proto)
        changes = set_fields(item, part)
        if changes:
            preview.append(f"{item.reference_field.text.value} · {item.value_field.text.value}\n" +
                           "\n".join(changes))
            updates.append(item)
    if not updates:
        return 0
    if not confirm(preview):
        return 0
    guard()
    if selection_key(board.get_selection()) != before:
        raise RuntimeError("封装或选区已改变，已取消整批更新")
    expected = {item.id.value: snapshot(item) for item in updates}
    def verify(result):
        if len(result) != len(updates) or {i.id.value: snapshot(i) for i in result} != expected:
            raise RuntimeError("字段、焊盘网络或封装位置回读不一致，已取消整批更新")
    transaction(board, lambda: board.update_items(updates), verify, "LCSC 更新封装字段")
    return len(updates)


def unique_pads(item):
    pads = {}
    if item.locked or item.definition.net_ties:
        raise ValueError("锁定封装或带网络短接组的封装不支持自动替换")
    for pad in item.definition.pads:
        number = pad.number
        if not number.strip() or number != number.strip() or number in pads or pad.locked:
            raise ValueError(f"焊盘编号为空、重复、含首尾空格或已锁定：{number!r}")
        pads[number] = pad
    if not pads:
        raise ValueError("没有可映射的焊盘")
    return pads


def mapped_pads(source, target):
    """Validate the whole bijection before copying even a single net."""
    old, new = unique_pads(source), unique_pads(target)
    if old.keys() != new.keys():
        raise ValueError(f"焊盘编号不一致，缺少 {sorted(old.keys()-new.keys())}，新增 {sorted(new.keys()-old.keys())}")
    for number, pad in old.items():
        dest = new[number]
        if dest.net.name and dest.net.name != pad.net.name:
            raise ValueError(f"焊盘 {number} 的目标网络与原网络冲突")
        if (pad.pad_type != dest.pad_type or
                set(pad.proto.pad_stack.layers) != set(dest.proto.pad_stack.layers)):
            raise ValueError(f"焊盘 {number} 的类型或层集合发生变化")
        if pad.net.name and (pad.position.x, pad.position.y) != (dest.position.x, dest.position.y):
            raise ValueError(f"焊盘 {number} 的中心移动，无法保证网络 {pad.net.name} 的走线连接")
        if pad.net.name and (pad.proto.pad_stack.copper_layers != dest.proto.pad_stack.copper_layers
                             or pad.proto.pad_stack.drill != dest.proto.pad_stack.drill
                             or pad.proto.pad_stack.angle != dest.proto.pad_stack.angle):
            raise ValueError(f"焊盘 {number} 的铜层几何、钻孔或角度改变，请在 KiCad 中手动替换并复核走线")
    return [(old[n], new[n]) for n in sorted(old)]


def replacement(source, candidate, part):
    if (source.position.proto != candidate.position.proto or source.layer != candidate.layer
            or source.orientation.degrees != candidate.orientation.degrees):
        raise ValueError("候选封装的位置、板面或角度不一致")
    # Retain the board instance (UUID, schematic link, field layout and overrides).
    # Only exchange library geometry; never infer pad identity by iteration order.
    if source.attributes.proto.mounting_style != candidate.attributes.proto.mounting_style:
        raise ValueError("安装方式发生变化，已停止自动替换")
    descriptor = type(source.proto)()
    descriptor.CopyFrom(source.proto)
    descriptor.definition.CopyFrom(candidate.proto.definition)
    item = FootprintInstance(descriptor)
    pairs = mapped_pads(source, item)
    for old, new in pairs:
        new.proto.id.CopyFrom(old.proto.id)
        new.net = old.net
        new.proto.symbol_pin.CopyFrom(old.proto.symbol_pin)
        new.proto.sim_electrical_type = old.proto.sim_electrical_type
    if pad_map(item) != pad_map(source):
        raise ValueError("焊盘网络映射校验失败")
    for child in item.definition.items:
        parent = getattr(child.proto, "parent", None)
        if getattr(parent, "value", None) == candidate.id.value:
            parent.CopyFrom(source.id)
    # Keep existing custom fields. Avoid mixing old and new library-generator metadata.
    item.definition.items = [c for c in item.definition.items if not isinstance(c, Field)]
    for child in source.definition.items:
        if isinstance(child, Field):
            item.definition.add_item(Field(proto=child.proto))
    changes = set_fields(item, part)
    return item, changes


def replacement_state(item):
    return (item.id.value, snapshot(item), item.proto.symbol_path.SerializeToString(),
            item.attributes.not_in_schematic,
            sorted((field.name, field.text.value) for field in item.texts_and_fields
                   if isinstance(field, Field)),
            sorted((p.number, p.id.value, p.position.x, p.position.y, p.pad_type,
                    p.proto.pad_stack.SerializeToString(deterministic=True))
                   for p in item.definition.pads))


def replace_selected(board, original, part, footprint, confirm, guard, *, library=None, install=None):
    if len(original) != 1:
        raise ValueError("安全替换需要且仅允许选中一个封装")
    before = selection_key(original)
    source, = original
    if str(source.definition.id) == footprint:
        raise ValueError("封装相同，请使用字段更新")
    prefix = designator_prefix(part)
    if part["lcsc"] in PARTS:
        prefix = PARTS[part["lcsc"]]["symbol"].split(":")[-1]
    if prefix and not re.fullmatch(re.escape(prefix) + r"[0-9?]+", source.reference_field.text.value):
        raise ValueError("原位号与目标器件类别不符，已停止替换")
    guard()
    candidate = library_draft(library if library is not None else board, footprint, source.position, orientation=source.orientation,
                              layer=source.layer)
    item, changes = replacement(source, candidate, part)
    mapping = [f"{n} → {n}   {net or '无网络'}" for n, net in pad_map(source)]
    title = (f"{source.reference_field.text.value} · 保留原值 {source.value_field.text.value}\n"
             f"{source.definition.id} → {footprint}\n"
             "将替换封装并更新采购字段。请核对引脚功能，替换后运行 DRC。")
    pages = [title + "\n" + "\n".join(changes + mapping[:12])]
    pages.extend(title + "\n" + "\n".join(mapping[i:i+12]) for i in range(12, len(mapping), 12))
    if not confirm(pages):
        return False
    guard()
    if selection_key(board.get_selection()) != before:
        raise RuntimeError("封装、网络或选区已变化，已取消替换")
    if install:
        install()
        guard()
        if selection_key(board.get_selection()) != before:
            raise RuntimeError("安装期间选区或网络已变化，已停止替换")
    expected = replacement_state(item)
    def verify(result):
        if len(result) != 1 or replacement_state(result[0]) != expected:
            raise RuntimeError("替换后封装、位号、焊盘或网络回读不一致，已回滚")
    transaction(board, lambda: board.update_items([item]), verify, "LCSC 替换封装")
    return True


def pcb_session(process, data, offline, board, window, selected, guard, scratch, trace,
                wake=None, started=None):
    def take_focus():
        picker = identity()
        if picker[1] != process.pid or not owns(window):
            raise RuntimeError("选择器或 PCB 窗口已切换，已停止操作")
        check_editor(window, board, pcb=True)
        foreground(window, source=picker, trace=trace if trace.record else None)
        ctypes.windll.user32.ShowWindowAsync(ctypes.c_void_p(picker[0]), 0)
        guard()

    if selected:
        for line in selected_lines(process, window):
            request = json.loads(line.removeprefix(b"LCSC11 "))
            if request.get("action") not in ("replace", "fields"):
                raise RuntimeError("PCB 选择器版本不匹配，请更新测试入口")
            take_focus()
            return request
        return None

    def check_picker():
        if process.poll() is not None or identity()[1] != process.pid:
            raise RuntimeError("选择器已关闭或不在前台")
        guard(require_foreground=False)
        if board.get_selection():
            raise RuntimeError("PCB 选区已改变，请重新打开选择器")

    def payload(asset, approved=True):
        server = scratch.result()
        trace.mark("scratch_ready")
        name = asset.stage(server, check_picker, approved) if asset.convert else asset.fragment
        check_picker()
        try:
            result = cursor_payload(board, server.pcb_board, asset.part, name,
                                    converted=bool(asset.convert), templates=server.pcb_templates,
                                    module=asset.preview if asset.convert else None)
        except Exception:
            scratch.close()
            raise
        result.asset = asset
        trace.mark("payload_ready")
        return result

    def prepare(root, part, offline):
        asset = footprint_for(root, part, offline)
        trace.mark("matched")
        if asset.review:
            return asset
        return payload(asset, False)

    def place(request, timing):
        plan, _ = request
        if plan.asset.convert:
            if board.get_selection():
                raise RuntimeError("PCB 选区已改变，已停止放置")
            plan.asset.install(board, guard)
        timing.mark("assets_ready")
        paste_footprint(board, window, plan, guard, timing)

    if wake is not None:
        def same_mode():
            guard()
            return not board.get_selection()
        return run_picker(process, data, offline, window, board, wake, same_mode,
                          place, trace, started, pcb=True, prepare=prepare, on_approve=payload)

    try:
        result = choose_cursor(process, data, offline, trace=trace, prepare=prepare, on_approve=payload)
        if result:
            take_focus()
            trace.mark("editor_active")
            place(result, trace)
    finally:
        trace.finish("aborted")
    return None


def main():
    # Pass credentials explicitly to the original editor only. The temporary
    # KiCad server and picker must not inherit the editor's endpoint or token.
    socket, token = os.environ.pop("KICAD_API_SOCKET", ""), os.environ.pop("KICAD_API_TOKEN", "")
    if not socket or not token:
        raise RuntimeError("请从 PCB 工具栏启动，缺少编辑器连接信息")
    window = launch_window()
    started = int(os.environ.pop("LCSC_LAUNCH_NS", "0")) or time.perf_counter_ns()
    if os.environ.get("LCSC_RESIDENT") == "0":
        return run(socket, token, window, None, started)
    with activation(window, socket, token, started, "pcb") as wake:
        if wake is not None:
            run(socket, token, window, wake, started)


def run(socket, token, window, wake, started):
    test = os.environ.get("LCSC_M2_TEST")
    exe = (Path(test) if test else Path(os.getenv("LCSC_BIN_DIR", ROOT / "target/debug"))) / "lcsc-picker-ui.exe"
    data = Path(os.getenv("LCSC_DATA_DIR", ROOT / "target/catalog-full-data"))
    if not exe.is_file() or not (data / "catalog.db").is_file():
        raise RuntimeError("找不到选择器或本地全量元件库")
    with editor_connection(socket, token, window) as k:
        board = k.get_board()
        def guard(require_foreground=True):
            check_editor(window, board, pcb=True)
            active_board(k, board)
            if not owns(window) or (require_foreground and identity() != window):
                raise RuntimeError("PCB 工程或活动窗口已改变")
        guard()
        timing = Path(test) / "pcb-placement.jsonl" if test else os.getenv("LCSC_PLACEMENT_TRACE")
        with MatchWorker(data) as worker, tempfile.TemporaryDirectory(prefix="lcsc-pcb-") as tmp, ThreadPoolExecutor(1) as pool:
            selected = board.get_selection()
            selection_key(selected)
            scratch = ScratchSession(pool, tmp) if len(selected) <= 1 else None

            def session(process, root, offline):
                worker.cancelled = lambda: process.poll() is not None or not owns(window)
                trace = Trace(timing, window=window, document=board.document)
                return pcb_session(process, root, offline, board, window, selected, guard,
                                   scratch, trace, wake, started)
            try:
                while True:
                    request = pick(exe, data, board, pcb_count=len(selected), cursor=not selected,
                                   resident=session)
                    if request is not True:
                        break
                    # The toolbar was reactivated with a selection. Discard the
                    # old placement pipe before launching the edit dialog.
                    guard()
                    selected = board.get_selection()
                    selection_key(selected)
                    started = time.perf_counter_ns()
                if request:
                    worker.cancelled = lambda: not owns(window)
                    guard()
                    offline = bool(test) and os.environ.get("LCSC_PCB_ONLINE") != "1"
                    edit_selection(board, window, selected, guard, data, request, offline, scratch)
            finally:
                if scratch:
                    scratch.close()


def edit_selection(board, window, selected, guard, data, request, offline, scratch):
    part = request["part"]
    asset = footprint_for(data, part, offline)
    intended = asset.render(None)
    replacing = request["action"] == "replace"
    def confirm(rows):
        step = 1 if replacing else 4
        for start in range(0, len(rows), step):
            text = "\n\n".join(rows[start:start+step])
            count = f"第 {start+1}/{len(rows)} 页" if replacing else f"共 {len(rows)} 个封装"
            text += f"\n\n{count}。全部确认后统一写入，取消则全部不写。"
            if ctypes.windll.user32.MessageBoxW(ctypes.c_void_p(window[0]), text,
                    "LCSC · 核对封装替换" if replacing else "LCSC · 核对 PCB 字段变更", 0x124) != 6:
                return False
        return True
    guard()
    if replacing:
        options = {}
        if asset.convert:
            if len(selected) != 1:
                raise ValueError("安全替换需要且仅允许选中一个封装")
            if asset.review and not confirm([asset.review.split("\n")[0] +
                    "\n继续将使用 EasyEDA 转换预览。核对焊盘并最终确认后才写入项目库。"]):
                return
            server = scratch.result()
            intended = asset.stage(server, guard, approved=True)
            options = dict(library=server.pcb_board, install=lambda: asset.install(board, guard))
        changed = replace_selected(board, selected, part, intended, confirm, guard, **options)
        message = "已替换封装并核对焊盘网络。请运行 DRC。" if changed else "已取消替换。"
    else:
        if asset.convert and asset.state["footprint"]["status"] != "jlc_fallback":
            raise ValueError("未核实当前封装，无法仅更新字段")
        changed = update(board, selected, part, intended, confirm, guard)
        message = f"已更新 {changed} 个封装的字段。" if changed else "未写入变更。"
    ctypes.windll.user32.MessageBoxW(ctypes.c_void_p(window[0]), message, "LCSC · PCB", 0x40)


if __name__ == "__main__":
    from lifecycle import entry
    entry(main)
