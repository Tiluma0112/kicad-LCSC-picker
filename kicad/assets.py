"""Resolve a toolbar selection with the same CLI and native-first policy as M1."""
from dataclasses import dataclass, field
import json
import hashlib
import os
from pathlib import Path
import re
import sqlite3
import subprocess
import tempfile
import uuid

from placement import PARTS, native_spec
from symbols import selection_from_library
from match_worker import active_worker

CLI = Path(os.getenv("LCSC_BIN_DIR", Path(__file__).resolve().parents[1] / "target/debug")) / "lcsc-picker.exe"
KINDS = ("footprint", "symbol")  # The symbol must see the final footprint reference.
LABELS = {"symbol": "符号", "footprint": "封装"}
# Must match RESOLUTION_STATE_VERSION in crates/cli/src/main.rs.  A saved
# resolution from an older ranking (for example one polluted by a
# Simulation_SPICE tie) is recomputed instead of being reused forever.
RESOLUTION_STATE_VERSION = 3

# First-level catalog categories (as published by the full catalog) mapped to
# the KiCad reference prefix.  The designator is matching evidence: omitting
# it made native Device:L/Crystal/Q_PNP_BEC candidates lose their designator
# points and pushed an ordinary part into a wrong LCEDA conversion.
CATEGORY_DESIGNATORS = {
    "Resistors": "R",
    "Capacitors": "C",
    "Inductors, Coils, Chokes": "L",
    "Diodes": "D",
    "Transistors/Thyristors": "Q",
    "Crystals, Oscillators, Resonators": "Y",
    "Connectors": "J",
    "Terminal": "J",
    "Amplifiers/Comparators": "U",
    "Interface": "U",
    "Logic": "U",
    "Memory": "U",
    "Data Acquisition": "U",
    "Clock/Timing": "U",
    "Power Management (PMIC)": "U",
    "Optoisolators": "U",
    "Sensors": "U",
    "RF and Wireless": "U",
    "Audio Products / Vibration Motors": "U",
    "Embedded Processors & Controllers": "U",
    "Motor Driver ICs": "U",
    "LED Drivers": "U",
    "Optoelectronics": "D",
    "Switches": "SW",
    "Relays": "K",
}


def designator_prefix(part):
    """KiCad reference prefix inferred from the catalog category, if known."""
    return CATEGORY_DESIGNATORS.get(str(part.get("first_category") or "").strip(), "")


