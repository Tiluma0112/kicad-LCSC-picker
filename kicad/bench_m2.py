"""Opt-in M2 benchmark on the real full catalog and full KiCad library index.

Measures, in one run:
  1. Cold online native match phase timings (CLI + live EasyEDA docs when uncached).
  2. Warm local native match timings (full 130 MB index load + ranking, cached docs).
  3. EasyEDA fallback conversion / project installation timings.
  4. Continuous headless KiCad placement across native and converted assets,
     followed by save, reopen and field verification.

This uses disposable work directories and never edits the user's KiCad
configuration or user library tables. It requires the generated full index
(`target/catalog-full-data/kicad-index.json`) and local kicad-python checkout.
"""
from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import time
import uuid

from kipy import KiCad

import assets
import placement
from smoke import connect

ROOT = Path(__file__).resolve().parents[1]
KICAD = Path("F:/KiCad11.0/11.0")
KICAD_CLI = KICAD / "bin/kicad-cli.exe"
TEMPLATES = ("C25804", "C14663")
# Real catalog parts used for the general (non-template) native matcher.
MATCH_CODES = [
    "C4109", "C2099", "C81598", "C8545", "C70582",
    "C7426", "C2132", "C307616", "C49326239", "C29936", "C21190",
]
# These exercise both conversion kinds or conversion of only one asset.
FALLBACK_CODES = ["C2099", "C2132", "C7426", "C307616", "C70582", "C8545"]
PREFIX = {"Resistors": "R", "Capacitors": "C", "Inductors, Coils, Chokes": "L",
          "Diodes": "D", "Transistors/Thyristors": "Q", "Amplifiers/Comparators": "U",
          "Crystals, Oscillators, Resonators": "Y", "Connectors": "J"}


def percentile(values, fraction):
    if not values:
        return None
    ordered = sorted(values)
    index = min(len(ordered) - 1, max(0, round((len(ordered) - 1) * fraction)))
    return ordered[index]


def stats(values):
    return {"n": len(values), "min": round(min(values), 1), "p50": round(percentile(values, .5), 1),
            "p95": round(percentile(values, .95), 1), "max": round(max(values), 1)}


def catalog_part(db, code):
    row = db.execute("""SELECT [LCSC Part] lcsc,[First Category] fc,[MFR.Part] mpn,
        Package package,Manufacturer manufacturer,[Library Type] lt,Description description,
        Datasheet datasheet FROM parts WHERE [LCSC Part]=?""", (code,)).fetchone()
    if row is None:
        raise KeyError(f"{code} not in catalog")
    part = dict(row)
    part["first_category"] = part.pop("fc")
    part["library_type"] = part.pop("lt").lower()
    return part


def run_match(data, code, part, live, timing=False):
    prefix = {"Resistors": "R", "Capacitors": "C", "Inductors": "I",
              "Diodes": "D", "Transistors": "T"}.get(part["first_category"])
    cmd = [str(assets.CLI), "--data-dir", str(data)]
    if not live:
        cmd.append("--offline")
    cmd += ["match", code, "--json", "--package-hint", part["package"]]
    if prefix:
        cmd += ["--designator", prefix]
    env = dict(os.environ)
    env.pop("KICAD_API_TOKEN", None)
    env.pop("KICAD_API_SOCKET", None)
    if timing:
        env["LCSC_CLI_TIMING"] = "1"
    t = time.perf_counter()
    result = subprocess.run(cmd, env=env, capture_output=True, encoding="utf-8",
                            errors="replace", timeout=90)
    elapsed = (time.perf_counter() - t) * 1000
    if result.returncode:
        raise RuntimeError(result.stderr[-800:])
    phases = {}
    for line in result.stderr.splitlines():
        if line.startswith("TIMING "):
            _, name, ms = line.split()
            phases[name] = float(ms.removesuffix("ms"))
    return round(elapsed, 1), phases, json.loads(result.stdout)


def fresh_data(base, work):
    data = work / "data"
    if data.exists():
        shutil.rmtree(data)
    data.mkdir(parents=True)
    for name in ("kicad-index.json", "catalog.db"):
        source = base / name
        if not source.exists():
            raise SystemExit(f"missing full artifact: {source}")
        try:
            os.link(source, data / name)
        except OSError:
            shutil.copyfile(source, data / name)
    shutil.copyfile(base / "cache.db", data / "cache.db")
    return data


