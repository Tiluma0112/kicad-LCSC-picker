//! Package-name identity normalisation for the native KiCad match fast lane.
//!
//! Package names are hints, never proof.  A canonical identity can make a
//! native candidate eligible for the fast lane only after pad count, mounting
//! type, row spacing, pitch, and category all agree with the EasyEDA geometry.

use serde::{Deserialize, Serialize};

use crate::{normalize_package, FootprintGeometry};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ComponentCategory {
    Resistor,
    Capacitor,
    Inductor,
    Diode,
    Transistor,
    IntegratedCircuit,
    Crystal,
    Connector,
    Other,
    #[default]
    Unknown,
}

impl ComponentCategory {
    pub fn from_designator(raw: &str) -> Self {
        match crate::normalize_designator_prefix(raw).as_str() {
            "R" => Self::Resistor,
            "C" => Self::Capacitor,
            "L" => Self::Inductor,
            "D" | "LED" | "ZD" => Self::Diode,
            "Q" | "M" | "T" => Self::Transistor,
            "U" | "IC" => Self::IntegratedCircuit,
            "Y" | "X" => Self::Crystal,
            "J" | "P" | "CN" => Self::Connector,
            "" => Self::Unknown,
            _ => Self::Other,
        }
    }

    pub fn inferred_from_text(raw: &str) -> Self {
        let upper = raw.trim().to_ascii_uppercase();
        if upper.contains("RESISTOR") {
            return Self::Resistor;
        }
        if upper.contains("CAPACITOR") || upper.contains("MLCC") {
            return Self::Capacitor;
        }
        if upper.contains("INDUCTOR") {
            return Self::Inductor;
        }
        if upper.contains("CRYSTAL") || upper.contains("OSCILLATOR") {
            return Self::Crystal;
        }
        if upper.contains("CONNECTOR") || upper.starts_with("CONN") {
            return Self::Connector;
        }
        if upper.starts_with("LED") || upper.starts_with("DIODE") {
            return Self::Diode;
        }
        if upper.contains("TRANSISTOR") {
            return Self::Transistor;
        }
        // Chip footprint names such as R0603 / R_0603_1608Metric, C0603, L0402.
        let normalized: String = upper
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect();
        if normalized.starts_with("R0")
            || normalized.starts_with("R1")
            || normalized.starts_with("R2")
        {
            Self::Resistor
        } else if normalized.starts_with("C0")
            || normalized.starts_with("C1")
            || normalized.starts_with("C2")
        {
            Self::Capacitor
        } else if normalized.starts_with("L0")
            || normalized.starts_with("L1")
            || normalized.starts_with("L2")
        {
            Self::Inductor
        } else {
            Self::Unknown
        }
    }

    pub fn category_from_library(library: &str) -> Self {
        let lower = library.to_ascii_lowercase();
        if lower.contains("resistor") {
            Self::Resistor
        } else if lower.contains("capacitor") {
            Self::Capacitor
        } else if lower.contains("inductor") {
            Self::Inductor
        } else if lower.contains("diode") {
            Self::Diode
        } else if lower.contains("transistor") {
            Self::Transistor
        } else if lower.contains("crystal") || lower.contains("oscillator") {
            Self::Crystal
        } else if lower.contains("connector") {
            Self::Connector
        } else {
            Self::Unknown
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Resistor => "Resistor",
            Self::Capacitor => "Capacitor",
            Self::Inductor => "Inductor",
            Self::Diode => "Diode",
            Self::Transistor => "Transistor",
            Self::IntegratedCircuit => "IntegratedCircuit",
            Self::Crystal => "Crystal",
            Self::Connector => "Connector",
            Self::Other => "Other",
            Self::Unknown => "Unknown",
        }
    }

