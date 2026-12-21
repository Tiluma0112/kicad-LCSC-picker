"""Local KiCad 11 Windows installer. Run with the tested CPython 3.14 x64."""
import argparse
from contextlib import closing, contextmanager
import ctypes
import hashlib
import json
import msvcrt
import os
from pathlib import Path
import re
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
import uuid

from stage import icon, launchers

HERE = Path(__file__).resolve().parent
TARGET = HERE.parent / "target"
IDENTIFIER = "com.lcscpicker.kicad11"
MODULES = ("assets cursor editor_session host lifecycle match_worker pcb_host "
           "placement resident shortcut symbols").split()
LOADER = """from pathlib import Path
import json, runpy, re
root = Path(__file__).resolve().parent
version = json.loads((root / "active.json").read_text(encoding="utf-8"))["current"]
if not re.fullmatch("[0-9a-f]{32}", version):
    raise RuntimeError("Invalid LCSC Picker version pointer")
runpy.run_path(str(root / "versions" / version / Path(__file__).name), run_name="__main__")
"""


def plugins_dir():
    home = os.getenv("KICAD_DOCUMENTS_HOME")
    if not home:
        buf = ctypes.create_unicode_buffer(32768)
        if ctypes.windll.shell32.SHGetFolderPathW(None, 5, None, 0, buf):
            raise RuntimeError("找不到用户文档目录，请指定 --plugins")
        home = buf.value
    return Path(home) / "KiCad/11.0/plugins"


@contextmanager
def lock(parent):
    parent.mkdir(parents=True, exist_ok=True)
    with (parent / ".lcsc-install.lock").open("a+b") as f:
        f.seek(0)
        msvcrt.locking(f.fileno(), msvcrt.LK_NBLCK, 1)
        try:
            yield
        finally:
            f.seek(0)
            msvcrt.locking(f.fileno(), msvcrt.LK_UNLCK, 1)


def write_json(path, obj):
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False, mode="w", encoding="utf-8") as f:
        json.dump(obj, f, indent=2)
        f.flush()
        os.fsync(f.fileno())
    publish(Path(f.name), path, replace=True)


def publish(source, target, *, replace=False):
    # Windows may retain an executable image briefly after --help returns.
    # Retry only sharing/access errors on this exact, already verified move.
    for delay in (0, .05, .1, .2, .4, .8, 1.6):
        time.sleep(delay)
        try:
            (source.replace if replace else source.rename)(target)
            return
        except PermissionError as exc:
            if getattr(exc, "winerror", None) not in (5, 32) or delay == 1.6:
                raise


def digest(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def inventory(root):
    return {p.relative_to(root).as_posix(): digest(p) for p in root.rglob("*")
            if p.is_file() and p != root / "inventory.json" and "__pycache__" not in p.parts}


def version_dir(root, key):
    if not isinstance(key, str) or not re.fullmatch("[0-9a-f]{32}", key):
        raise ValueError("版本指针不可用")
    path = root / "versions" / key
    if path.resolve() != path:
        raise ValueError("版本目录是链接，停止操作")
    return path


def validate_data(data):
    with closing(sqlite3.connect((data / "catalog.db").as_uri() + "?mode=ro", uri=True)) as db:
        if not db.execute("SELECT [LCSC Part] FROM parts LIMIT 1").fetchone():
            raise ValueError("元件目录为空")
    index = data / "kicad-index.json"
    if not index.is_file() or not index.stat().st_size:
        raise ValueError("找不到 KiCad 元件索引")


def initialize(data, source):
    if data.exists():
        validate_data(data)
        return
    validate_data(source)
    data.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=data.parent) as tmp:
        stage = Path(tmp) / "data"
        stage.mkdir()
        for name in ("catalog.db", "cache.db"):
            if (source / name).is_file():
                src = sqlite3.connect((source / name).as_uri() + "?mode=ro", uri=True)
                dst = sqlite3.connect(stage / name)
                try:
                    src.backup(dst)
                finally:
                    dst.close()
                    src.close()
        for name in ("kicad-index.json", "kicad-index.bin", "picker-hotkey.txt"):
            if (source / name).is_file():
                shutil.copy2(source / name, stage)
        validate_data(stage)
        stage.rename(data)


