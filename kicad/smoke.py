"""Exercise the installed KiCad 11 API in a new disposable project only."""
import argparse
import json
from pathlib import Path
import sqlite3
import tempfile
import uuid
from unittest.mock import patch

from editor_session import TemporaryKiCad
from kipy.kicad import LibraryType
from placement import current_sheet, pick, place, verify, PARTS


def catalog_part(db, code):
    row = db.execute("""SELECT [LCSC Part] lcsc, [MFR.Part] mpn, Package package,
        Manufacturer manufacturer, Description description, Datasheet datasheet,
        lower([Library Type]) library_type FROM parts WHERE [LCSC Part]=?""", (code,)).fetchone()
    return dict(row)


def connect(cli, path):
    return TemporaryKiCad(headless=True, kicad_cli_path=str(cli), file_path=str(path),
                          kicad_token="", timeout_ms=20000)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--cli", type=Path, required=True)
    parser.add_argument("--data-dir", type=Path, required=True)
    parser.add_argument("--child", action="store_true", help="Target a real second sheet")
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--picker", type=Path)
    modes.add_argument("--picker-test", type=Path)
    args = parser.parse_args()
    directory = Path(tempfile.mkdtemp(prefix="lcsc-test-")).resolve()
    path = directory / "PickerTest.kicad_sch"
    print(path, flush=True)
    root_id = uuid.uuid4()
    def blank(uid, content):
        return (f'(kicad_sch (version 20250114)(generator "eeschema")(uuid "{uid}")'
                f'(paper "A4")(lib_symbols){content})')
    content = '(sheet_instances(path "/"(page "1")))'
    if args.child:
        (directory / "Child.kicad_sch").write_text(blank(uuid.uuid4(), ""))
        content = f"""(sheet (at 30 30)(size 40 30)(stroke(width 0)(type solid))
          (fill(color 0 0 0 0))(uuid "{uuid.uuid4()}")
          (property "Sheetname" "Child" (at 30 29 0)(effects(font(size 1.27 1.27))))
          (property "Sheetfile" "Child.kicad_sch" (at 30 61 0)(effects(font(size 1.27 1.27))))
          (instances(project "PickerTest"(path "/{root_id}"(page "2")))))""" + content
    path.write_text(blank(root_id, content))
    k = connect(args.cli, path)
    try:
        print(k.get_version(), flush=True)
        sch = k.get_schematic()
        sheets = list(sch.iter_sheets())
        assert len(sheets) == 1 + args.child
        sheet = sch.for_sheet(sheets[-1])
        assert not sheet.get_symbols()
        # Headless KiCad has no GUI-active page. Supply only that missing
        # indicator and use the real project and hierarchy for the lookup.
        with patch.object(k, "get_open_documents", side_effect=[
            [sheet.document], [sch.document],
        ]):
            current_sheet(k, sheet)
        if args.child:
            with patch.object(k, "get_open_documents", side_effect=[
                [sch.for_sheet(sheets[0]).document], [sch.document],
            ]):
                try:
                    current_sheet(k, sheet)
                except RuntimeError as exc:
                    if "切换" not in str(exc):
                        raise
                else:
                    raise AssertionError("sheet switch accepted")
            print("simulated sheet switch blocked")
        if args.picker or args.picker_test:
            request = pick(args.picker or args.picker_test, args.data_dir, sheet,
                           test=bool(args.picker_test))
            if not request:
                print("Cancelled")
                return
            requests = [request]
        else:
            db = sqlite3.connect((args.data_dir / "catalog.db").resolve().as_uri()+"?mode=ro", uri=True)
            db.row_factory = sqlite3.Row
            requests = [dict(part=catalog_part(db, code), x=100+20*i, y=100)
                        for i, code in enumerate(PARTS)]
            db.close()
        k.load_all_libraries(LibraryType.LT_SYMBOL)
        k.wait_for_libraries(LibraryType.LT_SYMBOL, timeout_s=45, interval_ms=100)
        if not args.picker:
            with patch("placement.verify", side_effect=RuntimeError("rollback test")):
                try:
                    place(sheet, **requests[0])
                except RuntimeError as exc:
                    if str(exc) != "rollback test":
                        raise
                else:
                    raise AssertionError("missing failure")
            assert not sheet.get_symbols()
            print("rollback OK")
        for request in requests:
            ref = None if args.picker else PARTS[request["part"]["lcsc"]]["symbol"][-1] + "1"
            symbol = place(sheet, **request, test_reference=ref)
            print(symbol.reference, symbol.value, symbol.footprint_field.text.value, flush=True)
        try:
            place(sheet, **requests[0])
        except ValueError as exc:
            print("duplicate blocked", exc)
        else:
            raise AssertionError("duplicate accepted")
        sch.save()
    finally:
        k.close()
    k = connect(args.cli, path)
    try:
        sch = k.get_schematic()
        sheets = list(sch.iter_sheets())
        if args.child:
            assert not sch.for_sheet(sheets[0]).get_symbols()
            print("root empty")
        symbols = sch.for_sheet(sheets[-1]).get_symbols()
        assert len(symbols) == len(requests)
        for request in requests:
            item, = [s for s in symbols if any(f.name == "LCSC" and f.text.value == request["part"]["lcsc"]
                                               for f in s.user_fields)]
            verify(item, **request)
        print(json.dumps({"reopened": len(symbols), "codes": [r["part"]["lcsc"] for r in requests]}))
    finally:
        k.close()


if __name__ == "__main__":
    main()