def run_cli(data, offline, *args):
    cmd = [CLI, "--data-dir", data]
    if offline:
        cmd.append("--offline")
    # Nothing besides the toolbar host needs KiCad's session credentials.
    env = {k: v for k, v in os.environ.items() if k not in ("KICAD_API_TOKEN", "KICAD_API_SOCKET")}
    worker = active_worker.get()
    if worker and worker.data == data and args and args[0] == "match":
        return worker.match(CLI, env, offline, args)
    result = subprocess.run([*cmd, *args], env=env, capture_output=True, timeout=90,
                            encoding="utf-8", errors="replace",
                            creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
    if result.returncode:
        raise RuntimeError(result.stderr.strip()[-900:] or "原生匹配或转换失败")
    return result.stdout


def bindings(data, code):
    db = data / "cache.db"
    if not db.exists():
        return {}
    conn = sqlite3.connect(db.resolve().as_uri() + "?mode=ro", uri=True)
    try:
        rows = conn.execute("SELECT asset_kind,library,asset_name FROM mappings WHERE lcsc=?", (code,))
        return {kind: f"{lib}:{name}" for kind, lib, name in rows if kind in KINDS}
    finally:
        conn.close()


def ref(candidate):
    return candidate["library"] + ":" + candidate["asset_name"]


def package_hint(part):
    """The catalog package value that the native matcher ranks with.

    Placeholder values such as "-" carry no identity, so they must not
    invalidate a cached resolution either.
    """
    hint = str(part.get("package") or "").strip()
    return "" if hint in ("", "-") else hint.lower()


def cached_state(state, part, index, docs, stamp, mapped):
    """Whether a saved resolution may be reused for this part and inputs.

    A different catalog package hint changes the native candidate ranking, so
    an older verdict must not be resurrected: a part first matched without a
    hint (falling back to an EasyEDA footprint name such as ``C0603``) would
    otherwise keep a ``pending_user`` review forever even though a fresh match
    with ``0603`` matches a native device directly.
    """
    if state.get("lcsc") != part["lcsc"] or not state.get("index_loaded"):
        return False
    if state.get("resolver_version") != RESOLUTION_STATE_VERSION:
        return False
    hint = package_hint(part)
    if hint and str(state.get("package_hint") or "").strip().lower() != hint:
        return False
    if any(path.stat().st_mtime_ns > stamp for path in [index, *docs.values()]):
        return False
    for kind in KINDS:
        block = state[kind]
        selected = block.get("selected")
        # A matched verdict without a usable selection cannot be placed and
        # must be recalculated.  Review/missing verdicts are reusable as-is.
        if block["status"] in ("kicad_matched", "user_bound") and not selected:
            return False
        if block["status"] == "user_bound":
            if not (selected and mapped.get(kind) == ref(selected)):
                return False
        elif kind in mapped or not state.get(kind + "_checked"):
            return False
        if selected:
            source = selected.get("source_path")
            if (not source or not Path(source).is_file()
                    or Path(source).stat().st_mtime_ns > stamp):
                return False
    return True


def resolve(data, part, offline):
    code = part["lcsc"]
    if not re.fullmatch(r"C[0-9]+", code):
        raise ValueError("无效 LCSC 编号")
    state_path = data / "resolutions" / (code + ".json")
    index = data / "kicad-index.json"
    inputs = data / "targets" / code
    docs = {kind: inputs / (kind + ".json") for kind in KINDS}
    docs = {kind: path for kind, path in docs.items() if path.is_file()}
    mapped = bindings(data, code)
    if not mapped and not state_path.exists() and not docs and code in PARTS:
        native_spec(part)
        return None
    if not index.is_file():
        raise ValueError("缺少 KiCad 原生库索引，请先用 index-kicad 建立索引。")
    if state_path.exists():
        state = json.loads(state_path.read_text(encoding="utf-8"))
        stamp = state_path.stat().st_mtime_ns
        if cached_state(state, part, index, docs, stamp, mapped):
            return state
    prefix = designator_prefix(part)
    args = ["match", code, "--json", f"--package-hint={part['package']}"]
    if prefix:
        args.append(f"--designator={prefix}")
    for flag, key in (
        ("--category", "first_category"),
        ("--subcategory", "second_category"),
        ("--mpn", "mpn"),
        ("--description", "description"),
    ):
        val = str(part.get(key) or "").strip()
        if val:
            args.append(f"{flag}={val}")
    for kind, path in docs.items():
        args.extend(["--" + kind + "-doc", path])
    state = json.loads(run_cli(data, offline or len(mapped) == 2, *args))
    for kind, wanted in mapped.items():
        if state[kind]["status"] != "user_bound" or ref(state[kind]["selected"]) != wanted:
            raise ValueError(f"已绑定的 {wanted} 不在索引中，请更新索引或重新绑定。")
    return state


def table_change(project, kind):
    symbol = kind == "symbol"
    filename = "sym-lib-table" if symbol else "fp-lib-table"
    path = project / filename
    if path.is_symlink():
        raise ValueError("项目库表是链接，已停止自动修改")
    header = filename.replace("-", "_")
    uri = "${KIPRJMOD}/lcsc-picker/" + ("symbols/lcsc-picker.kicad_sym" if symbol
                                        else "footprints/lcsc-picker.pretty")
    before = path.read_bytes() if path.exists() else None
    text = before.decode("utf-8-sig") if before is not None else f"({header}\n  (version 7)\n)\n"
    if not text.strip().startswith("(" + header) or not text.rstrip().endswith(")"):
        raise ValueError(f"无法安全解析 {filename}")
    rows = re.split(r'(?=\(lib\s)', text)
    for row in rows:
        if re.search(r'\(name\s+"?lcsc-picker"?\s*\)', row):
            if (f'(uri "{uri}")' not in row or "(disabled" in row or
                    not re.search(r'\(type\s+"?KiCad"?\)', row)):
                raise ValueError(f"{filename} 已存在不同或禁用的 lcsc-picker 库，已停止")
            return None
    entry = f'  (lib (name "lcsc-picker")(type "KiCad")(uri "{uri}")(options "")(descr ""))'
    after = (text.rstrip()[:-1].rstrip() + "\n" + entry + "\n)\n").encode()
    return path, before, after


def install_table(change):
    if not change:
        return
    path, before, after = change
    if (path.read_bytes() if path.exists() else None) != before:
        raise RuntimeError(f"{path.name} 在准备期间发生变化，已停止写入")
    if before is not None:
        backup = path.parent / "lcsc-picker/backups" / uuid.uuid4().hex
        backup.mkdir(parents=True)
        (backup / path.name).write_bytes(before)
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as stream:
        stream.write(after)
    tmp = Path(stream.name)
    try:
        os.replace(tmp, path)
    finally:
        tmp.unlink(missing_ok=True)


def install_stamp(project, code, kinds, state, part):
    """Reuse only files from our own successful install in this project/session."""
    root = project / "lcsc-picker"
    paths = [root / "metadata" / f"{code}.{kind}.json" for kind in kinds]
    if "symbol" in kinds:
        paths.extend([root / "symbols/lcsc-picker.kicad_sym",
                      root / "metadata/symbol-fragments" / f"LCSC_{code}.kicad_sym"])
    if "footprint" in kinds:
        paths.append(root / "footprints/lcsc-picker.pretty" / f"LCSC_{code}.kicad_mod")
    try:
        hashes = []
        for path in paths:
            if not path.resolve(strict=True).is_relative_to(root.resolve()):
                return None
            hashes.append(hashlib.sha256(path.read_bytes()).digest())
        return (json.dumps([state, part], sort_keys=True), hashes)
    except OSError:
        return None


def passive_value(part):
    """Extract human-readable R/C/L value from catalog description or MPN."""
    category = str(part.get("first_category") or "").strip().lower()
    desc = str(part.get("description") or "")
    mpn = str(part.get("mpn") or "").strip().upper()
    if "resistor" in category or "电阻" in category:
        m = re.search(r'(?<!\d)(\d+(?:\.\d+)?\s*[kKmMµu]?[Ωω]|(?:\d+(?:\.\d+)?\s*[kKmM]R\d*)|(?:\d+R\d+))', desc)
        if m:
            return m.group(1).replace(" ", "").replace("ω", "Ω")
        # Fallback: standard 4-digit SMD resistor code inside MPN (e.g. 0805W8F1002T5E -> 10kΩ)
        m = re.search(r'[A-Z](\d{3})(\d)[A-Z]', mpn)
        if m:
            digits, mult = int(m.group(1)), int(m.group(2))
            if digits > 0 and mult <= 6:
                ohms = digits * (10 ** mult)
                if ohms >= 1_000_000:
                    val = ohms / 1_000_000
                    return f"{val:g}MΩ"
                if ohms >= 1_000:
                    val = ohms / 1_000
                    return f"{val:g}kΩ"
                return f"{ohms:g}Ω"
    elif "capacitor" in category or "电容" in category:
        m = re.search(r'(?<!\d)(\d+(?:\.\d+)?\s*[pPnNuUµμm]?F)\b', desc)
        if m:
            return m.group(1).replace(" ", "").replace("μ", "u").replace("µ", "u")
    elif "inductor" in category or "电感" in category:
        m = re.search(r'(?<!\d)(\d+(?:\.\d+)?\s*[nNuUµμm]?H)\b', desc)
        if m:
            return m.group(1).replace(" ", "").replace("μ", "u").replace("µ", "u")
    return None


@dataclass
class Plan:
    data: Path
    part: dict
    state: dict | None
    offline: bool
    convert: list = field(default_factory=list)
    review: str = ""
    fragment: str | None = None

    def render(self, project):
        if self.state is None:
            from cursor import selection
            return selection(self.part)
        code = self.part["lcsc"]
        refs = {kind: (f"lcsc-picker:LCSC_{code}" if kind in self.convert
                       else ref(self.state[kind]["selected"])) for kind in KINDS}
        if "symbol" in self.convert:
            source = project / "lcsc-picker/metadata/symbol-fragments" / f"LCSC_{code}.kicad_sym"
        else:
            source = Path(self.state["symbol"]["selected"]["source_path"])
        preset = PARTS.get(code, {})
        value = preset.get("value") if preset.get("mpn") == self.part["mpn"] else None
        if not value:
            value = passive_value(self.part)
        return selection_from_library(self.part, refs["symbol"], refs["footprint"], source, value)

    def finish(self, project, guard, approved=False):
        if self.review and not approved:
            raise ValueError("尚未确认原生候选")
        if not self.convert:
            return self.fragment
        if not project.is_absolute() or not project.is_dir() or (project / "lcsc-picker").is_symlink():
            raise ValueError("无法确认项目资产目录")
        code = self.part["lcsc"]
        changes = {kind: table_change(project, kind) for kind in self.convert}
        selected = self.state
        worker = active_worker.get()
        key = (project.resolve(), code, tuple(self.convert))
        path = self.data / "resolutions" / f"{code}.json"
        if worker and worker.data == self.data and key in worker.installs and not any(changes.values()):
            guard()
            if json.loads(path.read_text(encoding="utf-8")) != selected:
                raise RuntimeError("绑定或匹配结果已变化，请重新选用")
            if worker.installs[key] == install_stamp(project, code, self.convert, selected, self.part):
                return self.render(project)
        for kind in self.convert:
            guard()
            if json.loads(path.read_text(encoding="utf-8")) != selected:
                raise RuntimeError("绑定或匹配结果已变化，请重新选用")
            args = ["fallback", code, "--kind", kind, "--project-dir", project]
            if selected[kind]["status"] == "pending_user":
                args.append("--decline-native")
            # Reuse the cached source document and the CLI's atomic, backed-up installer.
            run_cli(self.data, self.offline, *args)
            selected = json.loads(path.read_text(encoding="utf-8"))
            if selected[kind]["status"] != "jlc_fallback":
                raise RuntimeError("转换未完成")
        self.state = selected
        result = self.render(project)
        guard()
        for change in changes.values():
            install_table(change)
        if worker and worker.data == self.data:
            stamp = install_stamp(project, code, self.convert, selected, self.part)
            if stamp is not None:
                if len(worker.installs) >= 64:
                    worker.installs.pop(next(iter(worker.installs)))
                worker.installs[key] = stamp
        return result


def prepare(data, part, offline=False, *, kinds=KINDS, plan_type=Plan):
    state = resolve(data, part, offline)
    plan = plan_type(data, part, state, offline)
    questions = []
    if state:
        for kind in kinds:
            block = state[kind]
            status = block["status"]
            candidate = block.get("selected")
            if status in ("kicad_matched", "user_bound"):
                if (not candidate or block["requires_confirmation"] or
                        not Path(candidate.get("source_path") or "").is_file()):
                    raise ValueError(f"{LABELS[kind]}原生文件不可用，请刷新索引或重新绑定")
                if status == "kicad_matched" and (candidate["confidence"] != "high" or
                        candidate["score"] < .85 or candidate["hard_conflicts"]):
                    raise ValueError("原生候选不满足自动放置条件")
                continue
            if not state[kind + "_checked"] or not state.get(kind + "_doc_uuid"):
                raise ValueError(f"{LABELS[kind]}缺少 EasyEDA 目标文档。请检查网络、提供目标文档或绑定原生资产。")
            if status == "pending_user":
                names = "、".join(ref(c) for c in block["candidates"][:3])
                questions.append(f"{LABELS[kind]}需人工判断 · {names}")
            elif status != "jlc_fallback" and not (
                    status == "missing" and not block["candidates"] and not block["requires_confirmation"]):
                raise ValueError("匹配状态不允许自动转换")
            plan.convert.append(kind)
    if questions:
        plan.review = "\n".join(questions) + "\n取消后可手动绑定。继续将转换未确认的资产并登记到当前项目库。"
    if not plan.convert:
        plan.fragment = plan.render(None)
    return plan
