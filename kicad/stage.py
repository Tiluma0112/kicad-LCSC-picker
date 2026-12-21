"""Prepare a local development plugin without writing KiCad settings."""
import json
from pathlib import Path
import shutil
import struct
import sys
import zlib


HERE = Path(__file__).resolve().parent


def icon():
    def chunk(name, data):
        return struct.pack(">I", len(data)) + name + data + struct.pack(">I", zlib.crc32(name+data))

    def pixel(x, y):
        if (6 <= x <= 17 and 6 <= y <= 17):
            return b"\x20\x5a\xd4\xff" if (9 <= x <= 14 and 9 <= y <= 14) else b"\xff"*4
        if (min(x, 23-x) in range(2, 6) and y in (7, 8, 11, 12, 15, 16)
                or min(y, 23-y) in range(2, 6) and x in (7, 8, 11, 12, 15, 16)):
            return b"\xff\xcd\x60\xff"
        return b"\x20\x5a\xd4\xff"

    raw = b"".join(b"\0"+b"".join(pixel(x,y) for x in range(24)) for y in range(24))
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB",24,24,8,6,0,0,0))
            + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b""))


def launchers(out, here, paths, settings):
    flags = ["-B", "-S"] if settings else []
    for launcher, script in (("launch.py", "host.py"), ("pcb_launch.py", "pcb_host.py")):
        (out / launcher).write_text(f"""import time
started = time.perf_counter_ns()
import ctypes, json, os, subprocess, sys
env = os.environ.copy()
env.update({settings!r})
if {bool(settings)!r}:
    env.pop("LCSC_M2_TEST", None)
if os.name == "nt":
    sys.path.insert(0, {str(here)!r})
    try:
        from resident import foreground_identity, wake_existing
        window = foreground_identity()
        env["LCSC_LAUNCH_WINDOW"] = json.dumps(window)
        if env.get("LCSC_RESIDENT") != "0" and wake_existing(
                env["KICAD_API_SOCKET"], env["KICAD_API_TOKEN"], started, window,
                {"pcb" if script == "pcb_host.py" else "schematic"!r}):
            sys.exit(0)
    except (ImportError, KeyError, OSError, RuntimeError):
        pass
    finally:
        sys.path.pop(0)
env["LCSC_LAUNCH_NS"] = str(started)
env.pop("VIRTUAL_ENV", None)
env.pop("PYTHONHOME", None)
env["PYTHONPATH"] = os.pathsep.join({paths!r})
# Release the toolbar action while the session owns its private picker pipe.
host = subprocess.Popen({[sys.executable, *flags, str(here / script)]!r}, env=env,
                 stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                 creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
if os.name == "nt":
    ctypes.windll.user32.AllowSetForegroundWindow(host.pid)
""", encoding="utf-8")


if __name__ == "__main__":
    from kipy.schematic import Schematic
    if not hasattr(Schematic, "place_symbol_from_library"):
        raise RuntimeError("Requires KiCad 11 schematic bindings")
    manifest = HERE / "plugin.json"
    out = HERE.parent / "target/plugins" / json.loads(manifest.read_text())["identifier"]
    out.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(manifest, out / manifest.name)
    (out / "picker.png").write_bytes(icon())
    # The KiCad-managed interpreter may have a different ABI. Delegate to
    # this exact interpreter, with the same tested development bindings.
    import kipy, pynng
    paths = [str(Path(m.__file__).resolve().parents[1]) for m in (kipy, pynng)]
    launchers(out, HERE, paths, {})
    print(out)
