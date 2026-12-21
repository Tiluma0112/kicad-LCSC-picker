"""Offline full-index benchmark. No UI, editor, or writes to the source data."""
import json
import math
from pathlib import Path
import shutil
import sqlite3
import statistics
import tempfile
import time

from assets import run_cli, prepare
from bench_m2 import catalog_part
from match_worker import MatchWorker


def main():
    source = Path(__file__).resolve().parents[1] / "target/m2-bench-data"
    with tempfile.TemporaryDirectory() as tmp:
        data = Path(tmp)
        shutil.copy2(source / "kicad-index.json", data)
        run_cli(data, True, "init", "--empty")
        shutil.copytree(source / "resolutions", data / "resolutions", dirs_exist_ok=True)
        src = sqlite3.connect((source / "cache.db").as_uri() + "?mode=ro", uri=True)
        dest = sqlite3.connect(data / "cache.db")
        try:
            src.backup(dest)
        finally:
            dest.close()
            src.close()
        args = ("match", "C4109", "--json", "--package-hint=0402", "--designator=R")

        def sample():
            start = time.perf_counter()
            result = json.loads(run_cli(data, True, *args))
            elapsed = (time.perf_counter() - start) * 1000
            result.pop("updated_at")
            if not result["index_loaded"] or not all(
                    result[k]["status"] == "kicad_matched" for k in ("symbol", "footprint")):
                raise RuntimeError("C4109 baseline unavailable")
            return elapsed, result

        baseline = [sample() for _ in range(3)]
        db = sqlite3.connect((source / "catalog.db").as_uri() + "?mode=ro", uri=True)
        db.row_factory = sqlite3.Row
        try:
            part = catalog_part(db, "C4109")
            converted = catalog_part(db, "C49326239")
            # Copy only the conversion row. Never link the real catalog into a test project.
            row = db.execute("SELECT * FROM parts WHERE [LCSC Part]=?", (converted["lcsc"],)).fetchone()
            catalog = sqlite3.connect(data / "catalog.db")
            try:
                catalog.execute("INSERT INTO parts VALUES(?,?,?,?,?,?,?,?,?,?,?,?)", tuple(row))
                catalog.commit()
            finally:
                catalog.close()
        finally:
            db.close()
        with MatchWorker(data) as worker:
            cold = sample()
            warm = [sample() for _ in range(100)]
            fragments = set()
            times = []
            for _ in range(101):
                start = time.perf_counter()
                plan = prepare(data, part, True)
                times.append((time.perf_counter() - start) * 1000)
                if not plan.fragment or plan.fragment in fragments:
                    raise RuntimeError("missing or duplicate paste payload")
                fragments.add(plan.fragment)
            project = data / "project"
            project.mkdir()
            converted_times = []
            for _ in range(101):
                start = time.perf_counter()
                plan = prepare(data, converted, True)
                if not plan.convert:
                    raise RuntimeError("C49326239 no longer exercises conversion")
                # Test fixture only, in the disposable project.
                payload = plan.finish(project, lambda: None, approved=True)
                converted_times.append((time.perf_counter() - start) * 1000)
                if payload in fragments or not worker.installs:
                    raise RuntimeError("invalid conversion or duplicate payload")
                fragments.add(payload)
        if any(r != cold[1] for _, r in baseline + warm):
            raise RuntimeError("worker differs from CLI")
        samples = sorted(t for t, _ in warm)
        print(json.dumps(dict(cli_ms=[round(t, 2) for t, _ in baseline],
                              cold_ms=round(cold[0], 2), count=len(warm),
                              p50_ms=round(statistics.median(samples), 2),
                              p95_ms=round(samples[math.ceil(.95*len(samples))-1], 2),
                              max_ms=round(samples[-1], 2),
                              prepare_first_ms=round(times[0], 2),
                              prepare_p95_ms=round(sorted(times[1:])[94], 2),
                              conversion_first_ms=round(converted_times[0], 2),
                              conversion_reuse_p95_ms=round(sorted(converted_times[1:])[94], 2))))


if __name__ == "__main__":
    main()