def blank_schematic(path):
    path.write_text(
        f'(kicad_sch (version 20250114)(generator "eeschema")(uuid "{uuid.uuid4()}")'
        '(paper "A4")(lib_symbols)(sheet_instances(path "/"(page "1"))))',
        encoding="utf-8")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--base", type=Path, default=ROOT / "target/catalog-full-data",
                        help="existing full data dir with catalog.db + kicad-index.json")
    parser.add_argument("--work", type=Path, default=ROOT / "target/m2-bench-run")
    parser.add_argument("--out", type=Path, default=ROOT / "target/tmp/m2-bench-results.json")
    parser.add_argument("--warm-repeats", type=int, default=5)
    parser.add_argument("--placements", type=int, default=24)
    parser.add_argument("--reuse", action="store_true", help="reuse existing work data/cache")
    args = parser.parse_args()
    args.work.mkdir(parents=True, exist_ok=True)
    args.out.parent.mkdir(parents=True, exist_ok=True)
    out = {"kicad": str(KICAD), "catalog": str(args.base)}
    if args.reuse and (args.work / "data/kicad-index.json").exists():
        data = args.work / "data"
    else:
        data = fresh_data(args.base, args.work)
    # The live CLI client does not read catalog.db, but fallback field
    # resolution does; link the full catalog into the disposable data dir.
    db = sqlite3.connect((args.base / "catalog.db").resolve().as_uri() + "?mode=ro", uri=True)
    db.row_factory = sqlite3.Row
    parts = {code: catalog_part(db, code) for code in
             [*TEMPLATES, *MATCH_CODES, *FALLBACK_CODES, "C29936", "C4109", "C21190"]}
    db.close()

    # 1. Cold online native matching / asset resolution through the same
    #    entry point used by the toolbar host.
    cold = {}
    plans = {}
    for code in MATCH_CODES:
        t = time.perf_counter()
        try:
            plan = assets.prepare(data, parts[code], False)
            ms = round((time.perf_counter() - t) * 1000, 1)
            plans[code] = plan
            state = plan.state or {}
            cold[code] = {"ms": ms, "convert": plan.convert, "review": bool(plan.review),
                          "symbol": (state.get("symbol") or {}).get("status"),
                          "footprint": (state.get("footprint") or {}).get("status")}
            selected = {k: (state.get(k) or {}).get("selected") or {}
                        for k in ("symbol", "footprint")}
            cold[code]["selected"] = {k: (v.get("library", "") + ":" + v.get("asset_name", ""))
                                      if v else None for k, v in selected.items()}
        except Exception as exc:
            cold[code] = {"error": str(exc)[:500]}
        print(f"cold {code}: {cold[code]}", flush=True)
    out["cold_prepare"] = cold

    # 2. Fallback conversion and project-library installation. Each code gets
    #    its own plan; all installs write into one shared project like the UI.
    #    Run this before the warm-match loop, which deliberately rewrites each
    #    state timestamp when benchmarking fresh CLI invocations.
    project = args.work / "project"
    if project.exists():
        shutil.rmtree(project)
    project.mkdir(parents=True)
    conversions = {}
    installed = {}
    for code in FALLBACK_CODES:
        plan = plans.get(code)
        if plan is None:
            plans[code] = plan = assets.prepare(data, parts[code], False)
        t = time.perf_counter()
        try:
            if not plan.convert:
                raise RuntimeError("unexpected native match; no fallback conversion exercised")
            fragment = plan.finish(project, lambda: None, approved=True)
            ms = round((time.perf_counter() - t) * 1000, 1)
            state = plan.state or {}
            symbol = (f"lcsc-picker:LCSC_{code}" if "symbol" in plan.convert
                      else assets.ref(state["symbol"]["selected"]))
            footprint = (f"lcsc-picker:LCSC_{code}" if "footprint" in plan.convert
                         else assets.ref(state["footprint"]["selected"]))
            value = part_value(parts[code])
            conversions[code] = {"ms": ms, "convert": plan.convert, "symbol": symbol,
                                 "footprint": footprint, "value": value,
                                 "fragment_chars": len(fragment)}
            installed[code] = (symbol, footprint, value)
        except Exception as exc:
            conversions[code] = {"error": str(exc)[:600], "convert": getattr(plan, "convert", None)}
        print(f"fallback {code}: {conversions[code]}", flush=True)
    out["fallback_conversion"] = conversions

    # 3. Repeated local native matching: each CLI call parses the full index
    #    and re-ranks cached EasyEDA geometry with no network.
    warm = {}
    for code in MATCH_CODES:
        samples, phases = [], {}
        try:
            for _ in range(args.warm_repeats):
                ms, ph, _state = run_match(data, code, parts[code], live=False, timing=True)
                samples.append(ms)
                for key, value in ph.items():
                    phases.setdefault(key, []).append(value)
            warm[code] = {"total": stats(samples),
                          "phases": {k: stats(v) for k, v in phases.items()}}
        except Exception as exc:
            warm[code] = {"error": str(exc)[:500]}
        print(f"warm {code}: {warm[code]}", flush=True)
    out["warm_match"] = warm

    # 4. Continuous placement with one headless KiCad API server. The same
    #    commit/rollback implementation as coordinate mode is used for every
    #    native and converted asset.
    specs = []
    for code in TEMPLATES:
        preset = placement.PARTS[code]
        specs.append({"code": code, "part": parts[code], "symbol": preset["symbol"],
                      "footprint": preset["footprint"], "value": preset["value"],
                      "prefix": preset["symbol"][-1]})
    if "C4109" in parts:
        state = (plans.get("C4109").state if plans.get("C4109") else None) or {}
        if state.get("symbol", {}).get("selected") and state.get("footprint", {}).get("selected"):
            specs.append({"code": "C4109", "part": parts["C4109"],
                          "symbol": assets.ref(state["symbol"]["selected"]),
                          "footprint": assets.ref(state["footprint"]["selected"]),
                          "value": part_value(parts["C4109"]), "prefix": "R"})
    for code, (symbol, footprint, value) in installed.items():
        specs.append({"code": code, "part": parts[code], "symbol": symbol,
                      "footprint": footprint, "value": value,
                      "prefix": PREFIX.get(parts[code]["first_category"], "U")})
    sch_path = project / "M2Bench.kicad_sch"
    blank_schematic(sch_path)
    placement_results = {"assets": specs, "placements": []}
    k = connect(KICAD_CLI, sch_path)
    try:
        t = time.perf_counter()
        k.load_all_libraries()
        k.wait_for_libraries(timeout_s=60)
        placement_results["library_load_ms"] = round((time.perf_counter() - t) * 1000, 1)
        sch = k.get_schematic()
        sheet = sch.for_sheet(list(sch.iter_sheets())[0])
        placement_results["project_symbols"] = sorted(
            str(s) for s in k.get_library_symbols(["lcsc-picker"]))
        counters = {}
        for i in range(args.placements):
            spec = specs[i % len(specs)]
            prefix = spec["prefix"]
            counters[prefix] = counters.get(prefix, 0) + 1
            ref = f"{prefix}{counters[prefix]}"
            col, row = i % 6, i // 6
            x, y = 25.4 + col * 15.24, 25.4 + row * 15.24
            item_start = time.perf_counter()
            try:
                item = placement.place_asset(sheet, spec["part"], spec["symbol"],
                                             spec["footprint"], spec["value"], x, y,
                                             test_reference=ref)
                ms = round((time.perf_counter() - item_start) * 1000, 2)
                placement_results["placements"].append(
                    {"i": i, "code": spec["code"], "ref": ref, "ms": ms, "x": x, "y": y,
                     "symbol": spec["symbol"], "footprint": spec["footprint"],
                     "value": spec["value"], "ok": True})
            except Exception as exc:
                placement_results["placements"].append(
                    {"i": i, "code": spec["code"], "ref": ref, "ok": False,
                     "error": str(exc)[:500]})
        t = time.perf_counter()
        sheet.save()
        placement_results["save_ms"] = round((time.perf_counter() - t) * 1000, 1)
    finally:
        k.close()
    # Reopen and verify every place was persisted with all fields.
    k = connect(KICAD_CLI, sch_path)
    try:
        sch = k.get_schematic()
        sheet = sch.for_sheet(list(sch.iter_sheets())[0])
        reopened = {s.reference_field.text.value: s for s in sheet.get_symbols()}
        errors = []
        for entry in placement_results["placements"]:
            if not entry.get("ok"):
                continue
            item = reopened.get(entry["ref"])
            if item is None:
                errors.append(f"missing {entry['ref']}")
                continue
            match_spec = next(s for s in specs if s["code"] == entry["code"] and
                              s["symbol"] == entry["symbol"])
            try:
                placement.verify_asset(item, match_spec["part"], match_spec["symbol"],
                                       match_spec["footprint"], match_spec["value"],
                                       entry["x"], entry["y"])
            except Exception as exc:
                errors.append(f"{entry['ref']}: {exc}")
        placement_results["reopen_count"] = len(reopened)
        placement_results["reopen_errors"] = errors
    finally:
        k.close()
    durations = [p["ms"] for p in placement_results["placements"] if p.get("ok")]
    placement_results["timing"] = stats(durations) if durations else {}
    placement_results["failed"] = sum(1 for p in placement_results["placements"] if not p.get("ok"))
    out["continuous_placement"] = placement_results
    # 5. Warm reuse latency: after state/cache exists, the host resolves a
    #    part again without a new index load or network request.
    reuse = {}
    for code in ("C4109", *FALLBACK_CODES):
        t = time.perf_counter()
        try:
            assets.prepare(data, parts[code], False)
            reuse[code] = round((time.perf_counter() - t) * 1000, 2)
        except Exception as exc:
            reuse[code] = {"error": str(exc)[:300]}
    out["warm_reuse_ms"] = reuse

    args.out.write_text(json.dumps(out, ensure_ascii=False, indent=2), encoding="utf-8")
    print("RESULT", args.out, flush=True)
    print(json.dumps({"cold_ms": {k: v.get("ms", v.get("error")) for k, v in cold.items()},
                      "warm_p50": {k: v.get("total", {}).get("p50") for k, v in warm.items()},
                      "fallback_ms": {k: v.get("ms", "ERR") for k, v in conversions.items()},
                      "fallback_total": sum(v.get("ms", 0) for v in conversions.values()),
                      "place": placement_results["timing"],
                      "place_failed": placement_results["failed"],
                      "reopen": placement_results["reopen_count"],
                      "reopen_errors": placement_results["reopen_errors"],
                      "reuse_ms": reuse}, ensure_ascii=False, indent=2), flush=True)


def part_value(part):
    preset = placement.PARTS.get(part["lcsc"])
    if preset and preset["mpn"] == part["mpn"]:
        return preset["value"]
    return part["mpn"]


if __name__ == "__main__":
    main()
