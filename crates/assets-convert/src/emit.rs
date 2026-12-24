use chrono::{DateTime, Utc};
use lcsc_domain::{
    normalize_designator_prefix, AssetKind, EasyEdaDocument, FootprintGeometry, PadLayer, PadShape,
    PRODUCT_VERSION,
};
use serde::{Deserialize, Serialize};

use crate::easyeda::{
    parse_footprint_document, parse_symbol_document, FootprintDocument, SymbolDocument,
};
use crate::error::ConvertError;
use crate::install::AssetFields;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceRecord {
    pub lcsc: String,
    pub asset_kind: AssetKind,
    pub source: String,
    pub source_uuid: String,
    pub source_title: String,
    pub source_updated_at: Option<String>,
    pub fetched_at: DateTime<Utc>,
    pub generator_version: String,
    pub attribution: String,
}

#[derive(Debug, Clone)]
pub struct ConvertedFootprint {
    pub name: String,
    pub lcsc: String,
    pub kicad_source: String,
    pub geometry: FootprintGeometry,
    pub source: SourceRecord,
}

#[derive(Debug, Clone)]
pub struct ConvertedSymbol {
    pub name: String,
    pub lcsc: String,
    pub fragment: String,
    pub source: SourceRecord,
}

fn number(value: f64) -> String {
    if !value.is_finite() {
        return "0".to_owned();
    }
    let rounded = (value * 1_000_000.0).round() / 1_000_000.0;
    if rounded == 0.0 {
        return "0".to_owned();
    }
    let mut text = format!("{rounded:.6}");
    while text.ends_with('0') {
        text.pop();
    }
    if text.ends_with('.') {
        text.pop();
    }
    text
}

fn quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

fn provenance(
    doc: &EasyEdaDocument,
    kind: AssetKind,
    lcsc: &str,
    fetched_at: DateTime<Utc>,
) -> SourceRecord {
    SourceRecord {
        lcsc: lcsc.to_owned(),
        asset_kind: kind,
        source: "EasyEDA Pro".to_owned(),
        source_uuid: doc.uuid.clone(),
        source_title: doc.display_title.clone(),
        source_updated_at: doc.updated_at.clone(),
        fetched_at,
        generator_version: PRODUCT_VERSION.to_owned(),
        attribution: "JLCEDA/EasyEDA Official Library（嘉立创EDA/EasyEDA官方库）".to_owned(),
    }
}

/// Build a converted footprint from the raw document.  The returned geometry
/// is already normalized to millimetres with Y down, matching KiCad.
pub fn build_footprint(
    doc: &EasyEdaDocument,
    fields: &AssetFields,
    fetched_at: DateTime<Utc>,
) -> Result<ConvertedFootprint, ConvertError> {
    if doc.doc_type != 4 {
        return Err(ConvertError::UnsupportedDocument(format!(
            "封装文档 docType 应为 4，收到 {}",
            doc.doc_type
        )));
    }
    let parsed = parse_footprint_document(&doc.data_str, &doc.display_title)?;
    let name = format!("LCSC_{}", fields.lcsc);
    let kicad_source = emit_footprint(&name, &parsed, fields)?;
    Ok(ConvertedFootprint {
        name,
        lcsc: fields.lcsc.clone(),
        kicad_source,
        geometry: parsed.geometry.clone(),
        source: provenance(doc, AssetKind::Footprint, &fields.lcsc, fetched_at),
    })
}

/// Build one symbol S-expression fragment from a Pro SYMBOL document.
pub fn build_symbol(
    doc: &EasyEdaDocument,
    fields: &AssetFields,
    fetched_at: DateTime<Utc>,
) -> Result<ConvertedSymbol, ConvertError> {
    if doc.doc_type != 2 {
        return Err(ConvertError::UnsupportedDocument(format!(
            "符号文档 docType 应为 2，收到 {}",
            doc.doc_type
        )));
    }
    let parsed = parse_symbol_document(&doc.data_str, &doc.display_title)?;
    let name = format!("LCSC_{}", fields.lcsc);
    let reference = if fields.reference_prefix.trim().is_empty() {
        parsed.geometry.designator.clone()
    } else {
        normalize_designator_prefix(&fields.reference_prefix)
    };
    let fragment = emit_symbol_fragment(&name, &parsed, fields, &reference)?;
    Ok(ConvertedSymbol {
        name,
        lcsc: fields.lcsc.clone(),
        fragment,
        source: provenance(doc, AssetKind::Symbol, &fields.lcsc, fetched_at),
    })
}

