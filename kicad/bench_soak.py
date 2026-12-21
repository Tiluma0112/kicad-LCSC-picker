"""Simultaneous no-desktop KiCad 11 endurance run on two disposable documents."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
import json
import math
from pathlib import Path
import statistics
import tempfile
import time
import uuid

from kipy.kicad import LibraryType
from assets import prepare
from editor_session import editor_connection, verify_peer
from match_worker import MatchWorker
from pcb_host import cursor_payload, fields, insert, open_scratch
from placement import PARTS, place
from smoke import connect


def stats(values):
    rows = sorted(values)
    return dict(n=len(rows), p50=round(statistics.median(rows), 2),
                p95=round(rows[math.ceil(.95 * len(rows))-1], 2), max=round(rows[-1], 2))


def run(kind, count, cli, cache=True):
    pcb = kind == "pcb"
    lib = LibraryType.LT_FOOTPRINT if pcb else LibraryType.LT_SYMBOL
    with tempfile.TemporaryDirectory(prefix="lcsc-soak-") as tmp:
        root = Path(tmp)
        path = root / ("Soak.kicad_pcb" if pcb else "Soak.kicad_sch")
        path.write_text('(kicad_pcb (version 20241229)(generator "pcbnew"))' if pcb else
                        f'(kicad_sch (version 20261130)(generator "eeschema")(uuid "{uuid.uuid4()}")'
                        '(paper "A0")(lib_symbols)(sheet_instances(path "/"(page "1"))))')
        data = root / "data"
        data.mkdir()
        payload, commits, ids = [], [], set()
        with ExitStack() as stack:
            server = stack.enter_context(connect(cli, path))
            server.get_version()
            k = stack.enter_context(editor_connection(server._client._socket_path,
                                    server._client._kicad_token, (0, server._server._process.pid)))
            stack.enter_context(MatchWorker(data))
            k.load_all_libraries(lib)
            if pcb:
                scratch = root / "scratch"
                scratch.mkdir()
                carrier = stack.enter_context(open_scratch(scratch)).pcb_board
                doc = k.get_board()
            else:
                sch = k.get_schematic()
                doc = sch.for_sheet(next(sch.iter_sheets()))
            k.wait_for_libraries(lib, timeout_s=60000)
            templates = {} if cache else None
            started = time.monotonic()
            for i in range(count):
                code = ("C25804", "C14663")[i % 2]
                spec = PARTS[code]
                part = dict(lcsc=code, mpn=spec["mpn"], package="0603", description="M2 soak",
                            manufacturer=kind, datasheet="https://example.invalid", library_type="basic")
                x, y = 15 + (i % 25) * 10, 15 + (i // 25) * 12
                start = time.monotonic()
                verify_peer(k)
                plan = (cursor_payload(doc, carrier, part, spec["footprint"], templates=templates) if pcb
                        else prepare(data, part, True))
                if not plan.fragment:
                    raise RuntimeError("missing clipboard payload")
                middle = time.monotonic()
                if pcb:
                    item = insert(doc, part, x, y, lambda: verify_peer(k))
                    if item.reference_field.text.value != plan.reference:
                        raise RuntimeError("reference mismatch")
                else:
                    item = place(doc, part, x, y, test_reference=spec["symbol"].split(":")[1]+str(i+1))
                end = time.monotonic()
                if item.id.value in ids:
                    raise RuntimeError("duplicate UUID")
                ids.add(item.id.value)
                payload.append((middle-start)*1000)
                commits.append((end-middle)*1000)
                if (i+1) % 50 == 0 or i+1 == count:
                    print(json.dumps(dict(kind=kind, completed=i+1, elapsed_s=round(end-started, 2),
                                          prepare_ms=stats(payload[-50:]), commit_ms=stats(commits[-50:]))),
                          flush=True)
            doc.save()
        with connect(cli, path) as reopened:
            items = (reopened.get_board().get_footprints() if pcb else reopened.get_schematic().get_symbols())
            if len(items) != count or {item.id.value for item in items} != ids:
                raise RuntimeError("saved IDs or count mismatch")
            for item in items:
                props = fields(item) if pcb else {f.name: f for f in item.user_fields}
                if (props["Manufacturer"].text.value != kind or
                        PARTS[props["LCSC"].text.value]["mpn"] != props["MPN"].text.value):
                    raise RuntimeError("saved metadata mismatch")
        return dict(kind=kind, reopened=len(items), elapsed_s=round(end-started, 2),
                    prepare_ms=stats(payload), commit_ms=stats(commits))


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--count", type=int, default=500)
    parser.add_argument("--no-template-cache", action="store_true")
    parser.add_argument("--cli", default="F:/KiCad11.0/11.0/bin/kicad-cli.exe")
    args = parser.parse_args()
    if args.count < 1:
        parser.error("positive count required")
    with ThreadPoolExecutor(2) as pool:
        runs = [pool.submit(run, kind, args.count, args.cli, not args.no_template_cache)
                for kind in ("sch", "pcb")]
        for result in runs:
            print(json.dumps(result.result()), flush=True)
