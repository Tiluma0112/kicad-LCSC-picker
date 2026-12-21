use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use chrono::Utc;
use lcsc_api_client::parse_detail_json;
use lcsc_catalog::CacheDb;

const BIN: &str = env!("CARGO_BIN_EXE_lcsc-picker");

fn fixture(relative: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(relative)
}

fn run(data: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .arg("--data-dir")
        .arg(data)
        .arg("--offline")
        .args(args)
        .output()
        .expect("run lcsc-picker")
}

fn assert_ok(output: &Output) {
    assert!(
        output.status.success(),
        "command failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn text(output: &Output) -> String {
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

#[test]
fn native_first_gate_and_fallback_assets_are_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let project = dir.path().join("project");
    let init = run(&data, &["init", "--empty"]);
    assert_ok(&init);

    // Seed the live detail cache from the checked-in public fixture.
    let bytes = fs::read(fixture("catalog/detail-C25804.json")).unwrap();
    let detail = parse_detail_json(&bytes).unwrap();
    let cache = CacheDb::open(data.join("cache.db")).unwrap();
    cache.put_detail(&detail, Utc::now()).unwrap();
    drop(cache);

    // Build a tiny KiCad installation tree containing one native R symbol and
    // the actual 0603 footprint geometry (as a minimal valid S-expression).
    let kicad = dir.path().join("kicad");
    let symbols = kicad.join("share/kicad/symbols");
    let footprints = kicad.join("share/kicad/footprints/Resistor_SMD.pretty");
    fs::create_dir_all(&symbols).unwrap();
    fs::create_dir_all(&footprints).unwrap();
    fs::write(symbols.join("Device.kicad_sym"), r#"(kicad_symbol_lib (version 20231120) (generator "test")
      (symbol "R" (property "Reference" "R" (at 0 0 0))
        (symbol "R_0_1" (rectangle (start -1 -2.5) (end 1 2.5)))
        (symbol "R_1_1"
          (pin passive line (at 0 3.81 270) (length 1.27) (name "" (effects (font (size 1.27 1.27)))) (number "1" (effects (font (size 1.27 1.27)))))
          (pin passive line (at 0 -3.81 90) (length 1.27) (name "" (effects (font (size 1.27 1.27)))) (number "2" (effects (font (size 1.27 1.27)))))
        )))"#).unwrap();
    fs::write(
        footprints.join("R_0603_1608Metric.kicad_mod"),
        r#"(footprint "R_0603_1608Metric" (version 20240108) (generator "test") (layer "F.Cu")
      (pad "1" smd roundrect (at -0.825 0 0) (size 0.8 0.95) (layers "F.Cu" "F.Paste" "F.Mask"))
      (pad "2" smd roundrect (at 0.825 0 0) (size 0.8 0.95) (layers "F.Cu" "F.Paste" "F.Mask"))
    )"#,
    )
    .unwrap();
    let root_text = kicad.to_string_lossy().to_string();
    let index = run(
        &data,
        &[
            "index-kicad",
            &root_text,
            "--symbol-libs",
            "Device",
            "--footprint-libs",
            "Resistor_SMD",
        ],
    );
    assert_ok(&index);
    assert!(text(&index).contains("symbol=1 footprint=1"));

    let symbol_doc = fixture("easyeda/sym-R0603.json")
        .to_string_lossy()
        .to_string();
    let footprint_doc = fixture("easyeda/fp-R0603.json")
        .to_string_lossy()
        .to_string();
    let matched = run(
        &data,
        &[
            "match",
            "C25804",
            "--symbol-doc",
            &symbol_doc,
            "--footprint-doc",
            &footprint_doc,
            "--limit",
            "4",
            "--json",
        ],
    );
    assert_ok(&matched);
    let state: serde_json::Value = serde_json::from_slice(&matched.stdout).unwrap();
    assert_eq!(state["symbol"]["status"], "kicad_matched");
    assert_eq!(state["symbol"]["selected"]["library"], "Device");
    assert_eq!(state["symbol"]["selected"]["asset_name"], "R");
    assert_eq!(state["footprint"]["status"], "kicad_matched");
    assert_eq!(
        state["footprint"]["selected"]["asset_name"],
        "R_0603_1608Metric"
    );
    assert_eq!(state["footprint"]["selected"]["fast_path"], true);
    assert_eq!(state["symbol"]["selected"]["fast_path"], true);
    assert_eq!(
        state["footprint"]["selected"]["hard_conflicts"]
            .as_array()
            .unwrap()
            .len(),
        0
    );

    // Manual native search is available, and binding it remains UserBound.
    let manual = run(&data, &["manual-search", "--kind", "symbol", "R"]);
    assert_ok(&manual);
    assert!(text(&manual).contains("Device:R"));
    let bind = run(&data, &["bind", "C25804", "--kind", "symbol", "Device:R"]);
    assert_ok(&bind);
    let mapping = run(&data, &["mappings"]);
    assert_ok(&mapping);
    assert!(text(&mapping).contains("Device:R"));

    // Priority gate: native matches must not be replaced implicitly.
    let refused = run(
        &data,
        &[
            "fallback",
            "C25804",
            "--kind",
            "footprint",
            "--doc-file",
            &footprint_doc,
            "--project-dir",
            project.to_str().unwrap(),
        ],
    );
    assert!(!refused.status.success());
    assert!(text(&refused).contains("已有 KiCad 原生绑定"));
    assert!(!project.join("lcsc-picker").exists());

    // Explicit user decline unlocks LCEDA conversion for the footprint.
    let footprint = run(
        &data,
        &[
            "fallback",
            "C25804",
            "--kind",
            "footprint",
            "--doc-file",
            &footprint_doc,
            "--project-dir",
            project.to_str().unwrap(),
            "--decline-native",
        ],
    );
    assert_ok(&footprint);
    let footprint_file =
        project.join("lcsc-picker/footprints/lcsc-picker.pretty/LCSC_C25804.kicad_mod");
    let source = fs::read_to_string(&footprint_file).unwrap();
    assert!(source.contains("(pad \"1\" smd rect (at -0.753364 0 0)"));
    assert!(source.contains("(pad \"2\" smd rect (at 0.753364 0 0)"));
    assert!(footprint_file.is_file());

    // UserBound symbol also needs explicit decline; then conversion writes a
    // complete symbol library with all mandatory fields and pins.
    let symbol = run(
        &data,
        &[
            "fallback",
            "C25804",
            "--kind",
            "symbol",
            "--doc-file",
            &symbol_doc,
            "--project-dir",
            project.to_str().unwrap(),
            "--decline-native",
        ],
    );
    assert_ok(&symbol);
    let library =
        fs::read_to_string(project.join("lcsc-picker/symbols/lcsc-picker.kicad_sym")).unwrap();
    for needle in [
        "\"LCSC\" \"C25804\"",
        "\"MPN\" \"0603WAF1002T5E\"",
        "(number \"1\"",
        "(number \"2\"",
        "(pin input line",
    ] {
        assert!(library.contains(needle), "missing {needle} in {library}");
    }
    let manifest =
        fs::read_to_string(project.join("lcsc-picker/metadata/C25804.symbol.json")).unwrap();
    assert!(manifest.contains("1eab50de005c4ea7b3f97449e24958e7"));
    assert!(manifest.contains("EasyEDA Pro"));

    // Repeating the exact install is idempotent.
    let repeat = run(
        &data,
        &[
            "fallback",
            "C25804",
            "--kind",
            "symbol",
            "--doc-file",
            &symbol_doc,
            "--project-dir",
            project.to_str().unwrap(),
        ],
    );
    assert_ok(&repeat);
    assert!(text(&repeat).contains("Unchanged"));
}