def verify(folder):
    manifest = json.loads((folder / "inventory.json").read_text())
    if inventory(folder) != manifest["files"]:
        raise ValueError("版本文件校验失败，未切换版本")
    cfg = manifest["config"]
    validate_data(Path(cfg["LCSC_DATA_DIR"]))
    env = os.environ.copy()
    env.update(cfg)
    env["LCSC_BIN_DIR"] = str(folder / "bin")
    for key in ("KICAD_API_SOCKET", "KICAD_API_TOKEN", "PYTHONHOME"):
        env.pop(key, None)
    env["PYTHONPATH"] = str(folder / "deps")
    subprocess.run([manifest["python"], "-B", "-S", "-c",
                    "import wx, host, pcb_host, assets, lifecycle, kipy.schematic as s;"
                    "assert hasattr(s.Schematic,'place_symbol_from_library');"
                    "assert wx.VERSION[:3] == (4,2,5);assert assets.CLI.is_file()"],
                   cwd=folder, env=env, check=True, timeout=25)
    for exe in (folder / "bin/lcsc-picker.exe", folder / "bin/lcsc-picker-ui.exe"):
        subprocess.run([exe, "--help"], env=env, check=True, capture_output=True, timeout=15,
                       creationflags=subprocess.CREATE_NO_WINDOW)
    version = subprocess.check_output([cfg["LCSC_KICAD_CLI"], "version"], env=env,
                                      stderr=subprocess.PIPE, text=True, timeout=15)
    if not version.strip().startswith("11."):
        raise ValueError("需要 KiCad 11 的 kicad-cli.exe")
    return manifest


def payload(folder):
    folder.mkdir(parents=True)
    (folder / "bin").mkdir()
    for name in ("lcsc-picker.exe", "lcsc-picker-ui.exe"):
        shutil.copy2(TARGET / "release" / name, folder / "bin")
    for name in MODULES:
        shutil.copy2(HERE / (name + ".py"), folder)
    shutil.copytree(HERE / "templates", folder / "templates")
    shutil.copy2(HERE / "requirements.txt", folder)
    deps = folder / "deps"
    ignore = shutil.ignore_patterns("__pycache__", "*.pyc", "bin", "kipy", "kicad_python-*")
    for src in (TARGET / "kicad-deps", TARGET / "tmp/m2-wx"):
        shutil.copytree(src, deps, dirs_exist_ok=True, ignore=ignore)
    bindings = TARGET / "tmp/kicad-python-src"
    shutil.copytree(bindings / "kipy", deps / "kipy", ignore=shutil.ignore_patterns("__pycache__"))
    shutil.copy2(bindings / "LICENSE", deps / "kipy/LICENSE")
    shutil.copy2(HERE.parent / "crates/ui/assets/fonts/LICENSE-NotoSansCJK.txt", folder)


def package(output):
    output.parent.mkdir(exist_ok=True, parents=True)
    with tempfile.TemporaryDirectory(dir=output.parent) as tmp:
        stage = Path(tmp) / "kit"
        stage.mkdir()
        for name in ("stage.py", "install.py", "plugin.json", "INSTALL.md", "USAGE.md", "start-isolated.ps1"):
            shutil.copy2(HERE / name, stage)
        payload(stage / "payload")
        write_json(stage / "inventory.json", inventory(stage))
        archive = shutil.make_archive(str(Path(tmp) / "release"), "zip", stage)
        os.replace(archive, output)
    print(output, digest(output))