/// Emit a complete single-footprint `.kicad_mod` file using the stable older
/// file version accepted by KiCad 9, 10, and 11.
pub fn emit_footprint(
    name: &str,
    parsed: &FootprintDocument,
    fields: &AssetFields,
) -> Result<String, ConvertError> {
    emit_footprint_with_model(name, parsed, fields, None)
}

/// Emit a `.kicad_mod` file and optionally attach a project-relative 3D model
/// URI (e.g. `${KIPRJMOD}/lcsc-picker/3dmodels/LCSC_C25804.step`).
pub fn emit_footprint_with_model(
    name: &str,
    parsed: &FootprintDocument,
    fields: &AssetFields,
    model_uri: Option<&str>,
) -> Result<String, ConvertError> {
    parsed
        .geometry
        .validate()
        .map_err(|error| ConvertError::InvalidGeometry(error.to_string()))?;
    let has_through_hole = parsed.geometry.pads.iter().any(|pad| pad.is_through_hole());
    let mut out = String::new();
    out.push_str(&format!(
        "(footprint {} (version 20240108) (generator \"lcsc-picker\")\n",
        quote(name)
    ));
    out.push_str("  (layer \"F.Cu\")\n");
    out.push_str(&format!(
        "  (descr {})\n",
        quote(&format!("{}; {} {}", fields.lcsc, fields.mpn, fields.value))
    ));
    out.push_str(&format!(
        "  (tags {})\n",
        quote(&format!("LCSC {} EasyEDA", fields.lcsc))
    ));

    // Use a manageable bounding box for silk/assembly labels and courtyard.
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    );
    for pad in &parsed.geometry.pads {
        let half_w = pad.width_mm / 2.0;
        let half_h = pad.height_mm / 2.0;
        min_x = min_x.min(pad.x_mm - half_w);
        max_x = max_x.max(pad.x_mm + half_w);
        min_y = min_y.min(pad.y_mm - half_h);
        max_y = max_y.max(pad.y_mm + half_h);
    }
    for segment in &parsed.segments {
        min_x = min_x.min(segment.from_mm.0).min(segment.to_mm.0);
        max_x = max_x.max(segment.from_mm.0).max(segment.to_mm.0);
        min_y = min_y.min(segment.from_mm.1).min(segment.to_mm.1);
        max_y = max_y.max(segment.from_mm.1).max(segment.to_mm.1);
    }
    for circle in &parsed.circles {
        let r = ((circle.end_mm.0 - circle.center_mm.0).powi(2)
            + (circle.end_mm.1 - circle.center_mm.1).powi(2))
        .sqrt();
        min_x = min_x.min(circle.center_mm.0 - r);
        max_x = max_x.max(circle.center_mm.0 + r);
        min_y = min_y.min(circle.center_mm.1 - r);
        max_y = max_y.max(circle.center_mm.1 + r);
    }
    for arc in &parsed.arcs {
        for pt in [arc.start_mm, arc.mid_mm, arc.end_mm] {
            min_x = min_x.min(pt.0);
            max_x = max_x.max(pt.0);
            min_y = min_y.min(pt.1);
            max_y = max_y.max(pt.1);
        }
    }
    let ref_y = min_y - 1.0;
    let value_y = max_y + 1.0;
    out.push_str(&format!(
        "  (property \"Reference\" \"REF**\" (at 0 {} 0) (layer \"F.SilkS\") (effects (font (size 1 1) (thickness 0.15))))\n",
        number(ref_y)
    ));
    out.push_str(&format!(
        "  (property \"Value\" {} (at 0 {} 0) (layer \"F.Fab\") (effects (font (size 1 1) (thickness 0.15))))\n",
        quote(&format!("LCSC_{}", fields.lcsc)),
        number(value_y)
    ));
    out.push_str(&format!(
        "  (attr {})\n",
        if has_through_hole {
            "through_hole"
        } else {
            "smd"
        }
    ));
    for segment in &parsed.segments {
        out.push_str(&format!(
            "  (fp_line (start {} {}) (end {} {}) (stroke (width {}) (type solid)) (layer {}))\n",
            number(segment.from_mm.0),
            number(segment.from_mm.1),
            number(segment.to_mm.0),
            number(segment.to_mm.1),
            number(segment.width_mm),
            quote(&segment.kicad_layer)
        ));
    }
    for circle in &parsed.circles {
        let fill = if circle.filled { "solid" } else { "none" };
        out.push_str(&format!(
            "  (fp_circle (center {} {}) (end {} {}) (stroke (width {}) (type solid)) (fill {fill}) (layer {}))\n",
            number(circle.center_mm.0),
            number(circle.center_mm.1),
            number(circle.end_mm.0),
            number(circle.end_mm.1),
            number(circle.width_mm),
            quote(&circle.kicad_layer)
        ));
    }
    for arc in &parsed.arcs {
        out.push_str(&format!(
            "  (fp_arc (start {} {}) (mid {} {}) (end {} {}) (stroke (width {}) (type solid)) (layer {}))\n",
            number(arc.start_mm.0),
            number(arc.start_mm.1),
            number(arc.mid_mm.0),
            number(arc.mid_mm.1),
            number(arc.end_mm.0),
            number(arc.end_mm.1),
            number(arc.width_mm),
            quote(&arc.kicad_layer)
        ));
    }
    // Courtyard derived from all pads and mapped outlines.
    let margin = 0.25;
    out.push_str(&format!(
        "  (fp_rect (start {} {}) (end {} {}) (stroke (width 0.05) (type solid)) (fill no) (layer \"F.CrtYd\"))\n",
        number(min_x - margin),
        number(min_y - margin),
        number(max_x + margin),
        number(max_y + margin)
    ));
    for pad in &parsed.geometry.pads {
        let rotation = number(-pad.rotation_deg);
        let layers = match pad.layer {
            PadLayer::Top => "\"F.Cu\" \"F.Paste\" \"F.Mask\"",
            PadLayer::Bottom => "\"B.Cu\" \"B.Paste\" \"B.Mask\"",
            PadLayer::Multi | PadLayer::Other(_) => "\"*.Cu\" \"*.Mask\"",
        };
        if pad.is_through_hole() {
            let shape = match pad.shape {
                PadShape::Round => "circle",
                PadShape::Ellipse => "oval",
                PadShape::Obb => "roundrect",
                PadShape::Rect | PadShape::Poly => "rect",
            };
            let drill = pad
                .hole_diameter_mm
                .unwrap_or_else(|| pad.width_mm.min(pad.height_mm) * 0.5);
            let drill_clause = match pad.hole_slot_mm {
                Some(slot_len) if slot_len > 0.0 && (slot_len - drill).abs() > 1e-4 => {
                    // Invariant: KiCad `(drill oval x y)` is in the pad's local frame,
                    // so the slot's major axis must align with the pad's major axis
                    // (`height_mm > width_mm` => vertical slot `(d_min, d_max)`).
                    let (d_min, d_max) = if drill <= slot_len {
                        (drill, slot_len)
                    } else {
                        (slot_len, drill)
                    };
                    let (dx, dy) = if pad.height_mm > pad.width_mm + 1e-4 {
                        (d_min, d_max)
                    } else {
                        (d_max, d_min)
                    };
                    format!("(drill oval {} {})", number(dx), number(dy))
                }
                _ => format!("(drill {})", number(drill)),
            };
            let rratio = if pad.shape == PadShape::Obb {
                " (roundrect_rratio 0.25)"
            } else {
                ""
            };
            out.push_str(&format!(
                "  (pad {} thru_hole {} (at {} {} {}) (size {} {}) {drill_clause} (layers {}){rratio})\n",
                quote(&pad.number),
                shape,
                number(pad.x_mm),
                number(pad.y_mm),
                rotation,
                number(pad.width_mm),
                number(pad.height_mm),
                layers
            ));
        } else {
            let shape = match pad.shape {
                PadShape::Round => "circle",
                PadShape::Ellipse => "oval",
                PadShape::Obb => "roundrect",
                PadShape::Rect | PadShape::Poly => "rect",
            };
            let size = if pad.shape == PadShape::Round {
                format!("{} {}", number(pad.width_mm), number(pad.width_mm))
            } else {
                format!("{} {}", number(pad.width_mm), number(pad.height_mm))
            };
            let rratio = if pad.shape == PadShape::Obb {
                " (roundrect_rratio 0.25)"
            } else {
                ""
            };
            out.push_str(&format!(
                "  (pad {} smd {} (at {} {} {}) (size {}) (layers {}){rratio})\n",
                quote(&pad.number),
                shape,
                number(pad.x_mm),
                number(pad.y_mm),
                rotation,
                size,
                layers
            ));
        }
        // Keep all pad numbers visible to downstream validation comments.
        let _ = &pad.number;
    }
    if let Some(uri) = model_uri.filter(|u| !u.trim().is_empty()) {
        let model = parsed.model_3d.clone().unwrap_or_default();
        out.push_str(&format!(
            "  (model {}\n    (offset (xyz {} {} {}))\n    (scale (xyz {} {} {}))\n    (rotate (xyz {} {} {}))\n  )\n",
            quote(uri.trim()),
            number(model.offset_mm.0),
            number(model.offset_mm.1),
            number(model.offset_mm.2),
            number(model.scale.0),
            number(model.scale.1),
            number(model.scale.2),
            number(model.rotate_deg.0),
            number(model.rotate_deg.1),
            number(model.rotate_deg.2),
        ));
    }
    out.push_str(")\n");
    Ok(out)
}

