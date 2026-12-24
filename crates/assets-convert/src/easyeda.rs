use lcsc_domain::{
    mil_to_mm, normalize_designator_prefix, symbol_unit_to_mm, FootprintGeometry, PadGeometry,
    PadLayer, PadShape, SymbolGeometry, SymbolPin,
};
use serde_json::Value;

use crate::error::ConvertError;

#[derive(Debug, Clone, PartialEq)]
pub struct GraphicSegment {
    pub from_mm: (f64, f64),
    pub to_mm: (f64, f64),
    pub width_mm: f64,
    /// KiCad layer name (`F.SilkS`, `B.SilkS`, `F.Fab`, ...).
    pub kicad_layer: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConductiveGraphic {
    pub kind: &'static str,
    pub points_mm: Vec<(f64, f64)>,
}

/// Embedded 3D model transform extracted from EasyEDA Pro footprint metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct EmbeddedModel3d {
    pub uuid: Option<String>,
    pub title: String,
    /// Offset in KiCad millimetres `(x, y, z)`.
    pub offset_mm: (f64, f64, f64),
    /// Rotation in KiCad degrees `(rx, ry, rz)`.
    pub rotate_deg: (f64, f64, f64),
    /// Scale factor `(sx, sy, sz)`.
    pub scale: (f64, f64, f64),
}