#[test]
fn sop8_public_geometry_uses_canonical_native_fast_lane() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let project = dir.path().join("project");
    assert_ok(&run(&data, &["init", "--empty"]));

    // Real public C7426 detail fixture (Texas Instruments NE5532DR, SOIC-8).
    let detail_bytes = fs::read(fixture("catalog/detail-C7426.json")).unwrap();
    let detail = parse_detail_json(&detail_bytes).unwrap();
    assert_eq!(detail.package, "SOIC-8");
    assert_eq!(detail.designator, "U");
    let cache = CacheDb::open(data.join("cache.db")).unwrap();
    cache.put_detail(&detail, Utc::now()).unwrap();
    drop(cache);

    // Minimal Package_SO native assets mirroring KiCad's real SOIC-8 geometry.
    let kicad = dir.path().join("kicad");
    let footprints = kicad.join("share/kicad/footprints/Package_SO.pretty");
    fs::create_dir_all(&footprints).unwrap();
    fs::write(
        footprints.join("SOIC-8_3.9x4.9mm_P1.27mm.kicad_mod"),
        r#"(footprint "SOIC-8_3.9x4.9mm_P1.27mm" (version 20240108) (generator "test") (layer "F.Cu")
          (pad "1" smd roundrect (at -2.475 -1.905 0) (size 1.95 0.6) (layers "F.Cu" "F.Mask" "F.Paste"))
          (pad "2" smd roundrect (at -2.475 -0.635 0) (size 1.95 0.6) (layers "F.Cu" "F.Mask" "F.Paste"))
          (pad "3" smd roundrect (at -2.475 0.635 0) (size 1.95 0.6) (layers "F.Cu" "F.Mask" "F.Paste"))
          (pad "4" smd roundrect (at -2.475 1.905 0) (size 1.95 0.6) (layers "F.Cu" "F.Mask" "F.Paste"))
          (pad "5" smd roundrect (at 2.475 1.905 0) (size 1.95 0.6) (layers "F.Cu" "F.Mask" "F.Paste"))
          (pad "6" smd roundrect (at 2.475 0.635 0) (size 1.95 0.6) (layers "F.Cu" "F.Mask" "F.Paste"))
          (pad "7" smd roundrect (at 2.475 -0.635 0) (size 1.95 0.6) (layers "F.Cu" "F.Mask" "F.Paste"))
          (pad "8" smd roundrect (at 2.475 -1.905 0) (size 1.95 0.6) (layers "F.Cu" "F.Mask" "F.Paste"))
        )"#,
    )
    .unwrap();
    // Wide-body decoy with same pitch/pin count but larger row spacing.
    fs::write(
        footprints.join("SOIC-8_5.3x5.3mm_P1.27mm.kicad_mod"),
        r#"(footprint "SOIC-8_5.3x5.3mm_P1.27mm" (version 20240108) (generator "test") (layer "F.Cu")
          (pad "1" smd roundrect (at -3.5875 -1.905 0) (size 1.625 0.65) (layers "F.Cu" "F.Mask" "F.Paste"))
          (pad "2" smd roundrect (at -3.5875 -0.635 0) (size 1.625 0.65) (layers "F.Cu" "F.Mask" "F.Paste"))
          (pad "3" smd roundrect (at -3.5875 0.635 0) (size 1.625 0.65) (layers "F.Cu" "F.Mask" "F.Paste"))
          (pad "4" smd roundrect (at -3.5875 1.905 0) (size 1.625 0.65) (layers "F.Cu" "F.Mask" "F.Paste"))
          (pad "5" smd roundrect (at 3.5875 1.905 0) (size 1.625 0.65) (layers "F.Cu" "F.Mask" "F.Paste"))
          (pad "6" smd roundrect (at 3.5875 0.635 0) (size 1.625 0.65) (layers "F.Cu" "F.Mask" "F.Paste"))
          (pad "7" smd roundrect (at 3.5875 -0.635 0) (size 1.625 0.65) (layers "F.Cu" "F.Mask" "F.Paste"))
          (pad "8" smd roundrect (at 3.5875 -1.905 0) (size 1.625 0.65) (layers "F.Cu" "F.Mask" "F.Paste"))
        )"#,
    )
    .unwrap();
    let root_text = kicad.to_string_lossy().to_string();
    let indexed = run(
        &data,
        &["index-kicad", &root_text, "--footprint-libs", "Package_SO"],
    );
    assert_ok(&indexed);
    assert!(text(&indexed).contains("footprint=2"));

    let footprint_doc = fixture("easyeda/fp-SOP8-C7426-derived.json")
        .to_string_lossy()
        .to_string();
    let matched = run(
        &data,
        &[
            "match",
            "C7426",
            "--footprint-doc",
            &footprint_doc,
            "--package-hint",
            "SOP-8",
            "--limit",
            "6",
            "--json",
        ],
    );
    assert_ok(&matched);
    let state: serde_json::Value = serde_json::from_slice(&matched.stdout).unwrap();
    assert_eq!(state["footprint"]["status"], "kicad_matched");
    assert_eq!(
        state["footprint"]["selected"]["asset_name"],
        "SOIC-8_3.9x4.9mm_P1.27mm"
    );
    assert_eq!(state["footprint"]["selected"]["fast_path"], true);
    assert_eq!(
        state["footprint"]["selected"]["hard_conflicts"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    let selected_score = state["footprint"]["selected"]["score"].as_f64().unwrap();
    assert!(selected_score >= 0.85, "score {selected_score}");
    let wide = state["footprint"]["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|candidate| candidate["asset_name"] == "SOIC-8_5.3x5.3mm_P1.27mm")
        .unwrap();
    assert_ne!(wide["hard_conflicts"].as_array().unwrap().len(), 0);
    assert_eq!(wide["fast_path"], false);

    // LCEDA conversion stays gated, then emits an 8-pad oval SOP-8 footprint.
    let refused = run(
        &data,
        &[
            "fallback",
            "C7426",
            "--kind",
            "footprint",
            "--doc-file",
            &footprint_doc,
            "--project-dir",
            project.to_str().unwrap(),
        ],
    );
    assert!(!refused.status.success());
    let converted = run(
        &data,
        &[
            "fallback",
            "C7426",
            "--kind",
            "footprint",
            "--doc-file",
            &footprint_doc,
            "--project-dir",
            project.to_str().unwrap(),
            "--decline-native",
        ],
    );
    assert_ok(&converted);
    let generated = fs::read_to_string(
        project.join("lcsc-picker/footprints/lcsc-picker.pretty/LCSC_C7426.kicad_mod"),
    )
    .unwrap();
    assert_eq!(generated.matches("\n  (pad \"").count(), 8);
    assert!(generated.contains("(pad \"1\" smd oval (at -1.905 2.599944 0)"));
    assert!(generated.contains("(pad \"5\" smd oval (at 1.905 -2.599944 0)"));
    for number in 1..=8 {
        assert!(generated.contains(&format!("(pad \"{number}\" smd oval")));
    }
    let manifest =
        fs::read_to_string(project.join("lcsc-picker/metadata/C7426.footprint.json")).unwrap();
    assert!(manifest.contains("derived-C7426-classic-pad-geometry"));
    assert!(manifest.contains("EasyEDA Pro"));
}

#[test]
fn sot23_public_geometry_uses_canonical_native_fast_lane_and_converts() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let project = dir.path().join("project");
    assert_ok(&run(&data, &["init", "--empty"]));

    // Real public C2132 detail fixture: 2SA812, SOT-23, transistor Q, Extended.
    let detail_bytes = fs::read(fixture("catalog/detail-C2132.json")).unwrap();
    let detail = parse_detail_json(&detail_bytes).unwrap();
    assert_eq!(detail.lcsc, "C2132");
    assert_eq!(detail.package, "SOT-23");
    assert_eq!(detail.designator, "Q");
    let cache = CacheDb::open(data.join("cache.db")).unwrap();
    cache.put_detail(&detail, Utc::now()).unwrap();
    drop(cache);

    // Real KiCad Package_TO_SOT_SMD geometry for SOT-23-3, plus a generic
    // SOT-23 alias with the same pads that must remain review-only.
    let kicad = dir.path().join("kicad");
    let footprints = kicad.join("share/kicad/footprints/Package_TO_SOT_SMD.pretty");
    fs::create_dir_all(&footprints).unwrap();
    let footprint_text = |name: &str| {
        format!(
            r#"(footprint "{name}" (version 20240108) (generator "test") (layer "F.Cu")
              (pad "1" smd rect (at -1.1375 -0.95 0) (size 1.325 0.6) (layers "F.Cu" "F.Mask" "F.Paste"))
              (pad "2" smd rect (at -1.1375 0.95 0) (size 1.325 0.6) (layers "F.Cu" "F.Mask" "F.Paste"))
              (pad "3" smd rect (at 1.1375 0 0) (size 1.325 0.6) (layers "F.Cu" "F.Mask" "F.Paste"))
            )"#
        )
    };
    fs::write(
        footprints.join("SOT-23-3.kicad_mod"),
        footprint_text("SOT-23-3"),
    )
    .unwrap();
    fs::write(
        footprints.join("SOT-23.kicad_mod"),
        footprint_text("SOT-23"),
    )
    .unwrap();
    let root_text = kicad.to_string_lossy().to_string();
    let indexed = run(
        &data,
        &[
            "index-kicad",
            &root_text,
            "--footprint-libs",
            "Package_TO_SOT_SMD",
        ],
    );
    assert_ok(&indexed);
    assert!(text(&indexed).contains("footprint=2"));

    let footprint_doc = fixture("easyeda/fp-SOT23-3-C2132-derived.json")
        .to_string_lossy()
        .to_string();
    let matched = run(
        &data,
        &[
            "match",
            "C2132",
            "--footprint-doc",
            &footprint_doc,
            "--limit",
            "6",
            "--json",
        ],
    );
    assert_ok(&matched);
    let state: serde_json::Value = serde_json::from_slice(&matched.stdout).unwrap();
    assert_eq!(state["footprint"]["status"], "kicad_matched");
    assert_eq!(state["footprint"]["selected"]["asset_name"], "SOT-23-3");
    assert_eq!(state["footprint"]["selected"]["fast_path"], true);
    assert_eq!(
        state["footprint"]["selected"]["hard_conflicts"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    let selected_score = state["footprint"]["selected"]["score"].as_f64().unwrap();
    assert!(selected_score >= 0.85, "score {selected_score}");
    let generic = state["footprint"]["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|candidate| candidate["asset_name"] == "SOT-23")
        .unwrap();
    assert_eq!(generic["fast_path"], false);
    assert!(generic["score"].as_f64().unwrap() < 0.85);

    let refused = run(
        &data,
        &[
            "fallback",
            "C2132",
            "--kind",
            "footprint",
            "--doc-file",
            &footprint_doc,
            "--project-dir",
            project.to_str().unwrap(),
        ],
    );
    assert!(!refused.status.success());
    assert!(text(&refused).contains("已有 KiCad 原生绑定"));

    let converted = run(
        &data,
        &[
            "fallback",
            "C2132",
            "--kind",
            "footprint",
            "--doc-file",
            &footprint_doc,
            "--project-dir",
            project.to_str().unwrap(),
            "--decline-native",
        ],
    );
    assert_ok(&converted);
    let generated = fs::read_to_string(
        project.join("lcsc-picker/footprints/lcsc-picker.pretty/LCSC_C2132.kicad_mod"),
    )
    .unwrap();
    assert_eq!(generated.matches("\n  (pad \"").count(), 3);
    for number in 1..=3 {
        assert!(generated.contains(&format!("(pad \"{number}\" smd rect")));
    }
    assert!(
        generated.contains("(at 1.235075 0.94996 0) (size 1.07 0.599999)"),
        "generated:\n{generated}"
    );
    assert!(generated.contains("(layer \"F.SilkS\")"));
    let manifest =
        fs::read_to_string(project.join("lcsc-picker/metadata/C2132.footprint.json")).unwrap();
    assert!(manifest.contains("derived-C2132-classic-pad-geometry"));
    assert!(manifest.contains("EasyEDA Pro"));
}