fn electrical_type(raw: &str) -> &'static str {
    match raw.trim().to_ascii_uppercase().as_str() {
        "IN" | "INPUT" => "input",
        "OUT" | "OUTPUT" => "output",
        "IO" | "BIDI" | "BIDIR" => "bidirectional",
        "PWR" | "POWER" | "POWER_IN" => "power_in",
        "OPEN_COLLECTOR" => "open_collector",
        "OPEN_EMITTER" => "open_emitter",
        "TRI_STATE" => "tri_state",
        "NC" | "NO_CONNECT" => "no_connect",
        _ => "passive",
    }
}

fn symbol_property(name: &str, value: &str, x: f64, y: f64, angle: i32, hidden: bool) -> String {
    let hide = if hidden { " (hide yes)" } else { "" };
    format!(
        "    (property {} {}\n      (at {} {} {})\n      (effects (font (size 1.27 1.27)){hide})\n    )\n",
        quote(name),
        quote(value),
        number(x),
        number(y),
        angle
    )
}

/// Emit a single `(symbol "name" ...)` fragment without the outer
/// `(kicad_symbol_lib ...)` wrapper so several fragments can be assembled.
pub fn emit_symbol_fragment(
    name: &str,
    parsed: &SymbolDocument,
    fields: &AssetFields,
    reference_prefix: &str,
) -> Result<String, ConvertError> {
    parsed
        .geometry
        .validate()
        .map_err(|error| ConvertError::InvalidGeometry(error.to_string()))?;
    let mut out = String::new();
    out.push_str(&format!("  (symbol {}\n", quote(name)));
    out.push_str("    (pin_names (offset 1.016))\n");
    out.push_str("    (exclude_from_sim no)\n");
    out.push_str("    (in_bom yes)\n");
    out.push_str("    (on_board yes)\n");
    out.push_str(&symbol_property(
        "Reference",
        reference_prefix,
        0.0,
        2.54,
        0,
        false,
    ));
    out.push_str(&symbol_property(
        "Value",
        &fields.value,
        0.0,
        -2.54,
        0,
        false,
    ));
    out.push_str(&symbol_property(
        "Footprint",
        &fields.footprint,
        0.0,
        0.0,
        0,
        true,
    ));
    out.push_str(&symbol_property(
        "Datasheet",
        &fields.datasheet,
        0.0,
        0.0,
        0,
        true,
    ));
    out.push_str(&symbol_property(
        "Description",
        &fields.description,
        0.0,
        0.0,
        0,
        true,
    ));
    out.push_str(&symbol_property("LCSC", &fields.lcsc, 0.0, 0.0, 0, true));
    out.push_str(&symbol_property("MPN", &fields.mpn, 0.0, 0.0, 0, true));
    out.push_str(&symbol_property(
        "Manufacturer",
        &fields.manufacturer,
        0.0,
        0.0,
        0,
        true,
    ));
    if !fields.datasheet_note.is_empty() {
        out.push_str(&symbol_property(
            "Datasheet_Note",
            &fields.datasheet_note,
            0.0,
            0.0,
            0,
            true,
        ));
    }

    // Body graphics sub-symbol.
    let body_unit = format!("{name}_0_1");
    out.push_str(&format!("    (symbol {}\n", quote(&body_unit)));
    for ((x1, y1), (x2, y2)) in &parsed.body_rects {
        out.push_str(&format!(
            "      (rectangle (start {} {}) (end {} {}) (stroke (width 0.254) (type default)) (fill (type background)))\n",
            number(*x1),
            number(*y2),
            number(*x2),
            number(*y1)
        ));
    }
    for poly in &parsed.body_polylines {
        if poly.points_mm.len() < 2 {
            continue;
        }
        let pts: Vec<String> = poly
            .points_mm
            .iter()
            .map(|(x, y)| format!("(xy {} {})", number(*x), number(*y)))
            .collect();
        let fill = if poly.filled { "outline" } else { "none" };
        out.push_str(&format!(
            "      (polyline (pts {}) (stroke (width 0.254) (type default)) (fill (type {fill})))\n",
            pts.join(" ")
        ));
    }
    for circle in &parsed.body_circles {
        out.push_str(&format!(
            "      (circle (center {} {}) (radius {}) (stroke (width 0.254) (type default)) (fill (type none)))\n",
            number(circle.center_mm.0),
            number(circle.center_mm.1),
            number(circle.radius_mm)
        ));
    }
    for arc in &parsed.body_arcs {
        out.push_str(&format!(
            "      (arc (start {} {}) (mid {} {}) (end {} {}) (stroke (width 0.254) (type default)) (fill (type none)))\n",
            number(arc.start_mm.0),
            number(arc.start_mm.1),
            number(arc.mid_mm.0),
            number(arc.mid_mm.1),
            number(arc.end_mm.0),
            number(arc.end_mm.1)
        ));
    }
    out.push_str("    )\n");
    let is_passive_symbol = matches!(
        reference_prefix.trim().to_ascii_uppercase().as_str(),
        "R" | "C" | "L" | "D"
    ) || (parsed.geometry.pins.len() == 2
        && parsed
            .geometry
            .pins
            .iter()
            .all(|pin| pin.electrical_type.eq_ignore_ascii_case("PASSIVE")));
    let mut unit_groups: std::collections::BTreeMap<u32, Vec<&lcsc_domain::SymbolPin>> =
        std::collections::BTreeMap::new();
    for pin in &parsed.geometry.pins {
        unit_groups.entry(pin.unit.unwrap_or(1)).or_default().push(pin);
    }
    for (unit_idx, pins) in unit_groups {
        let pin_unit = format!("{name}_{unit_idx}_1");
        out.push_str(&format!("    (symbol {}\n", quote(&pin_unit)));
        for pin in pins {
            let name_text = if pin.name.is_empty() {
                "~".to_owned()
            } else {
                pin.name.clone()
            };
            let pin_length = if is_passive_symbol && pin.length_mm > 2.54 {
                2.54
            } else {
                pin.length_mm
            };
            let name_effects = if is_passive_symbol {
                "(effects (font (size 1.27 1.27)) (hide yes))"
            } else {
                "(effects (font (size 1.27 1.27)))"
            };
            out.push_str(&format!(
                "      (pin {} line (at {} {} {}) (length {})\n        (name {} {})\n        (number {} (effects (font (size 1.27 1.27))))\n      )\n",
                electrical_type(&pin.electrical_type),
                number(pin.x_mm),
                number(pin.y_mm),
                number(pin.rotation_deg),
                number(pin_length),
                quote(&name_text),
                name_effects,
                quote(&pin.number)
            ));
        }
        out.push_str("    )\n");
    }
    out.push_str("  )\n");
    Ok(out)
}