impl Default for EmbeddedModel3d {
    fn default() -> Self {
        Self {
            uuid: None,
            title: String::new(),
            offset_mm: (0.0, 0.0, 0.0),
            rotate_deg: (0.0, 0.0, 0.0),
            scale: (1.0, 1.0, 1.0),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FpCircle {
    pub center_mm: (f64, f64),
    /// Point on the circle circumference (KiCad `fp_circle` `(end x y)`).
    pub end_mm: (f64, f64),
    pub width_mm: f64,
    pub kicad_layer: String,
    pub filled: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FpArc {
    pub start_mm: (f64, f64),
    pub mid_mm: (f64, f64),
    pub end_mm: (f64, f64),
    pub width_mm: f64,
    pub kicad_layer: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FootprintDocument {
    pub title: String,
    pub geometry: FootprintGeometry,
    pub segments: Vec<GraphicSegment>,
    pub circles: Vec<FpCircle>,
    pub arcs: Vec<FpArc>,
    pub designator: Option<String>,
    pub source_attributes: Vec<(String, String)>,
    pub model_3d: Option<EmbeddedModel3d>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SymbolPolyline {
    pub points_mm: Vec<(f64, f64)>,
    pub filled: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SymbolCircle {
    pub center_mm: (f64, f64),
    pub radius_mm: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SymbolArc {
    pub start_mm: (f64, f64),
    pub mid_mm: (f64, f64),
    pub end_mm: (f64, f64),
}

#[derive(Debug, Clone, PartialEq)]
pub struct SymbolDocument {
    pub title: String,
    pub geometry: SymbolGeometry,
    pub body_rects: Vec<((f64, f64), (f64, f64))>,
    pub body_polylines: Vec<SymbolPolyline>,
    pub body_circles: Vec<SymbolCircle>,
    pub body_arcs: Vec<SymbolArc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DocKind {
    Footprint,
    Symbol,
}

fn parse_records(data_str: &str) -> Result<(DocKind, Vec<Value>), ConvertError> {
    let mut kind = None;
    let mut records = Vec::new();
    for (line_no, raw_line) in data_str.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let value: Value = serde_json::from_str(line).map_err(|error| {
            ConvertError::InvalidDocument(format!(
                "dataStr 第 {} 行不是 JSON：{error}",
                line_no + 1
            ))
        })?;
        let array = value.as_array().ok_or_else(|| {
            ConvertError::InvalidDocument(format!("dataStr 第 {} 行不是数组", line_no + 1))
        })?;
        let tag = array.first().and_then(Value::as_str).unwrap_or("");
        if tag == "DOCTYPE" {
            let declared = array.get(1).and_then(Value::as_str).unwrap_or("");
            kind = match declared {
                "FOOTPRINT" => Some(DocKind::Footprint),
                "SYMBOL" => Some(DocKind::Symbol),
                other => {
                    return Err(ConvertError::UnsupportedDocument(format!(
                        "未知 DOCTYPE：{other}"
                    )))
                }
            };
            continue;
        }
        records.push(value);
    }
    let kind = kind.ok_or_else(|| {
        ConvertError::UnsupportedDocument("找不到 DOCTYPE 记录（可能为经典对象格式）".to_owned())
    })?;
    Ok((kind, records))
}

fn i32_at(array: &[Value], index: usize) -> Option<i32> {
    let value = array.get(index)?;
    match value {
        Value::Number(number) => number.as_i64().map(|v| v as i32),
        Value::String(text) => text.parse().ok(),
        _ => None,
    }
}

fn f64_at(array: &[Value], index: usize) -> Option<f64> {
    let value = array.get(index)?;
    match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.parse().ok(),
        _ => None,
    }
}

fn string_at(array: &[Value], index: usize) -> Option<String> {
    match array.get(index)? {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn layer_name(code: i32) -> Option<&'static str> {
    match code {
        3 => Some("F.SilkS"),
        4 => Some("B.SilkS"),
        9 => Some("F.Fab"),
        10 => Some("B.Fab"),
        48 => Some("F.Fab"),
        49 => Some("F.SilkS"),
        _ => None,
    }
}

/// Parse a Pro FOOTPRINT dataStr into normalized millimetres plus mapped
/// outline segments.  Unsupported graphic primitives on non-pad layers are
/// skipped without affecting pads; malformed PAD records reject the document.
pub fn parse_footprint_document(
    data_str: &str,
    display_title: &str,
) -> Result<FootprintDocument, ConvertError> {
    let (kind, records) = parse_records(data_str)?;
    if kind != DocKind::Footprint {
        return Err(ConvertError::UnsupportedDocument(format!(
            "需要 FOOTPRINT 文档，实际为 {kind:?}"
        )));
    }
    let mut pads = Vec::new();
    let mut segments = Vec::new();
    let mut circles = Vec::new();
    let mut arcs = Vec::new();
    let mut designator = None;
    let mut source_attributes = Vec::new();
    let mut model_3d: Option<EmbeddedModel3d> = None;
    for record in &records {
        let Some(array) = record.as_array() else {
            continue;
        };
        let tag = array.first().and_then(Value::as_str).unwrap_or("");
        match tag {
            "PAD" => {
                let number = string_at(array, 5).unwrap_or_default().trim().to_owned();
                let x_mil = f64_at(array, 6)
                    .ok_or_else(|| ConvertError::InvalidDocument("PAD 缺少 x".to_owned()))?;
                let y_mil = f64_at(array, 7)
                    .ok_or_else(|| ConvertError::InvalidDocument("PAD 缺少 y".to_owned()))?;
                let rotation = f64_at(array, 8).unwrap_or(0.0);
                let layer_code = i32_at(array, 4).unwrap_or(1);
                let hole = array.get(9).and_then(Value::as_array);
                let (hole_diameter_mm, hole_slot_mm) = hole
                    .map(|h| {
                        let kind = h
                            .first()
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_ascii_uppercase();
                        if kind.is_empty() || kind == "NULL" {
                            (None, None)
                        } else {
                            // Live Pro documents encode an SMD pad's absent hole as
                            // ["ROUND", 0, 0] rather than null.  A zero diameter is
                            // not a drilled hole; keeping Some(0.0) made every pad
                            // look like a through-hole pad and triggered false
                            // "通孔/表贴类型不一致" hard conflicts on SOT-23/SOIC parts.
                            let d1 = h
                                .get(1)
                                .and_then(Value::as_f64)
                                .map(mil_to_mm)
                                .filter(|d| d.is_finite() && *d > 0.0);
                            let d2 = h
                                .get(2)
                                .and_then(Value::as_f64)
                                .map(mil_to_mm)
                                .filter(|d| d.is_finite() && *d > 0.0);
                            let is_slot = matches!(kind.as_str(), "SLOT" | "OVAL" | "ELLIPSE")
                                || (d1.is_some()
                                    && d2.is_some()
                                    && (d1.unwrap() - d2.unwrap()).abs() > 1e-4);
                            if is_slot {
                                (d1, d2)
                            } else {
                                (d1, None)
                            }
                        }
                    })
                    .unwrap_or((None, None));
                let shape_record = array.get(10).and_then(Value::as_array).ok_or_else(|| {
                    ConvertError::InvalidDocument(format!("PAD {number} 缺少几何数组"))
                })?;
                let shape_name = shape_record
                    .first()
                    .and_then(Value::as_str)
                    .unwrap_or("RECT")
                    .to_ascii_uppercase();
                let (shape, width_mil, height_mil) = match shape_name.as_str() {
                    "RECT" => (
                        PadShape::Rect,
                        shape_record.get(1).and_then(Value::as_f64).unwrap_or(0.0),
                        shape_record.get(2).and_then(Value::as_f64).unwrap_or(0.0),
                    ),
                    "ROUND" | "CIRCLE" => {
                        let diameter = shape_record.get(1).and_then(Value::as_f64).unwrap_or(0.0);
                        (PadShape::Round, diameter, diameter)
                    }
                    "ELLIPSE" | "OVAL" => (
                        PadShape::Ellipse,
                        shape_record.get(1).and_then(Value::as_f64).unwrap_or(0.0),
                        shape_record.get(2).and_then(Value::as_f64).unwrap_or(0.0),
                    ),
                    "POLY" | "POLYGON" => {
                        let points = parse_point_list(
                            shape_record
                                .get(1)
                                .and_then(Value::as_array)
                                .map(Vec::as_slice)
                                .unwrap_or(&[]),
                        );
                        let (min_x, max_x, min_y, max_y) = bounds(&points).ok_or_else(|| {
                            ConvertError::InvalidDocument(format!("PAD {number} 的 POLY 没有顶点"))
                        })?;
                        (PadShape::Poly, max_x - min_x, max_y - min_y)
                    }
                    "OBB" => (
                        PadShape::Obb,
                        shape_record.get(1).and_then(Value::as_f64).unwrap_or(0.0),
                        shape_record.get(2).and_then(Value::as_f64).unwrap_or(0.0),
                    ),
                    other => {
                        return Err(ConvertError::UnsupportedDocument(format!(
                            "暂不支持 PAD 形状 {other}"
                        )))
                    }
                };
                pads.push(PadGeometry {
                    number,
                    x_mm: mil_to_mm(x_mil),
                    y_mm: -mil_to_mm(y_mil),
                    rotation_deg: rotation,
                    width_mm: mil_to_mm(width_mil),
                    height_mm: mil_to_mm(height_mil),
                    shape,
                    layer: PadLayer::from_pro_code(layer_code),
                    hole_diameter_mm,
                    hole_slot_mm,
                });
            }
            "POLY" => {
                let code = i32_at(array, 4).unwrap_or(0);
                if let Some(layer) = layer_name(code) {
                    let width_mm = mil_to_mm(f64_at(array, 5).unwrap_or(0.0).abs()).max(0.05);
                    let Some(points_value) = array.get(6).and_then(Value::as_array) else {
                        continue;
                    };
                    parse_footprint_poly_primitives(
                        points_value,
                        width_mm,
                        layer,
                        false,
                        &mut segments,
                        &mut circles,
                        &mut arcs,
                    );
                }
            }
            "FILL" => {
                let code = i32_at(array, 4).unwrap_or(0);
                if let Some(layer) = layer_name(code) {
                    let width_mm = mil_to_mm(f64_at(array, 5).unwrap_or(0.0).abs()).max(0.05);
                    if let Some(path_value) = array
                        .get(6)
                        .and_then(Value::as_array)
                        .or_else(|| array.get(5).and_then(Value::as_array))
                    {
                        parse_footprint_poly_primitives(
                            path_value,
                            width_mm,
                            layer,
                            true,
                            &mut segments,
                            &mut circles,
                            &mut arcs,
                        );
                    }
                }
            }
            "ATTR" => {
                let key = string_at(array, 7).unwrap_or_default();
                let value = string_at(array, 8).unwrap_or_default();
                if key == "Designator" {
                    designator = Some(normalize_designator_prefix(&value));
                } else if key.eq_ignore_ascii_case("3D Model") && !value.trim().is_empty() {
                    let entry = model_3d.get_or_insert_with(EmbeddedModel3d::default);
                    entry.title = value.clone();
                    source_attributes.push((key, value));
                } else if key.eq_ignore_ascii_case("3D Model Transform")
                    && !value.trim().is_empty()
                {
                    let entry = model_3d.get_or_insert_with(EmbeddedModel3d::default);
                    apply_model_transform_csv(entry, &value);
                    source_attributes.push((key, value));
                } else if !key.is_empty() {
                    source_attributes.push((key, value));
                }
            }
            "3DMODEL" => {
                let entry = model_3d.get_or_insert_with(EmbeddedModel3d::default);
                if let Some(title) = string_at(array, 2).filter(|s| !s.is_empty()) {
                    entry.title = title;
                }
                if let Some(uuid) = string_at(array, 3).filter(|s| !s.is_empty()) {
                    entry.uuid = Some(uuid);
                }
                if let (Some(x), Some(y), Some(z)) =
                    (f64_at(array, 4), f64_at(array, 5), f64_at(array, 6))
                {
                    entry.offset_mm = (mil_to_mm(x), -mil_to_mm(y), mil_to_mm(z));
                }
                if let (Some(rx), Some(ry), Some(rz)) =
                    (f64_at(array, 7), f64_at(array, 8), f64_at(array, 9))
                {
                    entry.rotate_deg = (rx, ry, -rz);
                }
            }
            _ => {}
        }
    }
    let geometry = FootprintGeometry {
        name: display_title.to_owned(),
        pads,
    };
    geometry
        .validate()
        .map_err(|error| ConvertError::InvalidGeometry(error.to_string()))?;
    Ok(FootprintDocument {
        title: display_title.to_owned(),
        geometry,
        segments,
        circles,
        arcs,
        designator,
        source_attributes,
        model_3d,
    })
}

/// Parse EasyEDA `"dx,dy,dz,rx,ry,rz"` transform CSV (offsets in mil, angles in deg)
/// and convert to KiCad right-handed millimetre/degree alignment.
fn apply_model_transform_csv(model: &mut EmbeddedModel3d, csv: &str) {
    let nums: Vec<f64> = csv
        .split([',', ';', ' '])
        .filter(|s| !s.trim().is_empty())
        .filter_map(|s| s.trim().parse::<f64>().ok())
        .collect();
    if nums.len() >= 3 {
        model.offset_mm = (mil_to_mm(nums[0]), -mil_to_mm(nums[1]), mil_to_mm(nums[2]));
    }
    if nums.len() >= 6 {
        model.rotate_deg = (nums[3], nums[4], -nums[5]);
    }
}

fn parse_unit_index(raw: &str) -> Option<u32> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(n) = trimmed.parse::<u32>() {
        return (n >= 1 && n <= 64).then_some(n);
    }
    if trimmed.len() == 1 {
        let ch = trimmed.chars().next()?.to_ascii_uppercase();
        if ch.is_ascii_uppercase() {
            return Some((ch as u8 - b'A') as u32 + 1);
        }
    }
    None
}

/// Parse an EasyEDA Pro FOOTPRINT `POLY` / `FILL` path array into native KiCad
/// primitives: straight segments (`fp_line`), circles (`fp_circle`), and arcs (`fp_arc`).
fn parse_footprint_poly_primitives(
    raw: &[Value],
    width_mm: f64,
    layer: &str,
    filled: bool,
    segments: &mut Vec<GraphicSegment>,
    circles: &mut Vec<FpCircle>,
    arcs: &mut Vec<FpArc>,
) {
    let push_seg = |out: &mut Vec<GraphicSegment>, a: (f64, f64), b: (f64, f64)| {
        if (a.0 - b.0).abs() > 1e-6 || (a.1 - b.1).abs() > 1e-6 {
            out.push(GraphicSegment {
                from_mm: (mil_to_mm(a.0), -mil_to_mm(a.1)),
                to_mm: (mil_to_mm(b.0), -mil_to_mm(b.1)),
                width_mm,
                kicad_layer: layer.to_owned(),
            });
        }
    };
    let push_circle = |out: &mut Vec<FpCircle>, cx: f64, cy: f64, r: f64| {
        let r = r.abs();
        if !r.is_finite() || r <= 1e-6 {
            return;
        }
        out.push(FpCircle {
            center_mm: (mil_to_mm(cx), -mil_to_mm(cy)),
            end_mm: (mil_to_mm(cx + r), -mil_to_mm(cy)),
            width_mm,
            kicad_layer: layer.to_owned(),
            filled,
        });
    };
    let push_arc = |out: &mut Vec<FpArc>,
                    segs: &mut Vec<GraphicSegment>,
                    start: (f64, f64),
                    sweep_deg: f64,
                    end: (f64, f64)| {
        if !sweep_deg.is_finite() || sweep_deg.abs() < 1e-3 {
            push_seg(segs, start, end);
            return;
        }
        let dx = end.0 - start.0;
        let dy = end.1 - start.1;
        let chord = (dx * dx + dy * dy).sqrt();
        if chord <= 1e-6 {
            return;
        }
        let sweep_rad = sweep_deg.to_radians();
        let half = sweep_rad * 0.5;
        let sin_half = half.sin().abs();
        if sin_half <= 1e-6 {
            push_seg(segs, start, end);
            return;
        }
        let radius = chord / (2.0 * sin_half);
        let mx = (start.0 + end.0) * 0.5;
        let my = (start.1 + end.1) * 0.5;
        let dist = (radius * radius - (chord * 0.5).powi(2)).max(0.0).sqrt();
        let sign = if sweep_rad >= 0.0 { 1.0 } else { -1.0 };
        let nx = -dy / chord * sign;
        let ny = dx / chord * sign;
        let (cx, cy) = if sweep_deg.abs() <= 180.0 {
            (mx + nx * dist, my + ny * dist)
        } else {
            (mx - nx * dist, my - ny * dist)
        };
        let start_angle = (start.1 - cy).atan2(start.0 - cx);
        let mid_angle = start_angle + sweep_rad * 0.5;
        let mid = (cx + radius * mid_angle.cos(), cy + radius * mid_angle.sin());
        out.push(FpArc {
            start_mm: (mil_to_mm(start.0), -mil_to_mm(start.1)),
            mid_mm: (mil_to_mm(mid.0), -mil_to_mm(mid.1)),
            end_mm: (mil_to_mm(end.0), -mil_to_mm(end.1)),
            width_mm,
            kicad_layer: layer.to_owned(),
        });
    };

    if let Some(cmd) = raw.first().and_then(Value::as_str) {
        match cmd.to_ascii_uppercase().as_str() {
            "CIRCLE" => {
                if let (Some(cx), Some(cy), Some(r)) = (
                    raw.get(1).and_then(Value::as_f64),
                    raw.get(2).and_then(Value::as_f64),
                    raw.get(3).and_then(Value::as_f64),
                ) {
                    push_circle(circles, cx, cy, r);
                }
                return;
            }
            "R" => {
                if let (Some(x), Some(y), Some(w), Some(h)) = (
                    raw.get(1).and_then(Value::as_f64),
                    raw.get(2).and_then(Value::as_f64),
                    raw.get(3).and_then(Value::as_f64),
                    raw.get(4).and_then(Value::as_f64),
                ) {
                    let p0 = (x, y);
                    let p1 = (x + w, y);
                    let p2 = (x + w, y - h);
                    let p3 = (x, y - h);
                    push_seg(segments, p0, p1);
                    push_seg(segments, p1, p2);
                    push_seg(segments, p2, p3);
                    push_seg(segments, p3, p0);
                }
                return;
            }
            _ => {}
        }
    }

    let mut i = 0;
    let mut current: Option<(f64, f64)> = None;
    let mut mode = "L";
    while i < raw.len() {
        if let Some(cmd) = raw[i].as_str() {
            match cmd.to_ascii_uppercase().as_str() {
                "L" => {
                    mode = "L";
                    i += 1;
                    continue;
                }
                "ARC" => {
                    if let (Some(start), Some(deg), Some(ex), Some(ey)) = (
                        current,
                        raw.get(i + 1).and_then(Value::as_f64),
                        raw.get(i + 2).and_then(Value::as_f64),
                        raw.get(i + 3).and_then(Value::as_f64),
                    ) {
                        push_arc(arcs, segments, start, deg, (ex, ey));
                        current = Some((ex, ey));
                        i += 4;
                        continue;
                    }
                    break;
                }
                _ => break,
            }
        }
        if let (Some(x), Some(y)) = (
            raw.get(i).and_then(Value::as_f64),
            raw.get(i + 1).and_then(Value::as_f64),
        ) {
            let next = (x, y);
            if mode == "L" {
                if let Some(prev) = current {
                    push_seg(segments, prev, next);
                }
            }
            current = Some(next);
            i += 2;
        } else {
            break;
        }
    }
}

fn parse_point_list(raw: &[Value]) -> Vec<(f64, f64)> {
    let mut numbers = Vec::new();
    for value in raw {
        match value {
            Value::Number(number) => {
                if let Some(number) = number.as_f64() {
                    numbers.push(number);
                }
            }
            Value::Array(inner) => {
                if inner.len() >= 2 {
                    if let (Some(x), Some(y)) = (inner[0].as_f64(), inner[1].as_f64()) {
                        numbers.push(x);
                        numbers.push(y);
                    }
                }
            }
            _ => {}
        }
    }
    numbers
        .chunks_exact(2)
        .map(|pair| (pair[0], pair[1]))
        .collect()
}

fn bounds(points: &[(f64, f64)]) -> Option<(f64, f64, f64, f64)> {
    let first = *points.first()?;
    let mut min_x = first.0;
    let mut max_x = first.0;
    let mut min_y = first.1;
    let mut max_y = first.1;
    for &(x, y) in points {
        min_x = min_x.min(x);
        max_x = max_x.max(x);
        min_y = min_y.min(y);
        max_y = max_y.max(y);
    }
    Some((min_x, max_x, min_y, max_y))
}

/// Parse a Pro SYMBOL dataStr.  Coordinates use the traditional 10 mil drawing
/// unit; pin NUMBER attributes are authoritative for the pin-number set.
pub fn parse_symbol_document(
    data_str: &str,
    display_title: &str,
) -> Result<SymbolDocument, ConvertError> {
    let (kind, records) = parse_records(data_str)?;
    if kind != DocKind::Symbol {
        return Err(ConvertError::UnsupportedDocument(format!(
            "需要 SYMBOL 文档，实际为 {kind:?}"
        )));
    }
    let mut raw_pins: Vec<(String, f64, f64, f64, f64)> = Vec::new();
    let mut names: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    let mut numbers: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    let mut electrical: std::collections::BTreeMap<String, String> =
        std::collections::BTreeMap::new();
    let mut units: std::collections::BTreeMap<String, u32> = std::collections::BTreeMap::new();
    let mut designator = String::new();
    let mut body_rects = Vec::new();
    let mut body_polylines = Vec::new();
    let mut body_circles = Vec::new();
    let mut body_arcs = Vec::new();
    for record in &records {
        let Some(array) = record.as_array() else {
            continue;
        };
        let tag = array.first().and_then(Value::as_str).unwrap_or("");
        match tag {
            "PIN" => {
                let id = string_at(array, 1).unwrap_or_default();
                let x = f64_at(array, 4).unwrap_or(0.0);
                let y = f64_at(array, 5).unwrap_or(0.0);
                let length = f64_at(array, 6).unwrap_or(0.0);
                let rotation = f64_at(array, 7).unwrap_or(0.0);
                raw_pins.push((id, x, y, length, rotation));
            }
            "ATTR" => {
                let pin_id = string_at(array, 2).unwrap_or_default();
                let key = string_at(array, 3).unwrap_or_default();
                let value = string_at(array, 4).unwrap_or_default();
                match key.as_str() {
                    "Designator" if !value.trim().is_empty() => {
                        designator = normalize_designator_prefix(&value)
                    }
                    "NAME" => {
                        names.insert(pin_id, value);
                    }
                    "NUMBER" => {
                        numbers.insert(pin_id, value);
                    }
                    "Pin Type" => {
                        electrical.insert(pin_id, value);
                    }
                    "Part" | "PART" | "Unit" | "UNIT" => {
                        if let Some(u) = parse_unit_index(&value) {
                            units.insert(pin_id, u);
                        }
                    }
                    _ => {}
                }
            }
            "RECT" => {
                // RECT,id,x1,y1,x2,y2,... in symbol drawing units.
                if let (Some(x1), Some(y1), Some(x2), Some(y2)) = (
                    f64_at(array, 2),
                    f64_at(array, 3),
                    f64_at(array, 4),
                    f64_at(array, 5),
                ) {
                    body_rects.push((
                        (symbol_unit_to_mm(x1.min(x2)), symbol_unit_to_mm(y1.min(y2))),
                        (symbol_unit_to_mm(x1.max(x2)), symbol_unit_to_mm(y1.max(y2))),
                    ));
                }
            }
            "POLY" => {
                let points_value = array
                    .get(2)
                    .and_then(Value::as_array)
                    .or_else(|| array.get(6).and_then(Value::as_array));
                if let Some(points_value) = points_value {
                    let mut points_mm: Vec<(f64, f64)> = parse_point_list(points_value)
                        .into_iter()
                        .map(|(x, y)| (symbol_unit_to_mm(x), symbol_unit_to_mm(y)))
                        .collect();
                    points_mm.dedup();
                    if points_mm.len() >= 2 {
                        let explicit_closed = i32_at(array, 3) == Some(1);
                        let implicit_closed =
                            points_mm.len() >= 3 && points_mm.first() == points_mm.last();
                        let closed = explicit_closed || implicit_closed;
                        if closed && points_mm.first() != points_mm.last() {
                            points_mm.push(points_mm[0]);
                        }
                        let vertex_count = if closed && points_mm.first() == points_mm.last() {
                            points_mm.len().saturating_sub(1)
                        } else {
                            points_mm.len()
                        };
                        let filled = closed && vertex_count == 3;
                        body_polylines.push(SymbolPolyline { points_mm, filled });
                    }
                }
            }
            "CIRCLE" => {
                if let (Some(cx), Some(cy), Some(r)) =
                    (f64_at(array, 2), f64_at(array, 3), f64_at(array, 4))
                {
                    let radius_mm = symbol_unit_to_mm(r).abs();
                    if radius_mm > 0.0 {
                        body_circles.push(SymbolCircle {
                            center_mm: (symbol_unit_to_mm(cx), symbol_unit_to_mm(cy)),
                            radius_mm,
                        });
                    }
                }
            }
            "ARC" => {
                if let (Some(x1), Some(y1), Some(xm), Some(ym), Some(x2), Some(y2)) = (
                    f64_at(array, 2),
                    f64_at(array, 3),
                    f64_at(array, 4),
                    f64_at(array, 5),
                    f64_at(array, 6),
                    f64_at(array, 7),
                ) {
                    body_arcs.push(SymbolArc {
                        start_mm: (symbol_unit_to_mm(x1), symbol_unit_to_mm(y1)),
                        mid_mm: (symbol_unit_to_mm(xm), symbol_unit_to_mm(ym)),
                        end_mm: (symbol_unit_to_mm(x2), symbol_unit_to_mm(y2)),
                    });
                } else if let (Some(cx), Some(cy), Some(r), Some(start_deg), Some(end_deg)) = (
                    f64_at(array, 2),
                    f64_at(array, 3),
                    f64_at(array, 4),
                    f64_at(array, 5),
                    f64_at(array, 6),
                ) {
                    let r_mm = symbol_unit_to_mm(r).abs();
                    if r_mm > 0.0 {
                        let cx_mm = symbol_unit_to_mm(cx);
                        let cy_mm = symbol_unit_to_mm(cy);
                        let mid_deg = (start_deg + end_deg) * 0.5;
                        let pt = |deg: f64| -> (f64, f64) {
                            let rad = deg.to_radians();
                            (cx_mm + r_mm * rad.cos(), cy_mm + r_mm * rad.sin())
                        };
                        body_arcs.push(SymbolArc {
                            start_mm: pt(start_deg),
                            mid_mm: pt(mid_deg),
                            end_mm: pt(end_deg),
                        });
                    }
                }
            }
            _ => {}
        }
    }
    let mut pins = Vec::new();
    for (id, x, y, length, rotation) in raw_pins {
        let Some(number) = numbers.get(&id).cloned() else {
            continue; // Unnumbered pins are intentionally omitted per API.md.
        };
        if number.trim().is_empty() {
            continue;
        }
        let name = names.get(&id).cloned().unwrap_or_else(|| "~".to_owned());
        let electrical_type = electrical
            .get(&id)
            .cloned()
            .unwrap_or_else(|| "PASSIVE".to_owned());
        let unit = units.get(&id).copied();
        pins.push(SymbolPin {
            number,
            name,
            electrical_type,
            x_mm: symbol_unit_to_mm(x),
            y_mm: symbol_unit_to_mm(y),
            rotation_deg: rotation,
            length_mm: symbol_unit_to_mm(length),
            unit,
        });
    }
    if pins.is_empty() {
        return Err(ConvertError::InvalidGeometry(format!(
            "EasyEDA 符号 {display_title} 没有带 NUMBER 的引脚"
        )));
    }
    let geometry = SymbolGeometry {
        name: display_title.to_owned(),
        designator: if designator.is_empty() {
            "U".to_owned()
        } else {
            designator
        },
        pins,
    };
    geometry
        .validate()
        .map_err(|error| ConvertError::InvalidGeometry(error.to_string()))?;
    Ok(SymbolDocument {
        title: display_title.to_owned(),
        geometry,
        body_rects,
        body_polylines,
        body_circles,
        body_arcs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn load_doc(name: &str) -> lcsc_domain::EasyEdaDocument {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/easyeda")
            .join(name);
        let value: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        lcsc_domain::EasyEdaDocument {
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
            model_3d_uri: None,
            updated_at: None,
        }
    }

    #[test]
    fn parses_real_r0603_footprint() {
        let doc = load_doc("fp-R0603.json");
        let parsed = parse_footprint_document(&doc.data_str, &doc.display_title).unwrap();
        assert_eq!(parsed.geometry.name, "R0603");
        assert_eq!(parsed.geometry.pads.len(), 2);
        let p1 = parsed
            .geometry
            .pads
            .iter()
            .find(|p| p.number == "1")
            .unwrap();
        let p2 = parsed
            .geometry
            .pads
            .iter()
            .find(|p| p.number == "2")
            .unwrap();
        assert!((p1.x_mm + 0.753364).abs() < 1e-6);
        assert!((p2.x_mm - 0.753364).abs() < 1e-6);
        assert!((p1.width_mm - 0.8064754).abs() < 1e-6);
        assert!((p1.height_mm - 0.8640064).abs() < 1e-6);
        assert!(p1.hole_diameter_mm.is_none());
        assert_eq!(p1.shape, PadShape::Rect);
        assert!(parsed.segments.iter().any(|s| s.kicad_layer == "F.SilkS"));
        assert!(parsed.segments.iter().any(|s| s.kicad_layer == "F.Fab"));
    }

    #[test]
    fn parses_real_r_symbol_and_flips_to_kicad_units() {
        let doc = load_doc("sym-R0603.json");
        let parsed = parse_symbol_document(&doc.data_str, &doc.display_title).unwrap();
        assert_eq!(parsed.geometry.pins.len(), 2);
        let p1 = parsed
            .geometry
            .pins
            .iter()
            .find(|p| p.number == "1")
            .unwrap();
        let p2 = parsed
            .geometry
            .pins
            .iter()
            .find(|p| p.number == "2")
            .unwrap();
        assert_eq!(p1.name, "1");
        assert_eq!(p2.name, "2");
        assert!((p2.x_mm - 5.08).abs() < 1e-9);
        assert_eq!(p2.rotation_deg, 180.0);
        assert!((p2.length_mm - 2.54).abs() < 1e-9);
        assert_eq!(parsed.body_rects.len(), 1);
        assert_eq!(parsed.body_rects[0], ((-2.54, -1.016), (2.54, 1.016)));
    }

    #[test]
    fn rejects_malformed_and_wrong_doctype() {
        assert!(matches!(
            parse_footprint_document("not json", "x").unwrap_err(),
            ConvertError::InvalidDocument(_)
        ));
        let symbol = load_doc("sym-R0603.json");
        let parsed = parse_symbol_document(&symbol.data_str, &symbol.display_title).unwrap();
        assert_eq!(parsed.geometry.pins[0].electrical_type, "IN");
        let symbol_as_fp = parse_footprint_document(&symbol.data_str, "x").unwrap_err();
        assert!(matches!(symbol_as_fp, ConvertError::UnsupportedDocument(_)));
    }

    #[test]
    fn duplicate_pad_numbers_are_rejected() {
        let data = [
            r#"["DOCTYPE","FOOTPRINT","1.8"]"#.to_owned(),
            json!([
                "PAD",
                "e1",
                0,
                "",
                1,
                "1",
                0,
                0,
                0,
                null,
                ["RECT", 10, 10, 0],
                []
            ])
            .to_string(),
            json!([
                "PAD",
                "e2",
                0,
                "",
                1,
                "01",
                100,
                0,
                0,
                null,
                ["RECT", 10, 10, 0],
                []
            ])
            .to_string(),
        ]
        .join("\n");
        let err = parse_footprint_document(&data, "dup").unwrap_err();
        assert!(matches!(err, ConvertError::InvalidGeometry(_)));
    }

    fn footprint_with_hole(hole: Value) -> String {
        let mut lines = vec![r#"["DOCTYPE","FOOTPRINT","1.8"]"#.to_owned()];
        for (number, x) in [("1", 0.0), ("2", 100.0)] {
            lines.push(
                json!([
                    "PAD",
                    format!("e{number}"),
                    0,
                    "",
                    1,
                    number,
                    x,
                    0.0,
                    0,
                    hole,
                    ["RECT", 40.0, 20.0, 0],
                    []
                ])
                .to_string(),
            );
        }
        lines.join("\n")
    }

    #[test]
    fn zero_diameter_hole_marker_is_not_a_through_hole() {
        // Live 2026-12-19 Pro docs for C2132/C7426 place ["ROUND",0,0] in
        // the hole slot of SMD pads.  It must not mark the pad as drilled.
        let smd = parse_footprint_document(
            &footprint_with_hole(json!(["ROUND", 0, 0])),
            "SOT-23-3_L2.9-W1.6-P1.90-LS2.8-BR",
        )
        .unwrap();
        assert_eq!(smd.geometry.pads.len(), 2);
        for pad in &smd.geometry.pads {
            assert_eq!(pad.layer, PadLayer::Top);
            assert!(pad.hole_diameter_mm.is_none(), "{pad:?}");
            assert!(!pad.is_through_hole(), "{pad:?}");
        }

        let drilled =
            parse_footprint_document(&footprint_with_hole(json!(["ROUND", 20, 20])), "header")
                .unwrap();
        for pad in &drilled.geometry.pads {
            let diameter = pad.hole_diameter_mm.expect("positive hole is retained");
            assert!((diameter - 0.508).abs() < 1e-9, "{pad:?}");
            assert!(pad.is_through_hole());
        }
    }

    #[test]
    fn poly_arc_and_circle_commands_emit_native_primitives() {
        let arc_raw: Vec<Value> = serde_json::from_value(json!([
            -59.995, -90.0, "ARC", 180.0, -69.995, -90.0, "ARC", 180.0, -59.995, -90.0
        ]))
        .unwrap();
        let (mut segs, mut circles, mut arcs) = (Vec::new(), Vec::new(), Vec::new());
        parse_footprint_poly_primitives(
            &arc_raw,
            0.15,
            "F.SilkS",
            false,
            &mut segs,
            &mut circles,
            &mut arcs,
        );
        assert_eq!(arcs.len(), 2);
        for arc in &arcs {
            for (x, y) in [arc.start_mm, arc.mid_mm, arc.end_mm] {
                assert!(x.abs() < 2.5, "stray x={x}");
                assert!(y.abs() < 3.0, "stray y={y}");
            }
        }

        let circle_raw: Vec<Value> =
            serde_json::from_value(json!(["CIRCLE", -98.75, 49.21, 3.937])).unwrap();
        let (mut segs2, mut circles2, mut arcs2) = (Vec::new(), Vec::new(), Vec::new());
        parse_footprint_poly_primitives(
            &circle_raw,
            0.15,
            "F.SilkS",
            true,
            &mut segs2,
            &mut circles2,
            &mut arcs2,
        );
        assert_eq!(circles2.len(), 1);
        assert!(circles2[0].filled);
    }
}