    fn chip_letter(self) -> Option<char> {
        match self {
            Self::Resistor => Some('R'),
            Self::Capacitor => Some('C'),
            Self::Inductor => Some('L'),
            Self::Diode => Some('D'),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PackageFamily {
    Chip,
    SmallOutline,
    ThinSmallOutline,
    MiniSmallOutline,
    ShrinkSmallOutline,
    VeryThinShrinkSmallOutline,
    Sot,
    Sot23,
    Sod,
    MoldedDiode,
    QuadFlatNoLead,
    QuadFlat,
    GridArray,
    Dip,
    Sip,
    ToThroughHole,
    PinHeader,
    #[default]
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mounting {
    Smd,
    ThroughHole,
    Mixed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PackageGeometryMetrics {
    pub pin_count: usize,
    pub mounting: Mounting,
    /// Centre-to-centre pitch along the pin progression axis.
    pub pitch_mm: Option<f64>,
    /// Distance between the centre lines of the two pad rows.
    pub row_spacing_mm: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PackageIdentity {
    pub raw: String,
    pub family: PackageFamily,
    pub category: ComponentCategory,
    pub pins: Option<u32>,
    pub chip_imperial: Option<String>,
    pub chip_metric: Option<String>,
    pub outline_token: Option<String>,
    pub name_pitch_mm: Option<f64>,
    pub body_size_mm: Option<(f64, f64)>,
    pub exposed_pad_hint: bool,
    pub geometry: PackageGeometryMetrics,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PackageCompatibility {
    pub alias_compatible: bool,
    pub canonical_fast_path: bool,
    pub description: String,
}

impl PackageGeometryMetrics {
    pub fn from_footprint(geometry: &FootprintGeometry) -> Self {
        let pin_count = geometry.pads.len();
        let th_count = geometry
            .pads
            .iter()
            .filter(|pad| pad.is_through_hole())
            .count();
        let mounting = if th_count == 0 {
            Mounting::Smd
        } else if th_count == pin_count {
            Mounting::ThroughHole
        } else {
            Mounting::Mixed
        };
        let (pitch_mm, row_spacing_mm) = if pin_count >= 4 {
            analyze_two_row_layout(geometry).unwrap_or((None, None))
        } else {
            (None, None)
        };
        Self {
            pin_count,
            mounting,
            pitch_mm,
            row_spacing_mm,
        }
    }
}

fn analyze_two_row_layout(geometry: &FootprintGeometry) -> Option<(Option<f64>, Option<f64>)> {
    let candidates = [
        row_layout_metrics(geometry, 0, 1),
        row_layout_metrics(geometry, 1, 0),
    ];
    let mut best: Option<(f64, f64)> = None;
    for candidate in candidates.into_iter().flatten() {
        if best.is_none() || candidate.1 > best.map(|v| v.1).unwrap_or(0.0) {
            best = Some(candidate);
        }
    }
    best.map(|(pitch, spacing)| (Some(pitch), Some(spacing)))
}

/// Return (pitch along progression axis, row-centre spacing) when pads form
/// two consistent rows/columns.  Works for either 0/90/180-degree placement.
fn row_layout_metrics(
    geometry: &FootprintGeometry,
    row_axis: usize,
    progression_axis: usize,
) -> Option<(f64, f64)> {
    let mut points: Vec<(f64, f64)> = geometry
        .pads
        .iter()
        .map(|pad| {
            if row_axis == 0 {
                (pad.x_mm, pad.y_mm)
            } else {
                (pad.y_mm, pad.x_mm)
            }
        })
        .collect();
    if points.len() < 4 {
        return None;
    }
    points.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let (mut split_index, mut max_gap) = (0usize, 0.0_f64);
    for index in 1..points.len() {
        let gap = points[index].0 - points[index - 1].0;
        if gap > max_gap {
            max_gap = gap;
            split_index = index;
        }
    }
    if max_gap < 0.25 || split_index == 0 || split_index >= points.len() {
        return None;
    }
    let lower = &points[..split_index];
    let upper = &points[split_index..];
    if lower.len() < 2 || upper.len() < 2 {
        return None;
    }
    let lower_row = lower.iter().map(|p| p.0).sum::<f64>() / lower.len() as f64;
    let upper_row = upper.iter().map(|p| p.0).sum::<f64>() / upper.len() as f64;
    let row_spacing = (upper_row - lower_row).abs();
    let mut diffs = Vec::new();
    for group in [lower, upper] {
        let mut progression: Vec<f64> = group.iter().map(|p| p.1).collect();
        progression.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        for pair in progression.windows(2) {
            let diff = (pair[1] - pair[0]).abs();
            if diff > 0.05 {
                diffs.push(diff);
            }
        }
    }
    if diffs.is_empty() {
        return None;
    }
    let min = diffs.iter().copied().fold(f64::INFINITY, f64::min);
    let max = diffs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    if max - min > 0.12 {
        return None;
    }
    let pitch = diffs.iter().sum::<f64>() / diffs.len() as f64;
    let _ = progression_axis;
    Some((pitch, row_spacing))
}

fn tokenize(raw: &str) -> Vec<String> {
    raw.split(|c: char| !(c.is_ascii_alphanumeric() || c == '.'))
        .filter(|token| !token.is_empty())
        .map(|token| token.to_ascii_uppercase())
        .collect()
}

fn parse_leading_number(text: &str) -> Option<f64> {
    let bytes = text.as_bytes();
    let mut end = 0;
    let mut dot = false;
    while end < bytes.len() {
        let byte = bytes[end];
        if byte.is_ascii_digit() {
            end += 1;
        } else if byte == b'.' && !dot {
            dot = true;
            end += 1;
        } else {
            break;
        }
    }
    if end == 0 {
        None
    } else {
        text[..end].parse().ok()
    }
}

fn prefix_family(token: &str) -> Option<(PackageFamily, &'static str, &str)> {
    for (prefix, family) in [
        ("TSSOP", PackageFamily::ThinSmallOutline),
        ("VSSOP", PackageFamily::VeryThinShrinkSmallOutline),
        ("MSOP", PackageFamily::MiniSmallOutline),
        ("SSOP", PackageFamily::ShrinkSmallOutline),
        ("SOIC", PackageFamily::SmallOutline),
        ("SOP", PackageFamily::SmallOutline),
        ("SOT", PackageFamily::Sot),
        ("UFQFN", PackageFamily::QuadFlatNoLead),
        ("VQFN", PackageFamily::QuadFlatNoLead),
        ("WQFN", PackageFamily::QuadFlatNoLead),
        ("QFN", PackageFamily::QuadFlatNoLead),
        ("DFN", PackageFamily::QuadFlatNoLead),
        ("WSON", PackageFamily::QuadFlatNoLead),
        ("VSON", PackageFamily::QuadFlatNoLead),
        ("LQFP", PackageFamily::QuadFlat),
        ("TQFP", PackageFamily::QuadFlat),
        ("MQFP", PackageFamily::QuadFlat),
        ("QFP", PackageFamily::QuadFlat),
        ("TFBGA", PackageFamily::GridArray),
        ("VFBGA", PackageFamily::GridArray),
        ("FBGA", PackageFamily::GridArray),
        ("WLCSP", PackageFamily::GridArray),
        ("BGA", PackageFamily::GridArray),
    ] {
        if let Some(rest) = token.strip_prefix(prefix) {
            // SOP/SOIC/SO may be followed by a pin count directly; a longer
            // unrelated word must not match.
            if rest.is_empty() || rest.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                return Some((family, prefix, rest));
            }
        }
    }
    if let Some(rest) = token.strip_prefix("SO") {
        if rest.is_empty() || rest.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            return Some((PackageFamily::SmallOutline, "SO", rest));
        }
    }
    None
}

fn parse_small_outline(
    tokens: &[String],
) -> Option<(PackageFamily, &'static str, Option<u32>, Option<f64>)> {
    let first = tokens.first()?;
    let (family, prefix, rest) = prefix_family(first)?;
    let mut pins = None;
    if !rest.is_empty() {
        pins = rest.parse::<u32>().ok();
    }
    if pins.is_none() {
        for token in tokens.iter().skip(1) {
            if let Ok(value) = token.parse::<u32>() {
                pins = Some(value);
                break;
            }
            if let Some(value) = parse_leading_number(token) {
                if value.fract() == 0.0 {
                    pins = Some(value as u32);
                    break;
                }
            }
        }
    }
    let pitch = tokens.iter().skip(1).find_map(|token| {
        token
            .strip_prefix('P')
            .and_then(parse_leading_number)
            .filter(|v| *v > 0.0)
    });
    Some((family, prefix, pins, pitch))
}

fn parse_sot_outline(tokens: &[String]) -> Option<&'static str> {
    let first = tokens.first()?;
    if first == "SOT" {
        match tokens.get(1).map(String::as_str) {
            Some("89") => Some("SOT-89"),
            Some("223") => Some("SOT-223"),
            Some("323") => Some("SOT-323"),
            Some("363") => Some("SOT-363"),
            Some("523") => Some("SOT-523"),
            Some("143") => Some("SOT-143"),
            _ => None,
        }
    } else if first.starts_with("SOT89") {
        Some("SOT-89")
    } else if first.starts_with("SOT223") {
        Some("SOT-223")
    } else if first.starts_with("SOT323") {
        Some("SOT-323")
    } else if first.starts_with("SOT363") {
        Some("SOT-363")
    } else if first.starts_with("SOT523") {
        Some("SOT-523")
    } else if first.starts_with("SOT143") {
        Some("SOT-143")
    } else {
        None
    }
}

fn parse_molded_diode(tokens: &[String], geometry_pins: usize) -> Option<&'static str> {
    if geometry_pins != 2 {
        return None;
    }
    for index in 0..tokens.len() {
        let token = tokens[index].as_str();
        match token {
            "SMA" | "DO214AC" => return Some("SMA"),
            "SMB" | "DO214AA" => return Some("SMB"),
            "SMC" | "DO214AB" => return Some("SMC"),
            "DO" if tokens.get(index + 1).map(String::as_str) == Some("214AC") => {
                return Some("SMA");
            }
            "DO" if tokens.get(index + 1).map(String::as_str) == Some("214AA") => {
                return Some("SMB");
            }
            "DO" if tokens.get(index + 1).map(String::as_str) == Some("214AB") => {
                return Some("SMC");
            }
            _ => {}
        }
    }
    None
}

fn parse_through_hole_family(
    tokens: &[String],
    geometry_pins: usize,
) -> Option<(PackageFamily, &'static str, Option<u32>)> {
    if geometry_pins == 0 {
        return None;
    }
    for (idx, token) in tokens.iter().enumerate() {
        let t = token.as_str();
        if t == "DIP" || t == "PDIP" || t == "CDIP" {
            let pins = tokens
                .get(idx + 1)
                .and_then(|next| next.parse::<u32>().ok())
                .filter(|&n| n >= 2 && n as usize == geometry_pins)
                .or(Some(geometry_pins as u32));
            return Some((PackageFamily::Dip, "DIP", pins));
        }
        if t.starts_with("DIP") && t.len() > 3 {
            if let Some(n) = parse_leading_number(&t[3..]).map(|v| v as u32) {
                if n >= 2 && n as usize == geometry_pins {
                    return Some((PackageFamily::Dip, "DIP", Some(n)));
                }
            }
        }
        if t == "SIP" {
            let pins = tokens
                .get(idx + 1)
                .and_then(|next| next.parse::<u32>().ok())
                .filter(|&n| n >= 2 && n as usize == geometry_pins)
                .or(Some(geometry_pins as u32));
            return Some((PackageFamily::Sip, "SIP", pins));
        }
        if t == "TO" {
            match tokens.get(idx + 1).map(String::as_str) {
                Some("92") if geometry_pins == 3 => {
                    return Some((PackageFamily::ToThroughHole, "TO-92", Some(3)));
                }
                Some("220") if matches!(geometry_pins, 2 | 3 | 5 | 7) => {
                    return Some((
                        PackageFamily::ToThroughHole,
                        "TO-220",
                        Some(geometry_pins as u32),
                    ));
                }
                Some("247") if matches!(geometry_pins, 2 | 3 | 4) => {
                    return Some((
                        PackageFamily::ToThroughHole,
                        "TO-247",
                        Some(geometry_pins as u32),
                    ));
                }
                _ => {}
            }
        }
        if t.starts_with("TO92") && geometry_pins == 3 {
            return Some((PackageFamily::ToThroughHole, "TO-92", Some(3)));
        }
        if t.starts_with("TO220") && matches!(geometry_pins, 2 | 3 | 5 | 7) {
            return Some((
                PackageFamily::ToThroughHole,
                "TO-220",
                Some(geometry_pins as u32),
            ));
        }
        if t == "PINHEADER"
            || (t == "PIN" && tokens.get(idx + 1).map(String::as_str) == Some("HEADER"))
            || t == "HDR"
            || t == "HEADER"
        {
            return Some((
                PackageFamily::PinHeader,
                "PinHeader",
                Some(geometry_pins as u32),
            ));
        }
    }
    None
}

fn parse_body_size_mm(raw: &str) -> Option<(f64, f64)> {
    let upper = raw.to_ascii_uppercase();
    // KiCad style: 3x3mm, 3.9x4.9mm, 7x7mm
    for token in upper.split(|c: char| !c.is_ascii_alphanumeric() && c != '.') {
        if let Some((a, b)) = token.split_once('X') {
            let w = parse_leading_number(a);
            let h = parse_leading_number(b);
            if let (Some(w), Some(h)) = (w, h) {
                if w > 0.3 && h > 0.3 && w < 100.0 && h < 100.0 {
                    return Some((w.min(h), w.max(h)));
                }
            }
        }
    }
    // LCSC style: L3.0-W3.0
    let mut length = None;
    let mut width = None;
    for token in upper.split(|c: char| c == '_' || c == '-' || c == ' ') {
        if let Some(rest) = token.strip_prefix('L') {
            if let Some(v) = parse_leading_number(rest) {
                if v > 0.3 && v < 100.0 {
                    length = Some(v);
                }
            }
        } else if let Some(rest) = token.strip_prefix('W') {
            if let Some(v) = parse_leading_number(rest) {
                if v > 0.3 && v < 100.0 {
                    width = Some(v);
                }
            }
        }
    }
    if let (Some(l), Some(w)) = (length, width) {
        return Some((l.min(w), l.max(w)));
    }
    None
}

/// Recognize the common SOT-23 (TO-236) family.  KiCad naming distinguishes
/// `SOT-23` (generic, 3 pads) from `SOT-23-3/5/6`; the geometry pad count is
/// authoritative when the name omits a trailing pin count.
fn parse_sot23(tokens: &[String], geometry_pins: usize) -> Option<u32> {
    let first = tokens.first()?;
    let mut index = if first == "SOT" {
        if tokens.get(1).map(String::as_str) != Some("23") {
            return None;
        }
        2
    } else if first == "SOT23" {
        1
    } else if first.starts_with("SOT23") {
        0
    } else {
        return None;
    };
    while tokens.get(index).is_some_and(|token| {
        ["L", "W", "P", "H", "LS"]
            .iter()
            .any(|prefix| token.starts_with(prefix))
    }) {
        index += 1;
    }
    let declared = tokens.get(index).and_then(|token| {
        if token.len() == 1 {
            token
                .parse::<u32>()
                .ok()
                .filter(|value| matches!(value, 3 | 5 | 6))
        } else {
            None
        }
    });
    declared.or_else(|| (matches!(geometry_pins, 3 | 5 | 6)).then_some(geometry_pins as u32))
}

fn parse_sod(tokens: &[String], geometry_pins: usize) -> Option<&'static str> {
    if geometry_pins != 2 {
        return None;
    }
    let has_sod = tokens.iter().any(|t| t == "SOD");
    for index in 0..tokens.len() {
        let token = tokens[index].as_str();
        if let Some(code) = match token {
            "SOD123" => Some("SOD-123"),
            "SOD323" => Some("SOD-323"),
            "SOD523" => Some("SOD-523"),
            _ => None,
        } {
            return Some(code);
        }
        if has_sod && index > 0 && tokens[index - 1] == "SOD" {
            if let Some(code) = match token {
                "123" => Some("SOD-123"),
                "323" => Some("SOD-323"),
                "523" => Some("SOD-523"),
                _ => None,
            } {
                return Some(code);
            }
        }
    }
    None
}

fn contains_bounded_code(raw_upper: &str, code: &str) -> bool {
    for (index, _) in raw_upper.match_indices(code) {
        let before = raw_upper[..index].chars().next_back();
        let after = raw_upper[index + code.len()..].chars().next();
        if before.map_or(true, |c| !c.is_ascii_digit())
            && after.map_or(true, |c| !c.is_ascii_digit())
        {
            return true;
        }
    }
    false
}

fn chip_size_from_name(raw: &str) -> Option<(String, String)> {
    const IMPERIAL_TO_METRIC: [(&str, &str); 10] = [
        ("0201", "0603"),
        ("0402", "1005"),
        ("0603", "1608"),
        ("0805", "2012"),
        ("1206", "3216"),
        ("1210", "3225"),
        ("1812", "4532"),
        ("2010", "5025"),
        ("2512", "6332"),
        ("01005", "0402"),
    ];
    let upper = raw.to_ascii_uppercase();
    for (imperial, metric) in IMPERIAL_TO_METRIC {
        if contains_bounded_code(&upper, imperial) {
            return Some((imperial.to_owned(), metric.to_owned()));
        }
    }
    for (imperial, metric) in IMPERIAL_TO_METRIC {
        if contains_bounded_code(&upper, metric) {
            return Some((imperial.to_owned(), metric.to_owned()));
        }
    }
    None
}

impl PackageIdentity {
    pub fn infer_target(
        names: &[&str],
        category_hint: ComponentCategory,
        geometry: &FootprintGeometry,
    ) -> Self {
        let primary = names
            .iter()
            .find(|name| !name.trim().is_empty())
            .copied()
            .unwrap_or("");
        let metrics = PackageGeometryMetrics::from_footprint(geometry);
        let tokens = tokenize(primary);
        let sot23 = parse_sot23(&tokens, metrics.pin_count);
        let sot_other = if sot23.is_none() {
            parse_sot_outline(&tokens)
        } else {
            None
        };
        let sod = if sot23.is_none() && sot_other.is_none() {
            parse_sod(&tokens, metrics.pin_count)
        } else {
            None
        };
        let molded_diode = if sot23.is_none() && sot_other.is_none() && sod.is_none() {
            parse_molded_diode(&tokens, metrics.pin_count)
        } else {
            None
        };
        let small_outline =
            if sot23.is_none() && sot_other.is_none() && sod.is_none() && molded_diode.is_none() {
                parse_small_outline(&tokens)
            } else {
                None
            };
        let through_hole = if sot23.is_none()
            && sot_other.is_none()
            && sod.is_none()
            && molded_diode.is_none()
            && small_outline.is_none()
        {
            parse_through_hole_family(&tokens, metrics.pin_count)
        } else {
            None
        };
        let chip = if small_outline.is_none()
            && through_hole.is_none()
            && sot23.is_none()
            && sot_other.is_none()
            && sod.is_none()
            && molded_diode.is_none()
        {
            names.iter().find_map(|name| chip_size_from_name(name))
        } else {
            None
        };
        let mut category = category_hint;
        if category == ComponentCategory::Unknown {
            for name in names {
                let inferred = ComponentCategory::inferred_from_text(name);
                if inferred != ComponentCategory::Unknown {
                    category = inferred;
                    break;
                }
            }
        }
        let (family, outline_token, pins, name_pitch_mm) = if let Some(pins) = sot23 {
            (
                PackageFamily::Sot23,
                Some("SOT-23".to_owned()),
                Some(pins),
                None,
            )
        } else if let Some(code) = sot_other {
            (
                PackageFamily::Sot,
                Some(code.to_owned()),
                Some(metrics.pin_count as u32),
                None,
            )
        } else if let Some(code) = sod {
            (
                PackageFamily::Sod,
                Some(code.to_owned()),
                Some(2),
                None,
            )
        } else if let Some(code) = molded_diode {
            (
                PackageFamily::MoldedDiode,
                Some(code.to_owned()),
                Some(2),
                None,
            )
        } else if let Some((family, prefix, pins, pitch)) = small_outline {
            (family, Some(prefix.to_owned()), pins, pitch)
        } else if let Some((family, prefix, pins)) = through_hole {
            (family, Some(prefix.to_owned()), pins, None)
        } else if chip.is_some() {
            (PackageFamily::Chip, None, Some(2), None)
        } else {
            (PackageFamily::Other, None, None, None)
        };
        let body_size_mm = names.iter().find_map(|name| parse_body_size_mm(name));
        let exposed_pad_hint = tokens
            .iter()
            .any(|token| token == "EP" || token == "1EP" || token == "2EP" || token == "EXPOSED");
        Self {
            raw: names
                .iter()
                .filter(|s| !s.is_empty())
                .copied()
                .collect::<Vec<_>>()
                .join(" | "),
            family,
            category,
            pins,
            chip_imperial: chip.as_ref().map(|c| c.0.clone()),
            chip_metric: chip.as_ref().map(|c| c.1.clone()),
            outline_token,
            name_pitch_mm,
            body_size_mm,
            exposed_pad_hint,
            geometry: metrics,
        }
    }

    pub fn infer_candidate(
        library: &str,
        candidate_name: &str,
        geometry: &FootprintGeometry,
    ) -> Self {
        let mut identity =
            Self::infer_target(&[candidate_name], ComponentCategory::Unknown, geometry);
        let library_category = ComponentCategory::category_from_library(library);
        if library_category != ComponentCategory::Unknown {
            identity.category = library_category;
        }
        identity
    }

    pub fn is_chip_resistor_0603(&self) -> bool {
        self.family == PackageFamily::Chip
            && self.category == ComponentCategory::Resistor
            && self.chip_imperial.as_deref() == Some("0603")
            && self.chip_metric.as_deref() == Some("1608")
    }

    pub fn is_fast_lane_family(&self) -> bool {
        matches!(
            self.family,
            PackageFamily::Chip
                | PackageFamily::SmallOutline
                | PackageFamily::ThinSmallOutline
                | PackageFamily::MiniSmallOutline
                | PackageFamily::ShrinkSmallOutline
                | PackageFamily::VeryThinShrinkSmallOutline
                | PackageFamily::Sot
                | PackageFamily::Sot23
                | PackageFamily::Sod
                | PackageFamily::MoldedDiode
                | PackageFamily::QuadFlatNoLead
                | PackageFamily::QuadFlat
                | PackageFamily::GridArray
                | PackageFamily::Dip
                | PackageFamily::Sip
                | PackageFamily::ToThroughHole
                | PackageFamily::PinHeader
        )
    }

    fn evaluate_structured_family(
        &self,
        candidate: &Self,
        normalized_candidate: &str,
        upper_candidate: &str,
        require_outline_match: bool,
    ) -> PackageCompatibility {
        let incompatible = |description: String| PackageCompatibility {
            alias_compatible: false,
            canonical_fast_path: false,
            description,
        };
        if candidate.family != self.family {
            return incompatible(format!(
                "封装族不同：目标 {:?}，候选 {:?}",
                self.family, candidate.family
            ));
        }
        if require_outline_match && self.outline_token != candidate.outline_token {
            return incompatible(format!(
                "外形规格不一致：{:?} vs {:?}",
                self.outline_token, candidate.outline_token
            ));
        }
        let is_through_hole_family = matches!(
            self.family,
            PackageFamily::Dip
                | PackageFamily::Sip
                | PackageFamily::ToThroughHole
                | PackageFamily::PinHeader
        );
        let expected_mounting = if is_through_hole_family {
            Mounting::ThroughHole
        } else {
            Mounting::Smd
        };
        if self.geometry.mounting != expected_mounting
            || candidate.geometry.mounting != expected_mounting
        {
            return incompatible(if is_through_hole_family {
                "结构化直配要求通孔".to_owned()
            } else {
                "结构化直配要求表贴".to_owned()
            });
        }
        if self.exposed_pad_hint != candidate.exposed_pad_hint {
            return incompatible("EP/普通封装提示不一致".to_owned());
        }
        if let (Some(tp), Some(cp)) = (self.pins, candidate.pins) {
            if tp != cp {
                return incompatible(format!("声明引脚数不一致：{tp} vs {cp}"));
            }
        }
        let target_pitch = self.name_pitch_mm.or(self.geometry.pitch_mm);
        let candidate_pitch = candidate.name_pitch_mm.or(candidate.geometry.pitch_mm);
        if let (Some(tp), Some(cp)) = (target_pitch, candidate_pitch) {
            if (tp - cp).abs() > 0.08 {
                return incompatible(format!("引脚间距不一致：{tp:.2} mm vs {cp:.2} mm"));
            }
        }
        if let (Some((tw, th)), Some((cw, ch))) = (self.body_size_mm, candidate.body_size_mm) {
            if (tw - cw).abs() > 0.35 || (th - ch).abs() > 0.35 {
                return incompatible(format!(
                    "封装本体尺寸不一致：{tw:.2}x{th:.2} mm vs {cw:.2}x{ch:.2} mm"
                ));
            }
        }
        let hand_solder_variant = upper_candidate.contains("HANDSOLDER")
            || upper_candidate.contains("HANDSOLDERING");
        let outline_mismatch = matches!(
            self.family,
            PackageFamily::QuadFlat
                | PackageFamily::QuadFlatNoLead
                | PackageFamily::Sot
                | PackageFamily::MoldedDiode
                | PackageFamily::ToThroughHole
        ) && self.outline_token.is_some()
            && candidate.outline_token.is_some()
            && self.outline_token != candidate.outline_token;
        let canonical_fast_path = !hand_solder_variant && !outline_mismatch;
        PackageCompatibility {
            alias_compatible: true,
            canonical_fast_path,
            description: format!(
                "{:?} 结构化签名{} ↔ {normalized_candidate}",
                self.family,
                if hand_solder_variant {
                    "（手焊变体需确认）"
                } else if outline_mismatch {
                    "（外形前缀不同，需确认）"
                } else {
                    "直配"
                }
            ),
        }
    }

    pub fn evaluate_candidate(
        &self,
        candidate_name: &str,
        candidate_library: &str,
        candidate_geometry: &FootprintGeometry,
    ) -> PackageCompatibility {
        let candidate =
            Self::infer_candidate(candidate_library, candidate_name, candidate_geometry);
        let normalized_candidate = normalize_package(candidate_name);
        let upper_candidate = normalized_candidate.to_ascii_uppercase();
        let incompatible = |description: String| PackageCompatibility {
            alias_compatible: false,
            canonical_fast_path: false,
            description,
        };
        if candidate.geometry.pin_count != self.geometry.pin_count {
            return incompatible(format!(
                "引脚数不同：{} vs {}",
                self.geometry.pin_count, candidate.geometry.pin_count
            ));
        }
        if self.category != ComponentCategory::Unknown
            && candidate.category != ComponentCategory::Unknown
            && self.category != candidate.category
        {
            return incompatible(format!(
                "类别冲突：{} vs {}",
                self.category.as_str(),
                candidate.category.as_str()
            ));
        }
        match self.family {
            PackageFamily::Chip => {
                let Some(imperial) = &self.chip_imperial else {
                    return incompatible("目标名称没有可识别的片式封装尺寸".to_owned());
                };
                let Some(metric) = &self.chip_metric else {
                    return incompatible("目标名称没有可识别的公制尺寸".to_owned());
                };
                if candidate.family != PackageFamily::Chip
                    || candidate.chip_imperial.as_deref() != Some(imperial.as_str())
                    || candidate.chip_metric.as_deref() != Some(metric.as_str())
                    || self.geometry.pin_count != 2
                    || candidate.geometry.pin_count != 2
                {
                    return incompatible(format!("{}/{} 与候选片式身份不一致", imperial, metric));
                }
                if self.geometry.mounting != Mounting::Smd
                    || candidate.geometry.mounting != Mounting::Smd
                {
                    return incompatible("片式直配要求两端均为表贴".to_owned());
                }
                let Some(letter) = self.category.chip_letter() else {
                    return incompatible("片式封装缺少电阻/电容/电感/二极管类别提示".to_owned());
                };
                let canonical_name = format!("{letter}_{imperial}_{metric}METRIC");
                let canonical_fast_path = upper_candidate == canonical_name;
                PackageCompatibility {
                    alias_compatible: true,
                    canonical_fast_path,
                    description: format!(
                        "片式 {}（英制 {imperial}/公制 {metric}）{} ↔ {normalized_candidate}",
                        self.category.as_str(),
                        if canonical_fast_path {
                            "规范直配"
                        } else {
                            "变体需原评分"
                        }
                    ),
                }
            }
            PackageFamily::SmallOutline => {
                if candidate.family != PackageFamily::SmallOutline {
                    return incompatible(format!(
                        "小外形系列不同：{:?} vs {:?}",
                        self.family, candidate.family
                    ));
                }
                if self.pins.is_none() || self.pins != candidate.pins {
                    return incompatible(format!(
                        "SOP/SOIC 引脚数不一致：{:?} vs {:?}",
                        self.pins, candidate.pins
                    ));
                }
                if self.exposed_pad_hint != candidate.exposed_pad_hint {
                    return incompatible("EP/普通封装提示不一致".to_owned());
                }
                if self.geometry.mounting != Mounting::Smd
                    || candidate.geometry.mounting != Mounting::Smd
                {
                    return incompatible("SOP/SOIC 直配要求表贴".to_owned());
                }
                let (Some(target_pitch), Some(candidate_pitch)) =
                    (self.geometry.pitch_mm, candidate.geometry.pitch_mm)
                else {
                    return incompatible("无法从焊盘中心推导引脚间距".to_owned());
                };
                if (target_pitch - candidate_pitch).abs() > 0.06 {
                    return incompatible(format!(
                        "间距不一致：目标 {target_pitch:.3} mm，候选 {candidate_pitch:.3} mm"
                    ));
                }
                let (Some(target_rows), Some(candidate_rows)) = (
                    self.geometry.row_spacing_mm,
                    candidate.geometry.row_spacing_mm,
                ) else {
                    return incompatible("无法从焊盘中心推导排距".to_owned());
                };
                if (target_rows - candidate_rows).abs() > 0.35 {
                    return incompatible(format!(
                        "排距不一致：目标 {target_rows:.3} mm，候选 {candidate_rows:.3} mm"
                    ));
                }
                let hand_solder_variant = upper_candidate.contains("HANDSOLDER");
                let same_outline_token = self.outline_token == candidate.outline_token;
                PackageCompatibility {
                    alias_compatible: true,
                    canonical_fast_path: same_outline_token && !hand_solder_variant,
                    description: format!(
                        "小外形{}别名 {} 脚，P{pitch:.2} mm，排距 {target_rows:.2}/{candidate_rows:.2} mm ↔ {normalized_candidate}",
                        if same_outline_token { "同系列" } else { "近似" },
                        self.pins.unwrap_or(0),
                        pitch = target_pitch
                    ),
                }
            }
            PackageFamily::Sot23 => {
                if candidate.family != PackageFamily::Sot23 {
                    return incompatible(format!(
                        "SOT-23 系列不同：目标 {:?}，候选 {:?}",
                        self.family, candidate.family
                    ));
                }
                if self.pins.is_none() || self.pins != candidate.pins {
                    return incompatible(format!(
                        "SOT-23 引脚数不一致：{:?} vs {:?}",
                        self.pins, candidate.pins
                    ));
                }
                if self.geometry.mounting != Mounting::Smd
                    || candidate.geometry.mounting != Mounting::Smd
                {
                    return incompatible("SOT-23 直配要求表贴".to_owned());
                }
                if self.exposed_pad_hint != candidate.exposed_pad_hint
                    || self.geometry.pin_count != candidate.geometry.pin_count
                {
                    return incompatible("SOT-23 引脚数或 EP 提示不一致".to_owned());
                }
                let pins = self.pins.unwrap_or(0);
                let canonical_name = format!("SOT_23_{pins}");
                let hand_solder_variant = upper_candidate.contains("HANDSOLDER")
                    || upper_candidate.contains("HANDSOLDERING");
                let canonical_fast_path = upper_candidate == canonical_name && !hand_solder_variant;
                PackageCompatibility {
                    alias_compatible: true,
                    canonical_fast_path,
                    description: format!(
                        "SOT-23 同系列 {pins} 脚表贴{} ↔ {normalized_candidate}",
                        if canonical_fast_path {
                            "规范直配"
                        } else {
                            "别名/变体需原评分"
                        }
                    ),
                }
            }
            PackageFamily::Sod => {
                if candidate.family != PackageFamily::Sod {
                    return incompatible(format!(
                        "SOD 系列不同：目标 {:?}，候选 {:?}",
                        self.family, candidate.family
                    ));
                }
                if self.outline_token != candidate.outline_token {
                    return incompatible(format!(
                        "SOD 外形规格不一致：{:?} vs {:?}",
                        self.outline_token, candidate.outline_token
                    ));
                }
                if self.geometry.mounting != Mounting::Smd
                    || candidate.geometry.mounting != Mounting::Smd
                {
                    return incompatible("SOD 直配要求表贴".to_owned());
                }
                if self.geometry.pin_count != 2 || candidate.geometry.pin_count != 2 {
                    return incompatible("SOD 直配要求 2 焊盘".to_owned());
                }
                if self.category != ComponentCategory::Unknown
                    && candidate.category != ComponentCategory::Unknown
                    && self.category != candidate.category
                {
                    return incompatible(format!(
                        "SOD 类别冲突：目标 {:?}，候选 {:?}",
                        self.category, candidate.category
                    ));
                }
                let outline = self.outline_token.as_deref().unwrap_or("");
                let canonical_name = format!("D_{}", outline.replace('-', "_"));
                let hand_solder_variant = upper_candidate.contains("HANDSOLDER")
                    || upper_candidate.contains("HANDSOLDERING");
                let canonical_fast_path = upper_candidate == canonical_name && !hand_solder_variant;
                PackageCompatibility {
                    alias_compatible: true,
                    canonical_fast_path,
                    description: format!(
                        "{outline} 同系列 2 脚表贴{} ↔ {normalized_candidate}",
                        if canonical_fast_path {
                            "规范直配"
                        } else {
                            "别名/变体需原评分"
                        }
                    ),
                }
            }
            PackageFamily::ThinSmallOutline
            | PackageFamily::MiniSmallOutline
            | PackageFamily::ShrinkSmallOutline
            | PackageFamily::VeryThinShrinkSmallOutline
            | PackageFamily::QuadFlatNoLead
            | PackageFamily::QuadFlat
            | PackageFamily::GridArray => self.evaluate_structured_family(
                &candidate,
                &normalized_candidate,
                &upper_candidate,
                false,
            ),
            PackageFamily::Sot | PackageFamily::MoldedDiode => self.evaluate_structured_family(
                &candidate,
                &normalized_candidate,
                &upper_candidate,
                true,
            ),
            PackageFamily::Dip
            | PackageFamily::Sip
            | PackageFamily::ToThroughHole
            | PackageFamily::PinHeader => {
                if self.geometry.mounting != Mounting::ThroughHole
                    || candidate.geometry.mounting != Mounting::ThroughHole
                {
                    return incompatible("通孔封装族直配要求两端均为通孔".to_owned());
                }
                self.evaluate_structured_family(
                    &candidate,
                    &normalized_candidate,
                    &upper_candidate,
                    false,
                )
            }
            _ => incompatible("该封装族尚未启用直配快车道".to_owned()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PadGeometry, PadLayer, PadShape};

    fn smd_pad(number: &str, x: f64, y: f64, w: f64, h: f64) -> PadGeometry {
        PadGeometry {
            number: number.to_owned(),
            x_mm: x,
            y_mm: y,
            rotation_deg: 0.0,
            width_mm: w,
            height_mm: h,
            shape: PadShape::Ellipse,
            layer: PadLayer::Top,
            hole_diameter_mm: None,
            hole_slot_mm: None,
        }
    }

    fn geometry(name: &str, pads: Vec<PadGeometry>) -> FootprintGeometry {
        FootprintGeometry {
            name: name.to_owned(),
            pads,
        }
    }

    fn sop8_target() -> FootprintGeometry {
        let xs = [-1.905, -0.635, 0.635, 1.905];
        let mut pads = Vec::new();
        for (index, x) in xs.iter().enumerate() {
            pads.push(smd_pad(&(index + 1).to_string(), *x, 2.6, 0.588, 1.8));
        }
        for (index, x) in xs.iter().enumerate() {
            pads.push(smd_pad(&(index + 5).to_string(), *x, -2.6, 0.588, 1.8));
        }
        geometry("SOIC-8_L4.9-W3.9-P1.27-LS6.0-BL", pads)
    }

    fn sop8_candidate(name: &str, row_x: f64, pitch: f64) -> FootprintGeometry {
        let mut pads = Vec::new();
        for i in 0..4 {
            let y = -1.5 * pitch + i as f64 * pitch;
            pads.push(smd_pad(&(i + 1).to_string(), -row_x, y, 0.6, 1.95));
        }
        for i in 0..4 {
            let y = -1.5 * pitch + i as f64 * pitch;
            pads.push(smd_pad(&(i + 5).to_string(), row_x, y, 0.6, 1.95));
        }
        geometry(name, pads)
    }

    fn sot23_target() -> FootprintGeometry {
        geometry(
            "SOT-23-3_L2.9-W1.6-P1.90-LS2.8-BR",
            vec![
                smd_pad("1", 1.235, 0.950, 1.070, 0.600),
                smd_pad("2", 1.235, -0.950, 1.070, 0.600),
                smd_pad("3", -1.235, 0.0, 1.070, 0.600),
            ],
        )
    }

    fn sot23_candidate(name: &str) -> FootprintGeometry {
        geometry(
            name,
            vec![
                smd_pad("1", -1.1375, -0.95, 1.325, 0.6),
                smd_pad("2", -1.1375, 0.95, 1.325, 0.6),
                smd_pad("3", 1.1375, 0.0, 1.325, 0.6),
            ],
        )
    }

    #[test]
    fn recognizes_r0603_metric_alias_and_category() {
        let target_geom = geometry(
            "R0603",
            vec![
                smd_pad("1", -0.753, 0.0, 0.806, 0.864),
                smd_pad("2", 0.753, 0.0, 0.806, 0.864),
            ],
        );
        let target = PackageIdentity::infer_target(
            &["R0603", "0603"],
            ComponentCategory::Resistor,
            &target_geom,
        );
        assert!(target.is_chip_resistor_0603());
        let candidate_geom = geometry(
            "R_0603_1608Metric",
            vec![
                smd_pad("1", -0.825, 0.0, 0.8, 0.95),
                smd_pad("2", 0.825, 0.0, 0.8, 0.95),
            ],
        );
        let result =
            target.evaluate_candidate("R_0603_1608Metric", "Resistor_SMD", &candidate_geom);
        assert!(
            result.alias_compatible && result.canonical_fast_path,
            "{result:?}"
        );
        assert!(result.description.contains("规范直配"));

        let capacitor =
            target.evaluate_candidate("C_0603_1608Metric", "Capacitor_SMD", &candidate_geom);
        assert!(
            !capacitor.alias_compatible,
            "R0603 must not fast-match capacitor footprint"
        );
        let hand_solder = target.evaluate_candidate(
            "R_0603_1608Metric_Pad0.98x0.95mm_HandSolder",
            "Resistor_SMD",
            &candidate_geom,
        );
        assert!(hand_solder.alias_compatible);
        assert!(!hand_solder.canonical_fast_path);
    }

    #[test]
    fn recognizes_sop8_and_soic8_alias_by_geometry() {
        let target_geom = sop8_target();
        let target = PackageIdentity::infer_target(
            &["SOP-8"],
            ComponentCategory::IntegratedCircuit,
            &target_geom,
        );
        assert_eq!(target.family, PackageFamily::SmallOutline);
        assert_eq!(target.pins, Some(8));
        let pitch = target.geometry.pitch_mm.unwrap();
        let rows = target.geometry.row_spacing_mm.unwrap();
        assert!((pitch - 1.27).abs() < 1e-9);
        assert!((rows - 5.2).abs() < 1e-9);
        let candidate_geom = sop8_candidate("SOP-8_3.76x4.96mm_P1.27mm", 2.475, 1.27);
        let result =
            target.evaluate_candidate("SOP-8_3.76x4.96mm_P1.27mm", "Package_SO", &candidate_geom);
        assert!(result.alias_compatible, "{result:?}");
        assert!(result.canonical_fast_path);
        let soic_geometry = sop8_candidate("SOIC-8_3.9x4.9mm_P1.27mm", 2.475, 1.27);
        let soic_alias =
            target.evaluate_candidate("SOIC-8_3.9x4.9mm_P1.27mm", "Package_SO", &soic_geometry);
        assert!(soic_alias.alias_compatible);
        assert!(
            !soic_alias.canonical_fast_path,
            "SOP-8 title should prefer SOP-8 family spelling for fast lane"
        );
        let soic_target = PackageIdentity::infer_target(
            &["SOIC-8_L4.9-W3.9-P1.27-LS6.0-BL"],
            ComponentCategory::IntegratedCircuit,
            &target_geom,
        );
        let soic_direct = soic_target.evaluate_candidate(
            "SOIC-8_3.9x4.9mm_P1.27mm",
            "Package_SO",
            &soic_geometry,
        );
        assert!(soic_direct.canonical_fast_path, "{soic_direct:?}");

        let tssop = target.evaluate_candidate(
            "TSSOP-8_4.4x3mm_P0.65mm",
            "Package_SO",
            &sop8_candidate("TSSOP-8_4.4x3mm_P0.65mm", 2.475, 0.65),
        );
        assert!(!tssop.alias_compatible, "TSSOP-8 must not alias to SOP-8");
        let wide = target.evaluate_candidate(
            "SOIC-8_5.3x5.3mm_P1.27mm",
            "Package_SO",
            &sop8_candidate("SOIC-8_5.3x5.3mm_P1.27mm", 3.5, 1.27),
        );
        assert!(
            !wide.alias_compatible,
            "different row spacing must require review"
        );
        let ep = target.evaluate_candidate(
            "SOIC-8-1EP_3.9x4.9mm_P1.27mm_EP2.29x3mm",
            "Package_SO",
            &sop8_candidate("SOIC-8-1EP_3.9x4.9mm_P1.27mm_EP2.29x3mm", 2.475, 1.27),
        );
        assert!(
            !ep.alias_compatible,
            "EP variant must not fast-match plain SOP-8"
        );
    }

    #[test]
    fn recognizes_sot23_3_and_rejects_wrong_pin_count_or_alias_variant() {
        let target_geom = sot23_target();
        let target = PackageIdentity::infer_target(
            &["SOT-23-3_L2.9-W1.6-P1.90-LS2.8-BR"],
            ComponentCategory::Transistor,
            &target_geom,
        );
        assert_eq!(target.family, PackageFamily::Sot23);
        assert_eq!(target.pins, Some(3));
        let direct = target.evaluate_candidate(
            "SOT-23-3",
            "Package_TO_SOT_SMD",
            &sot23_candidate("SOT-23-3"),
        );
        assert!(
            direct.alias_compatible && direct.canonical_fast_path,
            "{direct:?}"
        );
        assert!(direct.description.contains("规范直配"));

        let generic_alias =
            target.evaluate_candidate("SOT-23", "Package_TO_SOT_SMD", &sot23_candidate("SOT-23"));
        assert!(generic_alias.alias_compatible);
        assert!(!generic_alias.canonical_fast_path);

        let five = target.evaluate_candidate(
            "SOT-23-5",
            "Package_TO_SOT_SMD",
            &sot23_candidate("SOT-23-5"),
        );
        assert!(!five.alias_compatible);
        let hand = target.evaluate_candidate(
            "SOT-23-3_HandSoldering",
            "Package_TO_SOT_SMD",
            &sot23_candidate("SOT-23-3_HandSoldering"),
        );
        assert!(hand.alias_compatible && !hand.canonical_fast_path);
    }

    #[test]
    fn recognizes_sod123_and_rejects_mismatched_sod_size() {
        let geom = FootprintGeometry {
            name: "SOD-123_L2.7-W1.6-LS3.7-RD".to_owned(),
            pads: vec![
                smd_pad("1", -1.65, 0.0, 1.0, 1.2),
                smd_pad("2", 1.65, 0.0, 1.0, 1.2),
            ],
        };
        let target = PackageIdentity::infer_target(
            &["SOD-123_L2.7-W1.6-LS3.7-RD", "SOD-123"],
            ComponentCategory::Diode,
            &geom,
        );
        assert_eq!(target.family, PackageFamily::Sod);
        assert_eq!(target.outline_token.as_deref(), Some("SOD-123"));

        let compat = target.evaluate_candidate("D_SOD-123", "Diode_SMD", &geom);
        assert!(compat.canonical_fast_path);
        assert!(compat.alias_compatible);

        let wrong_size = target.evaluate_candidate("D_SOD-323", "Diode_SMD", &geom);
        assert!(!wrong_size.canonical_fast_path);
        assert!(!wrong_size.alias_compatible);

        let hand = target.evaluate_candidate("D_SOD-123_HandSoldering", "Diode_SMD", &geom);
        assert!(!hand.canonical_fast_path);
        assert!(hand.alias_compatible);
    }

    fn grid_pads(count: usize) -> FootprintGeometry {
        FootprintGeometry {
            name: "stub".to_owned(),
            pads: (1..=count)
                .map(|i| smd_pad(&i.to_string(), i as f64 * 0.5, 0.0, 0.25, 0.6))
                .collect(),
        }
    }

    #[test]
    fn structured_signature_matches_qfn_lqfp_tssop_sot223_and_sma() {
        let qfn_geom = grid_pads(17);
        let qfn = PackageIdentity::infer_target(
            &["QFN-16_L3.0-W3.0-P0.50-BL-EP", "QFN-16-1EP"],
            ComponentCategory::IntegratedCircuit,
            &qfn_geom,
        );
        assert_eq!(qfn.family, PackageFamily::QuadFlatNoLead);
        assert_eq!(qfn.pins, Some(16));
        assert_eq!(qfn.body_size_mm, Some((3.0, 3.0)));
        assert!(qfn.exposed_pad_hint);
        assert!(
            qfn.evaluate_candidate(
                "QFN-16-1EP_3x3mm_P0.5mm_EP1.6x1.6mm",
                "Package_DFN_QFN",
                &qfn_geom
            )
            .canonical_fast_path
        );
        assert!(
            !qfn.evaluate_candidate("QFN-16-1EP_4x4mm_P0.5mm_EP2.0x2.0mm", "Package_DFN_QFN", &qfn_geom)
                .canonical_fast_path
        );
        assert!(
            !qfn.evaluate_candidate("QFN-16_3x3mm_P0.5mm", "Package_DFN_QFN", &qfn_geom)
                .canonical_fast_path
        );

        let lqfp_geom = grid_pads(48);
        let lqfp = PackageIdentity::infer_target(
            &["LQFP-48_L7.0-W7.0-P0.50-LS9.0-BL"],
            ComponentCategory::IntegratedCircuit,
            &lqfp_geom,
        );
        assert_eq!(lqfp.family, PackageFamily::QuadFlat);
        assert_eq!(lqfp.pins, Some(48));
        assert!(
            lqfp.evaluate_candidate("LQFP-48_7x7mm_P0.5mm", "Package_QFP", &lqfp_geom)
                .canonical_fast_path
        );

        let tssop_geom = grid_pads(20);
        let tssop = PackageIdentity::infer_target(
            &["TSSOP-20_L6.5-W4.4-P0.65-LS6.4-BL"],
            ComponentCategory::IntegratedCircuit,
            &tssop_geom,
        );
        assert_eq!(tssop.family, PackageFamily::ThinSmallOutline);
        assert!(
            tssop
                .evaluate_candidate("TSSOP-20_4.4x6.5mm_P0.65mm", "Package_SO", &tssop_geom)
                .canonical_fast_path
        );
        assert!(
            !tssop
                .evaluate_candidate("SSOP-20_4.4x6.5mm_P0.65mm", "Package_SO", &tssop_geom)
                .alias_compatible
        );

        let sot223_geom = grid_pads(4);
        let sot223 = PackageIdentity::infer_target(
            &["SOT-223"],
            ComponentCategory::Transistor,
            &sot223_geom,
        );
        assert_eq!(sot223.family, PackageFamily::Sot);
        assert_eq!(sot223.outline_token.as_deref(), Some("SOT-223"));
        assert!(
            sot223
                .evaluate_candidate("SOT-223-3_TabPin2", "Package_TO_SOT_SMD", &sot223_geom)
                .canonical_fast_path
        );

        let sma_geom = grid_pads(2);
        let sma = PackageIdentity::infer_target(
            &["SMA_L4.5-W2.6-LS5.2-RD", "DO-214AC"],
            ComponentCategory::Diode,
            &sma_geom,
        );
        assert_eq!(sma.family, PackageFamily::MoldedDiode);
        assert_eq!(sma.outline_token.as_deref(), Some("SMA"));
        assert!(
            sma.evaluate_candidate("D_SMA", "Diode_SMD", &sma_geom)
                .canonical_fast_path
        );
        assert!(
            !sma.evaluate_candidate("D_SMB", "Diode_SMD", &sma_geom)
                .alias_compatible
        );
    }

    #[test]
    fn recognizes_common_through_hole_package_families() {
        let th_geom = |n: usize| {
            let mut g = grid_pads(n);
            for pad in &mut g.pads {
                pad.layer = PadLayer::Multi;
                pad.hole_diameter_mm = Some(0.8);
            }
            g
        };

        let dip = PackageIdentity::infer_target(&["DIP-8_W7.62mm"], ComponentCategory::IntegratedCircuit, &th_geom(8));
        assert_eq!(dip.family, PackageFamily::Dip);
        assert_eq!(dip.pins, Some(8));
        assert!(dip.is_fast_lane_family());

        let sip = PackageIdentity::infer_target(&["SIP-4"], ComponentCategory::IntegratedCircuit, &th_geom(4));
        assert_eq!(sip.family, PackageFamily::Sip);
        assert_eq!(sip.pins, Some(4));

        let to92 = PackageIdentity::infer_target(&["TO-92_Inline"], ComponentCategory::Transistor, &th_geom(3));
        assert_eq!(to92.family, PackageFamily::ToThroughHole);
        assert_eq!(to92.outline_token.as_deref(), Some("TO-92"));

        let to220 = PackageIdentity::infer_target(&["TO-220-3_Vertical"], ComponentCategory::Transistor, &th_geom(3));
        assert_eq!(to220.family, PackageFamily::ToThroughHole);
        assert_eq!(to220.outline_token.as_deref(), Some("TO-220"));
        assert!(to220.evaluate_candidate("TO-220-3_Vertical", "Package_TO_SOT_THT", &th_geom(3)).canonical_fast_path);
        assert!(!to220.evaluate_candidate("TO-92_Inline", "Package_TO_SOT_THT", &th_geom(3)).canonical_fast_path);

        let hdr = PackageIdentity::infer_target(&["PinHeader_1x04_P2.54mm_Vertical"], ComponentCategory::Connector, &th_geom(4));
        assert_eq!(hdr.family, PackageFamily::PinHeader);
        assert_eq!(hdr.pins, Some(4));
    }
}