def build(folder, final, data, cli):
    if (HERE / "inventory.json").is_file():
        files = json.loads((HERE / "inventory.json").read_text())
        actual = inventory(HERE / "payload")
        if {"payload/" + k: v for k, v in actual.items()} != {
                k: v for k, v in files.items() if k.startswith("payload/")}:
            raise ValueError("离线安装包文件损坏")
        for name in ("stage.py", "install.py", "plugin.json"):
            if files[name] != digest(HERE / name):
                raise ValueError("安装入口校验失败")
        shutil.copytree(HERE / "payload", folder)
    else:
        payload(folder)
    settings = dict(LCSC_WX_ANCHOR="1", LCSC_KICAD_CLI=str(cli), LCSC_BIN_DIR=str(final / "bin"),
                    LCSC_DATA_DIR=str(data), LCSC_LOG_DIR=str(data / "logs"))
    launchers(folder, final, [str(final / "deps")], settings)
    write_json(folder / "inventory.json", dict(files=inventory(folder), config=settings,
                                               python=sys.executable))


def bootstrap(root):
    plugin = json.loads((HERE / "plugin.json").read_text())
    plugin.update(identifier=IDENTIFIER, description="LCSC Picker for KiCad 11")
    write_json(root / "plugin.json", plugin)
    (root / "picker.png").write_bytes(icon())
    for action in plugin["actions"]:
        (root / action["entrypoint"]).write_text(LOADER, encoding="utf-8")


def manage(action, root, data, source, cli):
    with lock(root.parent):
        if root.is_symlink() or root.is_junction():
            raise ValueError("插件目录不能是链接")
        new = not root.exists()
        if new and action != "install":
            raise ValueError("尚未安装")
        state = {}
        if not new:
            if json.loads((root / "plugin.json").read_text()).get("identifier") != IDENTIFIER:
                raise ValueError("已有目录不属于本插件")
            for name in ("launch.py", "pcb_launch.py"):
                if (root / name).read_text(encoding="utf-8") != LOADER:
                    raise ValueError("入口文件发生变化，请核对后再升级")
            state = json.loads((root / "active.json").read_text())
            current = version_dir(root, state["current"])
            if action == "verify":
                verify(current)
                return state
            if action == "rollback":
                previous = version_dir(root, state.get("previous"))
                previous_manifest = verify(previous)
                state["cli"] = previous_manifest["config"]["LCSC_KICAD_CLI"]
                state["current"], state["previous"] = previous.name, current.name
                write_json(root / "active.json", state)
                return state
            if action != "upgrade":
                raise ValueError("已经安装，请使用 upgrade")
            data = Path(state["data"])
            cli = cli or Path(state["cli"])
        initialize(data, source)
        (data / "logs").mkdir(exist_ok=True)
        key = uuid.uuid4().hex
        cli = cli or Path("F:/KiCad11.0/11.0/bin/kicad-cli.exe")
        final = version_dir(root, key)
        with tempfile.TemporaryDirectory(dir=root.parent) as tmp:
            stage = Path(tmp) / "plugin" if new else root
            folder = Path(tmp) / "version"
            build(folder, final, data, cli)
            verify(folder)
            dest = stage / "versions" / key
            dest.parent.mkdir(parents=True, exist_ok=True)
            publish(folder, dest)
            if new:
                bootstrap(stage)
            state = dict(current=key, previous=state.get("current"), data=str(data), cli=str(cli))
            write_json(stage / "active.json", state)
            if new:
                publish(stage, root)
        return state


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("action", choices=["install", "upgrade", "verify", "rollback", "package"])
    parser.add_argument("--output", type=Path, default=TARGET / "dist/LCSC-Picker-KiCad11-win64.zip")
    parser.add_argument("--plugins", type=Path)
    parser.add_argument("--data", type=Path, default=Path(os.environ["LOCALAPPDATA"]) / "LCSC-Picker/data")
    parser.add_argument("--source", type=Path, default=TARGET / "catalog-full-data")
    parser.add_argument("--cli", type=Path)
    args = parser.parse_args()
    if sys.version_info[:2] != (3, 14) or sys.maxsize <= 2**32:
        parser.error("需要 Windows x64 CPython 3.14")
    if args.action == "package":
        package(args.output.resolve())
        sys.exit()
    location = (args.plugins or plugins_dir()).resolve() / IDENTIFIER
    print(location)
    print(json.dumps(manage(args.action, location, args.data.resolve(), args.source.resolve(),
                            args.cli.resolve() if args.cli else None), ensure_ascii=False, indent=2))