/// Wrap ordered symbol fragments into a complete `.kicad_sym` library.
pub fn wrap_symbol_library(fragments: &[String]) -> String {
    let mut out =
        String::from("(kicad_symbol_lib (version 20231120) (generator \"lcsc-picker\")\n");
    for fragment in fragments {
        out.push_str(fragment);
        if !fragment.ends_with('\n') {
            out.push('\n');
        }
    }
    out.push_str(")\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::easyeda::{parse_footprint_document, parse_symbol_document};
    use serde_json::Value;

    fn load_doc(name: &str) -> EasyEdaDocument {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/easyeda")
            .join(name);
        let value: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        EasyEdaDocument {
            uuid: value
                .pointer("/result/uuid")
                .unwrap()
                .as_str()
                .unwrap()
                .into(),
            title: value
                .pointer("/result/title")
                .unwrap()
                .as_str()
                .unwrap()
                .into(),
            display_title: value
                .pointer("/result/display_title")
                .unwrap()
                .as_str()
                .unwrap()
                .into(),
            doc_type: value.pointer("/result/docType").unwrap().as_i64().unwrap() as i32,
            data_str: value
                .pointer("/result/dataStr")
                .unwrap()
                .as_str()
                .unwrap()
                .into(),
            model_3d_uri: value
                .pointer("/result/model_3d/uri")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            updated_at: value
                .pointer("/result/updated_at")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
        }
    }

    fn fields() -> AssetFields {
        AssetFields {
            lcsc: "C25804".into(),
            value: "10kΩ ±1%".into(),
            footprint: "lcsc-picker:LCSC_C25804".into(),
            datasheet: "https://example.invalid/C25804.pdf".into(),
            description: "Thick Film Resistor 10kΩ 100mW 75V".into(),
            mpn: "0603WAF1002T5E".into(),
            manufacturer: "UNI-ROYAL(Uniroyal Elec)".into(),
            reference_prefix: "R".into(),
            datasheet_note: String::new(),
        }
    }

    #[test]
    fn emits_footprint_with_exact_pad_numbers_and_geometry() {
        let doc = load_doc("fp-R0603.json");
        let parsed = parse_footprint_document(&doc.data_str, &doc.display_title).unwrap();
        let text = emit_footprint("LCSC_C25804", &parsed, &fields()).unwrap();
        assert!(text.starts_with("(footprint \"LCSC_C25804\""));
        assert!(text.contains("(pad \"1\" smd rect (at -0.753364 0 0) (size 0.806475 0.864006)"));
        assert!(text.contains("(pad \"2\" smd rect (at 0.753364 0 0)"));
        assert!(text.contains("(layer \"F.SilkS\")"));
        assert!(text.contains("(layer \"F.Fab\")"));
        assert!(text.contains("(layer \"F.CrtYd\")"));
        assert!(text.ends_with(")\n"));
        let opens = text.bytes().filter(|b| *b == b'(').count();
        let closes = text.bytes().filter(|b| *b == b')').count();
        assert_eq!(opens, closes);
    }

    #[test]
    fn emits_symbol_with_required_fields_and_pins() {
        let doc = load_doc("sym-R0603.json");
        let parsed = parse_symbol_document(&doc.data_str, &doc.display_title).unwrap();
        let text = emit_symbol_fragment("LCSC_C25804", &parsed, &fields(), "R").unwrap();
        for token in [
            "\"Reference\" \"R\"",
            "\"Value\" \"10kΩ ±1%\"",
            "\"Footprint\" \"lcsc-picker:LCSC_C25804\"",
            "\"Datasheet\"",
            "\"Description\"",
            "\"LCSC\" \"C25804\"",
            "\"MPN\" \"0603WAF1002T5E\"",
            "\"Manufacturer\" \"UNI-ROYAL(Uniroyal Elec)\"",
        ] {
            assert!(text.contains(token), "missing {token}\n{text}");
        }
        assert!(text.contains("(pin input line (at 5.08 0 180) (length 2.54)"));
        assert!(text.contains("(pin input line (at -5.08 0 0) (length 2.54)"));
        assert!(text.contains("(number \"1\"") && text.contains("(number \"2\""));
        let opens = text.bytes().filter(|b| *b == b'(').count();
        let closes = text.bytes().filter(|b| *b == b')').count();
        assert_eq!(opens, closes);
    }

    #[test]
    fn emits_diode_polyline_circle_arc_and_hides_passive_pin_names() {
        let data_str = [
            "[\"DOCTYPE\",\"SYMBOL\",\"1.1\"]",
            "[\"ATTR\",\"e1\",\"\",\"Designator\",\"D\",0,0,0,0,0,\"st1\",0]",
            "[\"PIN\",\"p1\",1,1,-20,0,20,0,null,0,0]",
            "[\"ATTR\",\"a1\",\"p1\",\"NAME\",\"A\",0,0,0,0,0,\"st1\",0]",
            "[\"ATTR\",\"a2\",\"p1\",\"NUMBER\",\"1\",0,0,0,0,0,\"st1\",0]",
            "[\"ATTR\",\"a3\",\"p1\",\"Pin Type\",\"PASSIVE\",0,0,0,0,0,\"st1\",0]",
            "[\"PIN\",\"p2\",1,1,20,0,20,180,null,0,0]",
            "[\"ATTR\",\"a4\",\"p2\",\"NAME\",\"K\",0,0,0,0,0,\"st1\",0]",
            "[\"ATTR\",\"a5\",\"p2\",\"NUMBER\",\"2\",0,0,0,0,0,\"st1\",0]",
            "[\"ATTR\",\"a6\",\"p2\",\"Pin Type\",\"PASSIVE\",0,0,0,0,0,\"st1\",0]",
            "[\"POLY\",\"g1\",[-5,-5,5,0,-5,5],1,\"st2\",0]",
            "[\"CIRCLE\",\"g2\",0,0,10,\"st2\",0]",
            "[\"ARC\",\"g3\",0,10,5,5,10,0,\"st2\",0]",
        ]
        .join("\n");
        let parsed = parse_symbol_document(&data_str, "1N4148W").unwrap();
        assert_eq!(parsed.body_polylines.len(), 1);
        assert!(parsed.body_polylines[0].filled);
        assert_eq!(parsed.body_circles.len(), 1);
        assert_eq!(parsed.body_arcs.len(), 1);

        let text = emit_symbol_fragment("LCSC_TEST_D", &parsed, &fields(), "D").unwrap();
        assert!(text.contains("(polyline (pts (xy -1.27 -1.27) (xy 1.27 0) (xy -1.27 1.27) (xy -1.27 -1.27)) (stroke (width 0.254) (type default)) (fill (type outline)))"));
        assert!(text.contains("(circle (center 0 0) (radius 2.54)"));
        assert!(text.contains("(arc (start 0 2.54) (mid 1.27 1.27) (end 2.54 0)"));
        assert!(text.contains("(length 2.54)"));
        assert!(text.contains("(effects (font (size 1.27 1.27)) (hide yes))"));
        let opens = text.bytes().filter(|b| *b == b'(').count();
        let closes = text.bytes().filter(|b| *b == b')').count();
        assert_eq!(opens, closes);
    }

    #[test]
    fn source_record_is_traceable() {
        let doc = load_doc("fp-R0603.json");
        let built = build_footprint(
            &doc,
            &fields(),
            DateTime::parse_from_rfc3339("2026-12-18T14:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
        )
        .unwrap();
        assert_eq!(built.source.source_uuid, "b44c1b381d26462586b8a8d9fac22ec8");
        assert_eq!(built.source.generator_version, PRODUCT_VERSION);
        assert_eq!(
            built.source.attribution,
            "JLCEDA/EasyEDA Official Library（嘉立创EDA/EasyEDA官方库）"
        );
    }

    #[test]
    fn library_wrapper_balances_parens() {
        let lib = wrap_symbol_library(&[
            "  (symbol \"A\"\n  )\n".to_owned(),
            "  (symbol \"B\"\n  )\n".to_owned(),
        ]);
        assert!(lib.starts_with("(kicad_symbol_lib"));
        assert_eq!(lib.matches("(symbol \"A\"").count(), 1);
        assert_eq!(lib.matches("(symbol \"B\"").count(), 1);
        assert_eq!(
            lib.bytes().filter(|b| *b == b'(').count(),
            lib.bytes().filter(|b| *b == b')').count()
        );
    }

    #[test]
    fn emits_slot_drill_and_obb_roundrect_and_3d_model() {
        let data = [
            r#"["DOCTYPE","FOOTPRINT","1.8"]"#.to_owned(),
            serde_json::json!([
                "PAD", "e1", 0, "", 12, "1", 0, 0, 0, ["SLOT", 40, 80], ["OVAL", 80, 120, 0], []
            ])
            .to_string(),
            serde_json::json!([
                "PAD", "e2", 0, "", 1, "2", 100, 0, 0, null, ["OBB", 50, 30, 0], []
            ])
            .to_string(),
            serde_json::json!([
                "ATTR", "e3", 0, "", 0, 0, 0, "3D Model Transform", "10,20,0,0,0,90"
            ])
            .to_string(),
        ]
        .join("\n");
        let parsed = parse_footprint_document(&data, "SLOT_CONN").unwrap();
        let text = emit_footprint_with_model(
            "LCSC_C99999",
            &parsed,
            &fields(),
            Some("${KIPRJMOD}/lcsc-picker/3dmodels/LCSC_C99999.step"),
        )
        .unwrap();
        assert!(text.contains("(drill oval 1.016 2.032)"), "{text}");
        assert!(text.contains("smd roundrect"), "{text}");
        assert!(text.contains("(roundrect_rratio 0.25)"), "{text}");
        assert!(text.contains("(model \"${KIPRJMOD}/lcsc-picker/3dmodels/LCSC_C99999.step\""), "{text}");
        assert!(text.contains("(offset (xyz 0.254 -0.508 0))"), "{text}");
        assert!(text.contains("(rotate (xyz 0 0 -90))"), "{text}");
        assert_eq!(
            text.bytes().filter(|b| *b == b'(').count(),
            text.bytes().filter(|b| *b == b')').count()
        );
    }

    #[test]
    fn aligns_slot_drill_major_axis_with_pad_major_axis() {
        // Vertical USB-C shield pad: width < height, EasyEDA supplies [slot_len, drill_d]
        // in reversed order. KiCad drill MUST be vertical (d_min, d_max).
        let data = [
            r#"["DOCTYPE","FOOTPRINT","1.8"]"#.to_owned(),
            serde_json::json!([
                "PAD", "e1", 0, "", 12, "1", 0, 0, 0, ["SLOT", 60, 24], ["OVAL", 40, 88, 0], []
            ])
            .to_string(),
            // Horizontal pad: width > height. KiCad drill MUST be horizontal (d_max, d_min).
            serde_json::json!([
                "PAD", "e2", 0, "", 12, "2", 200, 0, 0, ["SLOT", 24, 60], ["OVAL", 88, 40, 0], []
            ])
            .to_string(),
        ]
        .join("\n");
        let parsed = parse_footprint_document(&data, "USBC_SHIELD").unwrap();
        let text = emit_footprint("LCSC_USBC", &parsed, &fields()).unwrap();
        assert!(
            text.contains("(pad \"1\" thru_hole oval (at 0 0 0) (size 1.016 2.2352) (drill oval 0.6096 1.524)"),
            "{text}"
        );
        assert!(
            text.contains("(pad \"2\" thru_hole oval (at 5.08 0 0) (size 2.2352 1.016) (drill oval 1.524 0.6096)"),
            "{text}"
        );
    }

    #[test]
    fn emits_multi_unit_symbol_subsymbols() {
        let data = [
            r#"["DOCTYPE","SYMBOL","1.1"]"#.to_owned(),
            r#"["PIN","p1",1,null,-10,0,10,0]"#.to_owned(),
            r#"["ATTR","a1","p1","NUMBER","1"]"#.to_owned(),
            r#"["ATTR","a2","p1","NAME","IN1+"]"#.to_owned(),
            r#"["ATTR","a3","p1","Part","A"]"#.to_owned(),
            r#"["PIN","p2",1,null,-10,0,10,0]"#.to_owned(),
            r#"["ATTR","a4","p2","NUMBER","2"]"#.to_owned(),
            r#"["ATTR","a5","p2","NAME","IN2+"]"#.to_owned(),
            r#"["ATTR","a6","p2","Part","B"]"#.to_owned(),
            r#"["PIN","p3",1,null,0,10,10,270]"#.to_owned(),
            r#"["ATTR","a7","p3","NUMBER","8"]"#.to_owned(),
            r#"["ATTR","a8","p3","NAME","VCC"]"#.to_owned(),
            r#"["ATTR","a9","p3","Pin Type","PWR"]"#.to_owned(),
            r#"["ATTR","a10","p3","Part","3"]"#.to_owned(),
        ]
        .join("\n");
        let parsed = parse_symbol_document(&data, "LM358").unwrap();
        let frag = emit_symbol_fragment("LCSC_LM358", &parsed, &fields(), "U").unwrap();
        assert!(frag.contains("(symbol \"LCSC_LM358_1_1\""), "{frag}");
        assert!(frag.contains("(symbol \"LCSC_LM358_2_1\""), "{frag}");
        assert!(frag.contains("(symbol \"LCSC_LM358_3_1\""), "{frag}");
        assert_eq!(
            frag.bytes().filter(|b| *b == b'(').count(),
            frag.bytes().filter(|b| *b == b')').count()
        );
    }

    #[test]
    fn converts_40_pin_connector_without_dropping_pins() {
        let mut lines = vec![r#"["DOCTYPE","FOOTPRINT","1.8"]"#.to_owned()];
        for i in 1..=40 {
            let x = (i as f64) * 50.0;
            lines.push(
                serde_json::json!([
                    "PAD",
                    format!("e{i}"),
                    0,
                    "",
                    1,
                    format!("{i}"),
                    x,
                    0,
                    0,
                    null,
                    ["RECT", 28, 60, 0],
                    []
                ])
                .to_string(),
            );
        }
        let parsed = parse_footprint_document(&lines.join("\n"), "FPC-40P").unwrap();
        assert_eq!(parsed.geometry.pads.len(), 40);
        let text = emit_footprint("LCSC_FPC40", &parsed, &fields()).unwrap();
        assert_eq!(text.matches("(pad ").count(), 40);
    }

    #[test]
    fn emits_native_fp_circle_fill_and_fp_arc_primitives() {
        let data = [
            r#"["DOCTYPE","FOOTPRINT","1.8"]"#.to_owned(),
            serde_json::json!([
                "PAD", "e1", 0, "", 1, "1", -50, 0, 0, null, ["RECT", 40, 40, 0], []
            ])
            .to_string(),
            serde_json::json!([
                "POLY", "g1", 0, "", 3, 6, ["CIRCLE", 0, 0, 40]
            ])
            .to_string(),
            serde_json::json!([
                "FILL", "g2", 0, "", 3, 0, ["CIRCLE", -80, -40, 6]
            ])
            .to_string(),
            serde_json::json!([
                "POLY", "g3", 0, "", 3, 6, [-20, 40, "ARC", 180, 20, 40]
            ])
            .to_string(),
        ]
        .join("\n");
        let parsed = parse_footprint_document(&data, "NATIVE_GFX").unwrap();
        let text = emit_footprint("LCSC_GFX", &parsed, &fields()).unwrap();
        assert!(text.contains("(fp_circle (center 0 0) (end 1.016 0)"), "{text}");
        assert!(text.contains("(fill none)"), "{text}");
        assert!(text.contains("(fill solid)"), "{text}");
        assert!(text.contains("(fp_arc (start "), "{text}");
        assert_eq!(
            text.bytes().filter(|b| *b == b'(').count(),
            text.bytes().filter(|b| *b == b')').count()
        );
    }
}
