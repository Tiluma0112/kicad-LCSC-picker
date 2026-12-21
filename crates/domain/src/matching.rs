use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::{
    normalize_designator_prefix, normalize_package, normalize_pad_number, text_similarity,
    AssetKind, CatalogPart, ComponentCategory, ComponentDetail, FootprintGeometry, LibraryType,
    PackageIdentity, SymbolGeometry, SymbolPin,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MatchStatus {
    #[serde(rename = "kicad_matched")]
    KiCadMatched,
    /// KiCad native candidates exist, but none may be auto-applied.  The user
    /// must inspect them, search/bind another native asset, or explicitly
    /// approve falling back to LCEDA.
    #[serde(rename = "pending_user")]
    PendingUser,
    #[serde(rename = "jlc_fallback")]
    JlcFallback,
    #[serde(rename = "user_bound")]
    UserBound,
    #[serde(rename = "missing")]
    Missing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    High,
    Medium,
    Low,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScoreComponent {
    pub name: String,
    pub weight: f64,
    pub value: f64,
    pub contribution: f64,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MatchCandidate {
    pub library: String,
    pub asset_name: String,
    pub source_path: Option<String>,
    pub score: f64,
    pub confidence: Confidence,
    pub hard_conflicts: Vec<String>,
    pub reasons: Vec<String>,
    pub score_breakdown: Vec<ScoreComponent>,
    /// True when a canonical package identity + geometry hard constraints
    /// selected this KiCad-native asset through the direct fast lane.
    #[serde(default)]
    pub fast_path: bool,
}

impl MatchCandidate {
    pub fn eligible_for_auto(&self) -> bool {
        self.hard_conflicts.is_empty() && self.confidence == Confidence::High && self.score >= 0.85
    }

    pub fn reference(&self) -> String {
        format!("{}:{}", self.library, self.asset_name)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssetMatch {
    pub kind: AssetKind,
    pub status: MatchStatus,
    pub selected: Option<MatchCandidate>,
    pub candidates: Vec<MatchCandidate>,
    pub requires_confirmation: bool,
    pub note: String,
}

impl AssetMatch {
    pub fn missing(kind: AssetKind, note: impl Into<String>) -> Self {
        Self {
            kind,
            status: MatchStatus::Missing,
            selected: None,
            candidates: Vec::new(),
            requires_confirmation: false,
            note: note.into(),
        }
    }

    /// High-confidence, conflict-free candidates can be auto-selected; every
    /// other found candidate waits for explicit user confirmation.
    pub fn from_candidates(
        kind: AssetKind,
        mut candidates: Vec<MatchCandidate>,
        note: impl Into<String>,
    ) -> Self {
        candidates.sort_by(|a, b| {
            b.eligible_for_auto()
                .cmp(&a.eligible_for_auto())
                .then_with(|| {
                    b.score
                        .partial_cmp(&a.score)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
        });
        let top = candidates.first();
        let ambiguous = top.is_some_and(|top| {
            candidates
                .iter()
                .skip(1)
                .any(|other| other.eligible_for_auto() && (top.score - other.score).abs() < 0.03)
        });
        let selected = top
            .filter(|candidate| candidate.eligible_for_auto())
            .filter(|_| !ambiguous)
            .cloned();
        let requires_confirmation = selected.is_none() && !candidates.is_empty();
        let status = if selected.is_some() {
            MatchStatus::KiCadMatched
        } else if candidates.is_empty() {
            MatchStatus::Missing
        } else {
            // Low/medium or conflicting KiCad candidates remain native
            // candidates.  This state neither auto-applies nor authorises an
            // LCEDA fallback.
            MatchStatus::PendingUser
        };
        Self {
            kind,
            status,
            selected,
            candidates,
            requires_confirmation,
            note: note.into(),
        }
    }

    /// True only when there is no native candidate left to review.  A
    /// pending medium/low match must first be accepted, replaced via manual
    /// KiCad search, or explicitly declined by the caller.
    pub fn fallback_is_unlocked(&self) -> bool {
        self.selected.is_none()
            && !self.requires_confirmation
            && self.candidates.is_empty()
            && matches!(self.status, MatchStatus::Missing)
    }

    /// Explicitly decline native candidates and unlock the LCEDA fallback.
    pub fn approve_fallback(&mut self, note: impl Into<String>) {
        self.selected = None;
        self.requires_confirmation = false;
        // Retain no stale review candidates after an explicit decline; the
        // note records that LCEDA fallback was authorised by the user.
        self.candidates.clear();
        self.status = MatchStatus::Missing;
        self.note = note.into();
    }

    /// Bind a user-selected KiCad native candidate.  The candidate is kept in
    /// the list for auditability even when it had low or medium confidence.
    pub fn bind_user_candidate(&mut self, candidate: MatchCandidate) {
        self.selected = Some(candidate);
        self.status = MatchStatus::UserBound;
        self.requires_confirmation = false;
    }

    pub fn mark_jlc_fallback(&mut self, note: impl Into<String>) {
        self.selected = None;
        self.status = MatchStatus::JlcFallback;
        self.requires_confirmation = false;
        self.note = note.into();
    }
}

fn confidence(score: f64, conflicts: &[String]) -> Confidence {
    let _ = conflicts;
    if score >= 0.85 {
        Confidence::High
    } else if score >= 0.60 {
        Confidence::Medium
    } else {
        Confidence::Low
    }
}

fn weighted(component: &str, weight: f64, value: f64, detail: impl Into<String>) -> ScoreComponent {
    ScoreComponent {
        name: component.to_owned(),
        weight,
        value: value.clamp(0.0, 1.0),
        contribution: weight * value.clamp(0.0, 1.0),
        detail: detail.into(),
    }
}

fn score_total(parts: &[ScoreComponent]) -> f64 {
    parts.iter().map(|p| p.contribution).sum()
}

/// Match a normalized EasyEDA footprint against one KiCad footprint.
///
/// This is a hard-constraint matcher: identical names are never sufficient.
/// Pad-number sets, pad counts, SMD/through-hole class, and polarity markers
/// are checked before geometry is scored.
pub fn score_footprint(
    library: &str,
    candidate_name: &str,
    candidate: &FootprintGeometry,
    target: &FootprintGeometry,
    target_name_hint: Option<&str>,
) -> MatchCandidate {
    score_footprint_inner(
        library,
        candidate_name,
        candidate,
        target,
        target_name_hint,
        ComponentCategory::Unknown,
    )
}

/// Footprint scoring with the component designator/category as an additional
/// semantic guard.  This enables package-identity aliases (e.g. SOP-8 ↔
/// SOIC-8, R0603 ↔ 1608Metric) without allowing R0603 to cross-match C0603.
pub fn score_footprint_with_designator(
    library: &str,
    candidate_name: &str,
    candidate: &FootprintGeometry,
    target: &FootprintGeometry,
    target_name_hint: Option<&str>,
    designator: Option<&str>,
) -> MatchCandidate {
    let category_hint = designator
        .map(ComponentCategory::from_designator)
        .unwrap_or(ComponentCategory::Unknown);
    score_footprint_inner(
        library,
        candidate_name,
        candidate,
        target,
        target_name_hint,
        category_hint,
    )
}

fn score_footprint_inner(
    library: &str,
    candidate_name: &str,
    candidate: &FootprintGeometry,
    target: &FootprintGeometry,
    target_name_hint: Option<&str>,
    category_hint: ComponentCategory,
) -> MatchCandidate {
    let mut conflicts = Vec::new();
    let target_numbers: BTreeSet<String> = target
        .pads
        .iter()
        .map(|p| normalize_pad_number(&p.number))
        .collect();
    let candidate_numbers: BTreeSet<String> = candidate
        .pads
        .iter()
        .map(|p| normalize_pad_number(&p.number))
        .collect();
    if target.pads.len() != candidate.pads.len() {
        conflicts.push(format!(
            "焊盘数量不一致：{} vs {}",
            target.pads.len(),
            candidate.pads.len()
        ));
    }
    if target_numbers != candidate_numbers {
        let missing: Vec<_> = target_numbers
            .difference(&candidate_numbers)
            .cloned()
            .collect();
        let extra: Vec<_> = candidate_numbers
            .difference(&target_numbers)
            .cloned()
            .collect();
        conflicts.push(format!(
            "焊盘编号集合不一致：缺少 [{}]，多出 [{}]",
            missing.join(","),
            extra.join(",")
        ));
    }
    let target_th: BTreeSet<_> = target
        .pads
        .iter()
        .filter(|p| p.is_through_hole())
        .map(|p| normalize_pad_number(&p.number))
        .collect();
    let candidate_th: BTreeSet<_> = candidate
        .pads
        .iter()
        .filter(|p| p.is_through_hole())
        .map(|p| normalize_pad_number(&p.number))
        .collect();
    if target_th != candidate_th {
        conflicts.push(format!(
            "通孔/表贴类型不一致：目标通孔 [{}]，候选通孔 [{}]",
            Vec::from_iter(target_th.iter().cloned()).join(","),
            Vec::from_iter(candidate_th.iter().cloned()).join(",")
        ));
    }

    let identity_names: Vec<&str> = [target.name.as_str(), target_name_hint.unwrap_or("")]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect();
    let target_identity = PackageIdentity::infer_target(&identity_names, category_hint, target);
    let package_eval = target_identity.evaluate_candidate(candidate_name, library, candidate);
    let candidate_norm = normalize_package(candidate_name);
    let original_name_sim = [target_name_hint.unwrap_or(""), target.name.as_str()]
        .into_iter()
        .map(|name| {
            let normalized = normalize_package(name);
            if normalized.is_empty() {
                0.0
            } else if normalized == candidate_norm {
                1.0
            } else {
                let direct = text_similarity(&normalized, &candidate_norm);
                let stripped = strip_package_noise(&normalized);
                let cand_stripped = strip_package_noise(&candidate_norm);
                if !stripped.is_empty() && !cand_stripped.is_empty() {
                    direct.max(text_similarity(&stripped, &cand_stripped))
                } else {
                    direct
                }
            }
        })
        .fold(0.0_f64, f64::max);
    let name_sim = if package_eval.canonical_fast_path {
        1.0
    } else if package_eval.alias_compatible || target_identity.is_fast_lane_family() {
        // A compatible alias family or hand-solder variant is reviewable, but
        // only the canonical same-family identity takes the direct fast lane.
        // Candidates rejected by a recognized package identity (for example
        // SOT-23W / TSOT-23 next to SOT-23-3, C0603 vs R0603, or SOIC EP /
        // hand-solder variants) are capped below the auto-adoption threshold.
        original_name_sim.min(0.45)
    } else {
        original_name_sim
    };

    let number_score = if target_numbers == candidate_numbers && !candidate_numbers.is_empty() {
        1.0
    } else {
        intersection_ratio(&target_numbers, &candidate_numbers)
    };

    let geometry = geometry_fit(target, candidate);
    if geometry.residual_mm > 0.35 {
        conflicts.push(format!(
            "几何残差过大：{:.3} mm（容差 0.350 mm）",
            geometry.residual_mm
        ));
    }
    if geometry.size_mismatch > 0.35 {
        conflicts.push(format!(
            "焊盘尺寸偏差过大：{:.3} mm",
            geometry.size_mismatch
        ));
    }
    let geometry_score = (1.0 - geometry.residual_mm / 1.0).clamp(0.0, 1.0);
    let size_score = (1.0 - geometry.size_mismatch / 0.5).clamp(0.0, 1.0);
    let geometry_total = 0.8 * geometry_score + 0.2 * size_score;
    let compatible = if candidate_numbers == target_numbers
        && !candidate_numbers.is_empty()
        && target_th == candidate_th
    {
        1.0
    } else {
        0.0
    };
    let mut parts = vec![
        weighted(
            "name",
            0.25,
            name_sim,
            if package_eval.canonical_fast_path {
                package_eval.description.clone()
            } else {
                format!(
                    "目标 {target_norm} / 候选 {candidate_norm}",
                    target_norm = normalize_package(target_name_hint.unwrap_or(&target.name))
                )
            },
        ),
        weighted(
            "pad_numbers",
            0.20,
            number_score,
            format!(
                "目标 {} 个 / 候选 {} 个",
                target_numbers.len(),
                candidate_numbers.len()
            ),
        ),
        weighted(
            "geometry",
            0.35,
            geometry_total,
            format!(
                "刚体拟合残差 {:.4} mm，最大尺寸差 {:.4} mm",
                geometry.residual_mm, geometry.size_mismatch
            ),
        ),
        weighted(
            "pin_count",
            0.10,
            if target.pads.len() == candidate.pads.len() {
                1.0
            } else {
                0.0
            },
            format!("{} vs {}", target.pads.len(), candidate.pads.len()),
        ),
        weighted(
            "package_class",
            0.10,
            compatible,
            "表贴/通孔与焊盘编号集合".to_owned(),
        ),
    ];
    let score = score_total(&parts);
    // Keep components visible even if a conflict forces confirmation.
    if !conflicts.is_empty() {
        for p in &mut parts {
            p.value = p.value.clamp(0.0, 1.0);
        }
    }
    let mut reasons = vec![format!(
        "焊盘编号 {}；{}",
        if target_numbers == candidate_numbers {
            "一致"
        } else {
            "不一致"
        },
        if target_th == candidate_th {
            "通孔类型一致"
        } else {
            "通孔类型不一致"
        }
    )];
    if geometry.residual_mm <= 0.35 {
        reasons.push(format!(
            "几何配准通过，最大残差 {:.4} mm",
            geometry.residual_mm
        ));
    }
    if package_eval.alias_compatible {
        reasons.push(package_eval.description.clone());
    }
    let fast_path = package_eval.canonical_fast_path && conflicts.is_empty();
    if fast_path {
        reasons.push("KiCad 原生封装身份快车道：规范化别名 + 几何硬校验通过".to_owned());
    }
    MatchCandidate {
        library: library.to_owned(),
        asset_name: candidate_name.to_owned(),
        source_path: None,
        score,
        confidence: confidence(score, &conflicts),
        hard_conflicts: conflicts,
        reasons,
        score_breakdown: parts,
        fast_path,
    }
}

fn intersection_ratio(a: &BTreeSet<String>, b: &BTreeSet<String>) -> f64 {
    let union = a.union(b).count();
    if union == 0 {
        0.0
    } else {
        a.intersection(b).count() as f64 / union as f64
    }
}

fn strip_package_noise(value: &str) -> String {
    value
        .replace("LCSC_", "")
        .replace("_1608METRIC", "")
        .replace("_1005METRIC", "")
        .replace("_2012METRIC", "")
        .replace("_3216METRIC", "")
        .replace('_', "")
}

struct GeometryFit {
    residual_mm: f64,
    size_mismatch: f64,
}

/// Fit translation + an in-plane rotation (no reflection) using the ordered
/// matching pad numbers.  A direct Pro/EasyEDA-to-KiCad comparison keeps the
/// footprint orientation meaningful without mutating either asset.
fn geometry_fit(target: &FootprintGeometry, candidate: &FootprintGeometry) -> GeometryFit {
    let mut t_map = BTreeMap::new();
    for p in &target.pads {
        t_map.insert(normalize_pad_number(&p.number), p);
    }
    let mut c_map = BTreeMap::new();
    for p in &candidate.pads {
        c_map.insert(normalize_pad_number(&p.number), p);
    }
    let common: Vec<_> = t_map
        .keys()
        .filter(|key| c_map.contains_key(*key))
        .cloned()
        .collect();
    if common.is_empty() {
        return GeometryFit {
            residual_mm: f64::INFINITY,
            size_mismatch: f64::INFINITY,
        };
    }
    let tc: Vec<_> = common
        .iter()
        .map(|k| (t_map[k].x_mm, t_map[k].y_mm))
        .collect();
    let cc: Vec<_> = common
        .iter()
        .map(|k| (c_map[k].x_mm, c_map[k].y_mm))
        .collect();
    let t_centroid = centroid(&tc);
    let c_centroid = centroid(&cc);
    // Try a small fixed set of rotations including the identity.  A 4-way
    // 90-degree search is fast, deterministic, and enough for rectilinear
    // passive/IC footprints; scoring the best fit lets recognised 90-degree
    // rotations pass while a same-named but differently spaced footprint fails.
    let mut best_residual = f64::INFINITY;
    let mut best_size_mismatch = f64::INFINITY;
    for k in 0..4 {
        let angle = std::f64::consts::FRAC_PI_2 * k as f64;
        let (sin, cos) = angle.sin_cos();
        let mut max_err = 0.0_f64;
        for ((tx, ty), (cx, cy)) in tc.iter().zip(cc.iter()) {
            let dx = cx - c_centroid.0;
            let dy = cy - c_centroid.1;
            let rx = dx * cos - dy * sin + t_centroid.0;
            let ry = dx * sin + dy * cos + t_centroid.1;
            let ex = rx - tx;
            let ey = ry - ty;
            max_err = max_err.max((ex * ex + ey * ey).sqrt());
        }
        if max_err < best_residual {
            best_residual = max_err;
            // A 90/270-degree footprint rotation swaps the candidate pad's
            // local width/height in board axes.  Compare sizes in that same
            // orientation instead of flagging a correctly rotated SOP-8 as a
            // huge size mismatch.
            let swap = k % 2 == 1;
            best_size_mismatch = common
                .iter()
                .map(|key| {
                    let t = t_map[key];
                    let c = c_map[key];
                    let (cw, ch) = if swap {
                        (c.height_mm, c.width_mm)
                    } else {
                        (c.width_mm, c.height_mm)
                    };
                    ((t.width_mm - cw).abs() + (t.height_mm - ch).abs()) / 2.0
                })
                .fold(0.0_f64, f64::max);
        }
    }
    GeometryFit {
        residual_mm: best_residual,
        size_mismatch: best_size_mismatch,
    }
}

fn centroid(points: &[(f64, f64)]) -> (f64, f64) {
    let n = points.len() as f64;
    (
        points.iter().map(|p| p.0).sum::<f64>() / n,
        points.iter().map(|p| p.1).sum::<f64>() / n,
    )
}

/// Match a normalized EasyEDA symbol against one KiCad symbol.
/// Normalize a KiCad/EasyEDA pin name into a canonical cross-EDA token so
/// equivalent aliases (`C`/`K`/`CATHODE`, `~{RST}`/`NRST`/`RESET`,
/// `VDD_1`/`AVDD`/`VCC`, `VSS`/`AGND`/`GND`, `PA0-WKUP`/`PA0`) match cleanly.
fn canonical_pin_name(raw: &str) -> String {
    let mut s = raw.trim().to_ascii_uppercase();
    if let Some(inner) = s.strip_prefix("~{").and_then(|t| t.strip_suffix('}')) {
        s = inner.trim().to_owned();
    }
    let primary = s
        .split(['/', '-', ';', ','])
        .next()
        .unwrap_or("")
        .trim()
        .to_owned();
    let base = primary
        .trim_end_matches(|c: char| c.is_ascii_digit() || c == '_')
        .to_owned();
    match primary.as_str() {
        "N.C." | "DNC" | "NOCONNECT" | "NO_CONNECT" | "NC" => "NC".to_owned(),
        "CATHODE" | "KATHODE" => "K".to_owned(),
        "ANODE" => "A".to_owned(),
        "NRST" | "RST" | "RESET" | "NRESET" | "RST_N" | "~RST" => "RESET".to_owned(),
        "AGND" | "DGND" | "PGND" | "GND" | "VSS" | "V-" | "VS-" => "GND".to_owned(),
        "AVDD" | "DVDD" | "VDD" | "VCC" | "V+" | "VS+" => "VDD".to_owned(),
        _ => match base.as_str() {
            "GND" | "VSS" | "AGND" | "DGND" | "PGND" => "GND".to_owned(),
            "VDD" | "VCC" | "AVDD" | "DVDD" => "VDD".to_owned(),
            _ => primary,
        },
    }
}

/// Split an IC part number into `(alpha_family, series_number)` so unrelated
/// sibling series (`STM32F1` vs `STM32F0`, `LM358` vs `LM393`, `NE5532` vs
/// `NE555`, `ATMEGA328` vs `ATMEGA168`) are never confused by fuzzy similarity.
fn ic_family_series(name: &str) -> Option<(String, String)> {
    let clean: String = name
        .trim()
        .to_ascii_uppercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    if clean.len() < 4 {
        return None;
    }
    let alpha_end = clean.find(|c: char| c.is_ascii_digit())?;
    if alpha_end < 2 {
        return None;
    }
    let prefix = &clean[..alpha_end];
    let rest = &clean[alpha_end..];
    // Handle families with an embedded series letter+digit such as STM32F1 / GD32E2.
    if matches!(prefix, "STM" | "GD" | "HK" | "APM" | "CH") && rest.len() >= 4 {
        let d_end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
        if d_end >= 2 && d_end + 2 <= rest.len() {
            let sub_letter = rest.as_bytes()[d_end] as char;
            let sub_digit = rest.as_bytes()[d_end + 1] as char;
            if sub_letter.is_ascii_alphabetic() && sub_digit.is_ascii_digit() {
                return Some((
                    format!("{prefix}{}{sub_letter}", &rest[..d_end]),
                    sub_digit.to_string(),
                ));
            }
        }
    }
    let num_end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
    if num_end >= 2 {
        return Some((prefix.to_owned(), rest[..num_end].to_owned()));
    }
    None
}

/// Match KiCad multi-variant symbol names against a concrete MPN, e.g.
/// `STM32F103C_8-B_Tx` matching `STM32F103C8T6` or `STM32F103CBT6`.
fn kicad_symbol_pattern_matches(candidate: &str, target: &str) -> bool {
    let cand = candidate.trim();
    let targ = target.trim();
    if cand.is_empty() || targ.is_empty() {
        return false;
    }
    let cand_upper = cand.to_ascii_uppercase();
    let targ_upper = targ.to_ascii_uppercase();
    if cand_upper == targ_upper {
        return true;
    }
    let mut parts: Vec<String> = Vec::new();
    let bytes = cand.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'_' && i + 4 < bytes.len() && bytes[i + 2] == b'-' && bytes[i + 4] == b'_'
        {
            let a = (bytes[i + 1] as char).to_ascii_uppercase();
            let b = (bytes[i + 3] as char).to_ascii_uppercase();
            if a.is_ascii_alphanumeric() && b.is_ascii_alphanumeric() {
                parts.push(format!("[{a}|{b}]"));
                i += 5;
                continue;
            }
        }
        let ch = bytes[i] as char;
        if ch == 'x' && i + 1 == bytes.len() {
            parts.push("?".to_owned());
        } else {
            parts.push(ch.to_ascii_uppercase().to_string());
        }
        i += 1;
    }
    // Simple recursive match over single-char tokens.
    fn match_tokens(tokens: &[String], target: &[char]) -> bool {
        if tokens.is_empty() {
            return target.is_empty();
        }
        if target.is_empty() {
            return tokens.len() == 1 && tokens[0] == "?";
        }
        let tok = &tokens[0];
        let tc = target[0];
        let ok = if tok == "?" {
            tc.is_ascii_alphanumeric()
        } else if let Some(inner) = tok.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            if let Some((a, b)) = inner.split_once('|') {
                let ca = a.chars().next().unwrap_or('0');
                let cb = b.chars().next().unwrap_or('0');
                tc == ca || tc == cb || (ca <= cb && tc >= ca && tc <= cb)
            } else {
                false
            }
        } else {
            tok.chars().next() == Some(tc)
        };
        ok && match_tokens(&tokens[1..], &target[1..])
    }
    let target_chars: Vec<char> = targ_upper.chars().collect();
    let has_wildcard = parts.iter().any(|p| p == "?" || p.starts_with('['));
    has_wildcard && match_tokens(&parts, &target_chars)
}

pub fn score_symbol(
    library: &str,
    candidate_name: &str,
    candidate: &SymbolGeometry,
    target: &SymbolGeometry,
    designator: &str,
) -> MatchCandidate {
    let mut conflicts = Vec::new();
    let target_numbers: BTreeSet<String> = target
        .pins
        .iter()
        .map(|p| normalize_pad_number(&p.number))
        .collect();
    let candidate_numbers: BTreeSet<String> = candidate
        .pins
        .iter()
        .map(|p| normalize_pad_number(&p.number))
        .collect();
    if target.pins.len() != candidate.pins.len() {
        conflicts.push(format!(
            "引脚数量不一致：{} vs {}",
            target.pins.len(),
            candidate.pins.len()
        ));
    }
    if target_numbers != candidate_numbers {
        conflicts.push(format!(
            "引脚编号集合不一致：目标 [{}]，候选 [{}]",
            sorted_join(&target_numbers),
            sorted_join(&candidate_numbers)
        ));
    }
    let number_score = if target_numbers == candidate_numbers && !target_numbers.is_empty() {
        1.0
    } else {
        intersection_ratio(&target_numbers, &candidate_numbers)
    };
    let target_names: BTreeMap<String, String> = target
        .pins
        .iter()
        .map(|p| {
            (
                normalize_pad_number(&p.number),
                p.name.trim().to_ascii_lowercase(),
            )
        })
        .collect();
    let candidate_names: BTreeMap<String, String> = candidate
        .pins
        .iter()
        .map(|p| {
            (
                normalize_pad_number(&p.number),
                p.name.trim().to_ascii_lowercase(),
            )
        })
        .collect();
    let mut name_scores = Vec::new();
    for key in target_numbers.intersection(&candidate_numbers) {
        let a = target_names.get(key).map(String::as_str).unwrap_or("");
        let b = candidate_names.get(key).map(String::as_str).unwrap_or("");
        // Generic placeholder names (`~`) carry no evidence either way.
        let b_generic = b.is_empty() || b == "~";
        let a_generic = a.is_empty() || a == "~";
        let b_eff = if b_generic { "" } else { b };
        let a_eff = if a_generic { "" } else { a };
        if a_eff.is_empty() && b_eff.is_empty() {
            name_scores.push(1.0);
        } else if a_eff.eq_ignore_ascii_case(b_eff) {
            name_scores.push(1.0);
        } else if {
            let ca = canonical_pin_name(a_eff);
            let cb = canonical_pin_name(b_eff);
            !ca.is_empty() && ca == cb
        } {
            name_scores.push(0.95);
        } else if matches!(
            (library, candidate_name),
            ("Device", "D" | "D_Schottky" | "D_Zener" | "LED")
        ) && ((b_eff == "k" && a_eff == "c")
            || (matches!(b_eff, "k" | "a")
                && (a_eff.is_empty() || a_eff.chars().all(|c| c.is_ascii_digit()))))
        {
            // EasyEDA diode/LED symbols often number pins without carrying
            // polarity names, or name them `1`/`2`/`~`.  The native Device:D
            // family's K/A names are then compatible, not a 0.25 mismatch.
            name_scores.push(1.0);
        } else if a_eff.is_empty() || b_eff.is_empty() {
            // KiCad generic passives commonly name pins `~`, while EasyEDA's
            // resistor/capacitor records use pin numbers as names.  That is
            // compatible evidence, not a name conflict.
            let generic = b_generic && !a_eff.is_empty() && a.chars().all(|c| c.is_ascii_digit())
                || a_generic && !b_eff.is_empty() && b.chars().all(|c| c.is_ascii_digit());
            name_scores.push(if generic { 1.0 } else { 0.25 });
        } else if a_eff.contains(b_eff) || b_eff.contains(a_eff) {
            name_scores.push(0.65);
        } else {
            name_scores.push(text_similarity(a_eff, b_eff) * 0.5);
        }
    }
    let name_score = if name_scores.is_empty() {
        0.0
    } else {
        name_scores.iter().sum::<f64>() / name_scores.len() as f64
    };
    let norm_designator = normalize_designator_prefix(designator);
    let target_designator = normalize_designator_prefix(&target.designator);
    let candidate_designator = normalize_designator_prefix(&candidate.designator);
    let designator_score = if !norm_designator.is_empty()
        && (candidate_designator == norm_designator
            || candidate_name.eq_ignore_ascii_case(&norm_designator)
            || target_designator == norm_designator && candidate_designator.is_empty())
    {
        1.0
    } else if norm_designator.is_empty() {
        0.5
    } else {
        0.0
    };
    let mut name_asset_sim = text_similarity(
        &normalize_package(&target.name),
        &normalize_package(candidate_name),
    );
    if !norm_designator.is_empty() && candidate_name.eq_ignore_ascii_case(&norm_designator) {
        name_asset_sim = 1.0;
    } else if kicad_symbol_pattern_matches(candidate_name, &target.name) {
        name_asset_sim = 1.0;
    } else if let (Some((tp, ts)), Some((cp, cs))) = (
        ic_family_series(&target.name),
        ic_family_series(candidate_name),
    ) {
        if tp == cp && ts != cs {
            conflicts.push(format!("器件子系列不一致：{tp}{ts} vs {cp}{cs}"));
            name_asset_sim = name_asset_sim.min(0.4);
        }
    }
    let target_electrical: BTreeMap<String, String> = target
        .pins
        .iter()
        .map(|p| {
            (
                normalize_pad_number(&p.number),
                normalize_electrical(&p.electrical_type),
            )
        })
        .collect();
    let cand_electrical: BTreeMap<String, String> = candidate
        .pins
        .iter()
        .map(|p| {
            (
                normalize_pad_number(&p.number),
                normalize_electrical(&p.electrical_type),
            )
        })
        .collect();
    let electrical_matches = target_numbers
        .intersection(&candidate_numbers)
        .filter(|k| {
            let a = target_electrical
                .get(*k)
                .map(String::as_str)
                .unwrap_or("passive");
            let b = cand_electrical
                .get(*k)
                .map(String::as_str)
                .unwrap_or("passive");
            a == b || a == "passive" || b == "passive"
        })
        .count();
    let electrical_score = if target_numbers.is_empty() {
        0.0
    } else {
        electrical_matches as f64 / target_numbers.len() as f64
    };
    // Weights calibrated against the real `Device` library: pin compatibility
    // alone must not make every two-pin R-designated symbol high confidence.
    // The symbol/part name carries 30% so canonical `R` wins decisively while
    // uncommon compatible symbols remain Medium and require confirmation.
    let parts = vec![
        weighted(
            "pin_numbers",
            0.35,
            number_score,
            format!(
                "目标 [{}] / 候选 [{}]",
                sorted_join(&target_numbers),
                sorted_join(&candidate_numbers)
            ),
        ),
        weighted(
            "pin_names",
            0.20,
            name_score,
            "逐编号比较，空名/~ 的通用无源引脚按无信息兼容处理".to_owned(),
        ),
        weighted(
            "electrical_type",
            0.05,
            electrical_score,
            format!("同类或 passive 可兼容 {:.0}%", electrical_score * 100.0),
        ),
        weighted(
            "designator",
            0.10,
            designator_score,
            format!("目标 {norm_designator} / 候选 {candidate_designator}"),
        ),
        weighted(
            "asset_name",
            0.30,
            name_asset_sim,
            format!("{} ↔ {candidate_name}", target.name),
        ),
    ];
    let mut score = score_total(&parts);
    let mut reasons = Vec::new();
    if target_numbers == candidate_numbers {
        reasons.push(format!(
            "引脚编号集合完全一致（{} 个）",
            target_numbers.len()
        ));
    }
    if norm_designator == candidate_designator && !norm_designator.is_empty() {
        reasons.push(format!("位号前缀同为 {norm_designator}"));
    }
    if is_simulation_only_library(library) {
        // Simulation_SPICE:D has the same pins/name hint as Device:D and used
        // to tie at 1.0, forcing a review and tempting a LCEDA conversion of
        // an ordinary diode. Simulation primitives are never the physical
        // schematic symbol for a real part: keep them as manual candidates
        // only and cap the score below the automatic-adoption threshold.
        score = score.min(0.84);
        reasons.push("仿真专用库（Simulation_SPICE），仅作手工候选，不自动用于实物放置".to_owned());
    }
    MatchCandidate {
        library: library.to_owned(),
        asset_name: candidate_name.to_owned(),
        source_path: None,
        score,
        confidence: confidence(score, &conflicts),
        hard_conflicts: conflicts,
        reasons,
        score_breakdown: parts,
        fast_path: false,
    }
}

fn normalize_electrical(raw: &str) -> String {
    match raw.trim().to_ascii_uppercase().as_str() {
        "IN" | "INPUT" => "input".to_owned(),
        "OUT" | "OUTPUT" => "output".to_owned(),
        "IO" | "BIDI" | "BIDIR" => "bidirectional".to_owned(),
        "PWR" | "POWER" | "POWER_IN" => "power_in".to_owned(),
        "PASSIVE" | "" => "passive".to_owned(),
        other => other.to_ascii_lowercase(),
    }
}

/// Libraries holding simulation primitives rather than physical schematic
/// parts.  A symbol from here may still be chosen manually, but must not
/// compete with a real library (for example `Device:D`) for auto-placement.
fn is_simulation_only_library(library: &str) -> bool {
    library.eq_ignore_ascii_case("Simulation_SPICE")
}

fn sorted_join(set: &BTreeSet<String>) -> String {
    set.iter().cloned().collect::<Vec<_>>().join(",")
}

/// A conservative common-symbol hint table.  It is only a candidate ordering
/// hint; the caller must still pass pin-number and pin-name scoring.
pub fn common_symbol_names(designator: &str, pin_count: usize) -> &'static [&'static str] {
    match (normalize_designator_prefix(designator).as_str(), pin_count) {
        ("R", 2) => &["R", "R_Small", "R_Shunt"],
        ("C", 2) => &["C", "C_Small", "C_Polarized"],
        ("L", 2) => &["L", "L_Small", "L_Iron"],
        ("D", 2) => &["D", "D_Schottky", "D_Zener", "D_Light_Emitting", "LED"],
        ("Q", 3) => &["Q_NPN_BCE", "Q_NPN_CBE", "Q_NPN_EBC", "Q_PMOS_GSD"],
        _ => &[],
    }
}

/// Catalog facts used for category-based native symbol selection.  The
/// geometry matcher alone cannot distinguish an NPN from a PNP (or a diode
/// from an LED with the same two passive pins); these facts come from the
/// catalog row, never from guessing at a graphic.
#[derive(Debug, Clone, Copy, Default)]
pub struct SymbolContext<'a> {
    pub category: &'a str,
    pub subcategory: &'a str,
    pub mpn: &'a str,
    pub description: &'a str,
    pub designator: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanonicalSymbol {
    pub library: &'static str,
    pub name: String,
    pub reason: String,
    /// Target numbering is opposite to KiCad's native symbol
    /// (`1=A, 2=K` instead of `1=K, 2=A`).  A native canonical symbol may
    /// only be paired with a native footprint (`1=K, 2=A`); an LCEDA
    /// fallback footprint must remain `1=A, 2=K` and never be mixed with it.
    pub pin_swapped: bool,
}

fn contains_any(text: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| text.contains(needle))
}

fn bjt_is_pnp(mpn: &str, description: &str) -> Option<bool> {
    let evidence = format!("{} {}", mpn, description).to_ascii_lowercase();
    let mpn = mpn.trim().to_ascii_lowercase();
    const PNP_PREFIXES: &[&str] = &[
        "2sa", "2sb", "bc327", "bc328", "bc557", "bc558", "s8550", "mc8550", "ss8550",
        "s9012", "a1015", "2n3906", "2n2907", "mmbt3906", "mmbt2907", "mps2907", "tip32",
    ];
    const NPN_PREFIXES: &[&str] = &[
        "2sc", "2sd", "bc337", "bc338", "bc546", "bc547", "bc548", "s8050", "mc8050", "ss8050",
        "s9013", "s9014", "2n3904", "2n2222", "mmbt3904", "mmbt2222", "pn2222", "mps2222",
        "tip31", "tip41",
    ];
    let pnp = evidence.contains("pnp")
        || PNP_PREFIXES.iter().any(|prefix| mpn.starts_with(prefix));
    let npn = evidence.contains("npn")
        || NPN_PREFIXES.iter().any(|prefix| mpn.starts_with(prefix));
    match (pnp, npn) {
        (true, false) => Some(true),
        (false, true) => Some(false),
        _ => None,
    }
}

fn mos_is_p_channel(mpn: &str, description: &str) -> Option<bool> {
    let evidence = format!("{} {}", mpn, description).to_ascii_lowercase();
    let p = contains_any(
        &evidence,
        &["p-channel", "p channel", "p沟道", "p 沟道", "pmos", "p-mos"],
    );
    let n = contains_any(
        &evidence,
        &["n-channel", "n channel", "n沟道", "n 沟道", "nmos", "n-mos"],
    );
    if p != n {
        return Some(p);
    }
    if p && n {
        // Descriptions sometimes mention both families in a vendor blurb;
        // do not guess when the text itself is not exclusive.
        return None;
    }
    let mpn = mpn.trim().to_ascii_lowercase();
    const P_PREFIXES: &[&str] = &[
        "ao3401", "ao3407", "ao3415", "si2301", "si2303", "si2305", "si2323", "dmg2305",
        "dmg2307", "irlml6401", "irlml6402", "fds4435", "fds6675",
    ];
    const N_PREFIXES: &[&str] = &[
        "2n7002", "2n7000", "bs170", "bss138", "ao3400", "ao3402", "ao3404", "si2300",
        "si2302", "si2312", "irlml2502", "irlml6344", "irlz44n", "irlr7843", "dmg3415",
        "fds6680",
    ];
    let p = P_PREFIXES.iter().any(|prefix| mpn.starts_with(prefix));
    let n = N_PREFIXES.iter().any(|prefix| mpn.starts_with(prefix));
    match (p, n) {
        (true, false) => Some(true),
        (false, true) => Some(false),
        _ => None,
    }
}

fn canonical_symbol(
    library: &'static str,
    name: impl Into<String>,
    reason: impl Into<String>,
) -> CanonicalSymbol {
    CanonicalSymbol {
        library,
        name: name.into(),
        reason: reason.into(),
        pin_swapped: false,
    }
}

fn canonical_symbol_with_swap(
    library: &'static str,
    name: impl Into<String>,
    reason: impl Into<String>,
    pin_swapped: bool,
) -> CanonicalSymbol {
    CanonicalSymbol {
        library,
        name: name.into(),
        reason: reason.into(),
        pin_swapped,
    }
}

/// Category + pin-map rule for basic parts.  A basic part uses KiCad's own
/// canonical symbol and receives only the catalog metadata as properties;
/// only parts without a safe native mapping go to EasyEDA coordinate
/// conversion.  Every rule checks the actual pin numbers and names so a
/// swapped diode/LED or a non-standard transistor pinout is never mapped
/// onto a native symbol with a different pin meaning.
pub fn canonical_symbol_reference(
    context: &SymbolContext<'_>,
    target: &SymbolGeometry,
) -> Option<CanonicalSymbol> {
    let category = context.category.trim().to_ascii_lowercase();
    let subcategory = context.subcategory.trim().to_ascii_lowercase();
    let description = context.description.trim().to_ascii_lowercase();
    let evidence = format!(
        "{} {} {} {}",
        context.category, context.subcategory, context.mpn, context.description
    )
    .to_ascii_lowercase();
    let mut pins: Vec<&SymbolPin> = target.pins.iter().collect();
    pins.sort_by_key(|pin| {
        normalize_pad_number(&pin.number)
            .parse::<u32>()
            .unwrap_or(u32::MAX)
    });
    let numbers: Vec<String> = pins
        .iter()
        .map(|pin| normalize_pad_number(&pin.number))
        .collect();
    let expected: Vec<String> = (1..=pins.len()).map(|n| n.to_string()).collect();
    if pins.is_empty() || numbers != expected {
        return None;
    }
    let names: Vec<String> = pins
        .iter()
        .map(|pin| pin.name.trim().to_ascii_uppercase())
        .collect();
    let n = pins.len();
    let is_resistor = category.contains("resistor") || category.contains("电阻");
    let is_capacitor = category.contains("capacitor") || category.contains("电容");
    let is_inductor = category.contains("inductor") || category.contains("电感");
    let is_diode = category.contains("diode") || category.contains("二极管");
    let is_led_category = category.contains("optoelectronic")
        || category.contains("光电子")
        || category.contains("led");
    let is_transistor = category.contains("transistor")
        || category.contains("三极管")
        || category.contains("晶体管")
        || category.contains("场效应")
        || category.contains("mos");
    let is_crystal = category.contains("crystal")
        || category.contains("oscillator")
        || category.contains("晶振")
        || category.contains("晶体")
        || category.contains("振荡器")
        || category.contains("谐振器");
    // Diode/LED numbering is accepted in KiCad's polarity order, reversed
    // order, or neutral numeric/placeholder form.  Reversed order is kept
    // explicit through `pin_swapped` rather than silently swapping pins.
    let diode_pin_order = if n == 2 {
        if names == ["K", "A"]
            || names == ["C", "A"]
            || names == ["1", "2"]
            || names.iter().all(|name| name.is_empty() || name == "~")
        {
            Some(false)
        } else if names == ["A", "K"] || names == ["A", "C"] {
            Some(true)
        } else {
            None
        }
    } else {
        None
    };

    if is_resistor
        && n == 2
        && !contains_any(
            &evidence,
            &[
                "potentiometer", "trimmer", "rheostat", "network", "array", "可变电阻", "电位器",
                "排阻", "光敏电阻",
            ],
        )
    {
        return Some(canonical_symbol(
            "Device",
            "R",
            "类别映射：固定电阻（2 引脚 1/2）→ KiCad 原生 Device:R；仅注入料号字段并绑定原生封装",
        ));
    }

    if is_capacitor
        && n == 2
        && !contains_any(
            &evidence,
            &[
                "polarized", "electrolytic", "tantalum", "aluminum", "polymer",
                "supercapacitor", "电解", "钽", "有极性",
            ],
        )
    {
        return Some(canonical_symbol(
            "Device",
            "C",
            "类别映射：无极性电容（2 引脚 1/2）→ KiCad 原生 Device:C；仅注入料号字段并绑定原生封装",
        ));
    }

    if is_inductor && n == 2 {
        return Some(canonical_symbol(
            "Device",
            "L",
            "类别映射：电感（2 引脚 1/2）→ KiCad 原生 Device:L；仅注入料号字段并绑定原生封装",
        ));
    }

    if (is_led_category || contains_any(&evidence, &["led", "发光二极管"]))
        && contains_any(&evidence, &["led", "发光二极管"])
        && diode_pin_order.is_some()
    {
        let swapped = diode_pin_order.unwrap_or(false);
        let reason = if swapped {
            "类别映射：LED（目标引脚 1=A 2=K 与 KiCad 相反）→ KiCad 原生 Device:LED，pin_swapped=true；仅搭配原生 1=K/2=A 封装，回滚封装保持 1=A/2=K 严禁混用"
        } else {
            "类别映射：LED → KiCad 原生 Device:LED；仅注入料号字段并绑定原生封装"
        };
        return Some(canonical_symbol_with_swap(
            "Device",
            "LED",
            reason,
            swapped,
        ));
    }

    if is_diode {
        if let Some(swapped) = diode_pin_order {
            let (name, label) = if contains_any(&evidence, &["schottky", "肖特基"]) {
                ("D_Schottky", "肖特基二极管")
            } else if contains_any(&evidence, &["zener", "稳压"]) {
                ("D_Zener", "稳压二极管")
            } else {
                ("D", "二极管")
            };
            let pin_note = if swapped {
                "目标引脚 1=A 2=K 与 KiCad 相反，pin_swapped=true；仅搭配原生 1=K/2=A 封装，回滚封装保持 1=A/2=K 严禁混用"
            } else {
                "引脚 1=K 2=A"
            };
            return Some(canonical_symbol_with_swap(
                "Device",
                name,
                format!(
                    "类别映射：{label}（{pin_note}）→ KiCad 原生 Device:{name}；仅注入料号字段并绑定原生封装"
                ),
                swapped,
            ));
        }
    }

    if is_transistor && n == 3 {
        let order: String = names.concat();
        if matches!(
            order.as_str(),
            "BEC" | "BCE" | "CBE" | "CEB" | "EBC" | "ECB"
        ) {
            let pnp = bjt_is_pnp(context.mpn, context.description)?;
            let kind = if pnp { "PNP" } else { "NPN" };
            let name = format!("Q_{kind}_{order}");
            return Some(canonical_symbol(
                "Transistor_BJT",
                name.clone(),
                format!(
                    "类别映射：{kind} 双极三极管（引脚 {}）→ KiCad 原生 Transistor_BJT:{name}；仅注入料号字段并绑定原生封装",
                    pin_map_summary(&names)
                ),
            ));
        }
        if matches!(order.as_str(), "GSD" | "GDS" | "SGD" | "SDG" | "DGS" | "DSG") {
            let p_channel = mos_is_p_channel(context.mpn, context.description)?;
            let kind = if p_channel { "PMOS" } else { "NMOS" };
            let name = format!("Q_{kind}_{order}");
            return Some(canonical_symbol(
                "Transistor_FET",
                name.clone(),
                format!(
                    "类别映射：{} 沟道 MOSFET（引脚 {}）→ KiCad 原生 Transistor_FET:{name}；仅注入料号字段并绑定原生封装",
                    if p_channel { "P" } else { "N" },
                    pin_map_summary(&names)
                ),
            ));
        }
    }

    if is_crystal && n == 2 {
        return Some(canonical_symbol(
            "Device",
            "Crystal",
            "类别映射：两脚晶振/谐振器（引脚 1/2）→ KiCad 原生 Device:Crystal；仅注入料号字段并绑定原生封装",
        ));
    }
    if is_crystal
        && n == 4
        && contains_any(&names[0], &["OSC1", "X1", "XI"])
        && contains_any(&names[2], &["OSC2", "X2", "XO"])
        && names[1].contains("GND")
        && names[3].contains("GND")
    {
        return Some(canonical_symbol(
            "Device",
            "Crystal_GND24",
            "类别映射：四脚 3225 晶振（1/3 振荡端，2/4 GND）→ KiCad 原生 Device:Crystal_GND24；仅注入料号字段并绑定原生封装",
        ));
    }

    let opamp_evidence = format!("{} {} {} {}", subcategory, description, context.mpn, category);
    let opamp_reject = format!("{} {} {}", subcategory, description, context.mpn);
    if n == 8
        && contains_any(
            &opamp_evidence,
            &["operational amplifier", "op amp", "opamp", "运算放大"],
        )
        && !contains_any(&opamp_reject, &["comparator", "比较器"])
        && names[0].starts_with("OUT")
        && names[6].starts_with("OUT")
        && names[1].contains("IN")
        && names[1].ends_with('-')
        && names[2].contains("IN")
        && names[2].ends_with('+')
        && contains_any(&names[3], &["GND", "VCC-", "VSS", "VEE", "V-"])
        && names[4].contains("IN")
        && names[4].ends_with('+')
        && names[5].contains("IN")
        && names[5].ends_with('-')
        && contains_any(&names[7], &["VCC+", "VDD", "V+"])
    {
        return Some(canonical_symbol(
            "Amplifier_Operational",
            "Opamp_Dual",
            "类别映射：标准双运算放大器（1/2/3 与 5/6/7 两通道，4/8 电源）→ KiCad 原生 Amplifier_Operational:Opamp_Dual；仅注入料号字段并绑定原生封装",
        ));
    }

    None
}

fn pin_map_summary(names: &[String]) -> String {
    names
        .iter()
        .enumerate()
        .map(|(index, name)| format!("{}={name}", index + 1))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Among near-identical high-confidence crystal footprints, KiCad's generic
/// `Crystal_SMD_3225-4Pin_3.2x2.5mm` is the canonical choice over vendor
/// variants with identical land patterns.  Returns the promoted reference.
pub fn promote_generic_crystal_footprint(
    category: &str,
    candidates: &mut Vec<MatchCandidate>,
) -> Option<String> {
    if !category.to_ascii_lowercase().contains("crystal") {
        return None;
    }
    let reference = "Crystal:Crystal_SMD_3225-4Pin_3.2x2.5mm";
    let position = candidates
        .iter()
        .position(|candidate| candidate.reference() == reference && candidate.eligible_for_auto())?;
    let mut chosen = candidates.remove(position);
    chosen.score = 1.0;
    chosen.confidence = Confidence::High;
    chosen.hard_conflicts.clear();
    chosen.fast_path = true;
    chosen
        .reasons
        .push("类别映射：四脚 3225 晶振 → 通用 KiCad 原生封装（优先于同焊盘厂商变体）".to_owned());
    candidates.insert(0, chosen);
    Some(reference.to_owned())
}

/// Match explanatory metadata, kept free of I/O so the UI and CLI can share it.
pub fn match_component_context(part: &CatalogPart, detail: Option<&ComponentDetail>) -> String {
    let lcsc = detail.map(|d| d.lcsc.as_str()).unwrap_or(&part.lcsc);
    let mpn = detail
        .map(|d| d.mpn.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(&part.mpn);
    let package = detail
        .map(|d| d.package.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(&part.package);
    let lib = match detail.map(|d| d.library_type).unwrap_or(part.library_type) {
        LibraryType::Basic => "Basic",
        LibraryType::Preferred => "Preferred",
        LibraryType::Extended => "Extended",
        LibraryType::Unknown => "未知库类型",
    };
    format!("{lcsc} · {mpn} · {package} · {lib}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PadGeometry, PadLayer, PadShape, SymbolPin};

    fn pad(number: &str, x: f64, y: f64, w: f64, h: f64) -> PadGeometry {
        PadGeometry {
            number: number.to_owned(),
            x_mm: x,
            y_mm: y,
            rotation_deg: 0.0,
            width_mm: w,
            height_mm: h,
            shape: PadShape::Rect,
            layer: PadLayer::Top,
            hole_diameter_mm: None,
            hole_slot_mm: None,
        }
    }

    fn fp(name: &str, pads: Vec<PadGeometry>) -> FootprintGeometry {
        FootprintGeometry {
            name: name.to_owned(),
            pads,
        }
    }

    #[test]
    fn matching_0603_is_high_confidence() {
        let target = fp(
            "R0603",
            vec![
                pad("1", -0.753364, 0.0, 0.806475, 0.864006),
                pad("2", 0.753364, 0.0, 0.806475, 0.864006),
            ],
        );
        let candidate = fp(
            "R_0603_1608Metric",
            vec![
                pad("1", -0.825, 0.0, 0.8, 0.95),
                pad("2", 0.825, 0.0, 0.8, 0.95),
            ],
        );
        let result = score_footprint(
            "Resistor_SMD",
            "R_0603_1608Metric",
            &candidate,
            &target,
            Some("R0603"),
        );
        assert!(
            result.hard_conflicts.is_empty(),
            "{:?}",
            result.hard_conflicts
        );
        assert!(result.score >= 0.85, "score {}", result.score);
        assert!(result.eligible_for_auto());
    }

    #[test]
    fn same_name_wrong_pad_count_is_rejected() {
        let target = fp(
            "SOT-23-3",
            vec![
                pad("1", -1.0, -0.95, 0.6, 0.7),
                pad("2", 1.0, -0.95, 0.6, 0.7),
                pad("3", 0.0, 0.95, 0.6, 0.7),
            ],
        );
        let candidate = fp(
            "SOT-23-3",
            vec![
                pad("1", -1.0, -0.95, 0.6, 0.7),
                pad("2", 1.0, -0.95, 0.6, 0.7),
                pad("3", 0.0, 0.95, 0.6, 0.7),
                pad("4", 0.0, 1.9, 0.6, 0.7),
            ],
        );
        let result = score_footprint(
            "Package_TO_SOT_SMD",
            "SOT-23-3",
            &candidate,
            &target,
            Some("SOT-23-3"),
        );
        assert!(!result.hard_conflicts.is_empty());
        assert!(!result.eligible_for_auto());
    }

    #[test]
    fn same_pin_count_wrong_spacing_rejected() {
        let target = fp(
            "R0603",
            vec![
                pad("1", -0.753, 0.0, 0.806, 0.864),
                pad("2", 0.753, 0.0, 0.806, 0.864),
            ],
        );
        let candidate = fp(
            "R_0603_1608Metric",
            vec![
                pad("1", -1.5, 0.0, 0.806, 0.864),
                pad("2", 1.5, 0.0, 0.806, 0.864),
            ],
        );
        let result = score_footprint(
            "Resistor_SMD",
            "R_0603_1608Metric",
            &candidate,
            &target,
            Some("R0603"),
        );
        assert!(result
            .hard_conflicts
            .iter()
            .any(|message| message.contains("几何残差")));
        assert!(!result.eligible_for_auto());
    }

    #[test]
    fn medium_candidate_requires_confirmation() {
        let candidate = MatchCandidate {
            library: "Package_TO_SOT_SMD".to_owned(),
            asset_name: "SOT-23-3".to_owned(),
            source_path: None,
            score: 0.72,
            confidence: Confidence::Medium,
            hard_conflicts: vec![],
            reasons: vec!["测试".to_owned()],
            score_breakdown: vec![],
            fast_path: false,
        };
        let result =
            AssetMatch::from_candidates(AssetKind::Footprint, vec![candidate], "候选需确认");
        assert!(result.selected.is_none());
        assert!(result.requires_confirmation);
        assert_eq!(result.status, MatchStatus::PendingUser);
        assert!(!result.fallback_is_unlocked());
        let mut approved = result.clone();
        approved.approve_fallback("用户拒绝候选");
        assert!(approved.fallback_is_unlocked());
    }

    #[test]
    fn near_tied_high_candidates_still_require_review() {
        let candidate = |name: &str, score: f64| MatchCandidate {
            library: "Device".to_owned(),
            asset_name: name.to_owned(),
            source_path: None,
            score,
            confidence: Confidence::High,
            hard_conflicts: vec![],
            reasons: vec![],
            score_breakdown: vec![],
            fast_path: false,
        };
        let result = AssetMatch::from_candidates(
            AssetKind::Symbol,
            vec![candidate("R_A", 0.97), candidate("R_B", 0.955)],
            "ambiguous",
        );
        assert!(result.selected.is_none());
        assert!(result.requires_confirmation);
        assert_eq!(result.status, MatchStatus::PendingUser);
        assert!(!result.fallback_is_unlocked());
    }

    #[test]
    fn same_name_with_wrong_polarity_feature_is_not_auto() {
        let mut th_target = pad("1", 0.0, 0.0, 1.0, 1.0);
        th_target.layer = PadLayer::Multi;
        th_target.hole_diameter_mm = Some(0.6);
        let target = fp(
            "CONN",
            vec![th_target.clone(), pad("2", 2.54, 0.0, 1.0, 1.0)],
        );
        let candidate = fp(
            "CONN",
            vec![pad("1", 0.0, 0.0, 1.0, 1.0), pad("2", 2.54, 0.0, 1.0, 1.0)],
        );
        let result = score_footprint("Connector", "CONN", &candidate, &target, Some("CONN"));
        assert!(!result.eligible_for_auto());
    }

    #[test]
    fn unrelated_pin_compatible_symbol_is_not_auto_adopted() {
        let target = SymbolGeometry {
            name: "0603WAF1002T5E".into(),
            designator: "R".into(),
            pins: vec![
                SymbolPin {
                    number: "1".into(),
                    name: "1".into(),
                    electrical_type: "IN".into(),
                    x_mm: 0.0,
                    y_mm: 0.0,
                    rotation_deg: 0.0,
                    length_mm: 1.0,
                    unit: None,
                },
                SymbolPin {
                    number: "2".into(),
                    name: "2".into(),
                    electrical_type: "IN".into(),
                    x_mm: 0.0,
                    y_mm: 0.0,
                    rotation_deg: 0.0,
                    length_mm: 1.0,
                    unit: None,
                },
            ],
        };
        let candidate = SymbolGeometry {
            name: "Crystal".into(),
            designator: "Y".into(),
            pins: vec![
                SymbolPin {
                    number: "1".into(),
                    name: "~".into(),
                    electrical_type: "passive".into(),
                    x_mm: 0.0,
                    y_mm: 0.0,
                    rotation_deg: 0.0,
                    length_mm: 1.0,
                    unit: None,
                },
                SymbolPin {
                    number: "2".into(),
                    name: "~".into(),
                    electrical_type: "passive".into(),
                    x_mm: 0.0,
                    y_mm: 0.0,
                    rotation_deg: 0.0,
                    length_mm: 1.0,
                    unit: None,
                },
            ],
        };
        let scored = score_symbol("Device", "Crystal", &candidate, &target, "R");
        assert!(
            scored.score < 0.85,
            "unrelated symbol must not be auto: {scored:?}"
        );
        assert!(!scored.eligible_for_auto());
    }

    #[test]
    fn simulation_spice_symbol_never_ties_with_a_real_device_symbol() {
        let target = SymbolGeometry {
            name: "1N4148W T4".into(),
            designator: "D".into(),
            pins: vec![
                SymbolPin {
                    number: "1".into(),
                    name: "1".into(),
                    electrical_type: "passive".into(),
                    x_mm: 0.0,
                    y_mm: 0.0,
                    rotation_deg: 0.0,
                    length_mm: 1.0,
                    unit: None,
                },
                SymbolPin {
                    number: "2".into(),
                    name: "2".into(),
                    electrical_type: "passive".into(),
                    x_mm: 0.0,
                    y_mm: 0.0,
                    rotation_deg: 0.0,
                    length_mm: 1.0,
                    unit: None,
                },
            ],
        };
        let real = score_symbol("Device", "D", &target, &target, "D");
        let spice = score_symbol("Simulation_SPICE", "D", &target, &target, "D");
        assert!(real.eligible_for_auto(), "{real:?}");
        assert_eq!(real.score, 1.0);
        assert!(!spice.eligible_for_auto(), "{spice:?}");
        assert!(spice.score <= 0.84, "{spice:?}");
        assert_eq!(spice.confidence, Confidence::Medium);
        let result =
            AssetMatch::from_candidates(AssetKind::Symbol, vec![spice, real], "diode symbol");
        assert_eq!(result.status, MatchStatus::KiCadMatched);
        let selected = result.selected.expect("real Device:D should auto-select");
        assert_eq!(selected.library, "Device");
        assert_eq!(selected.asset_name, "D");
        assert!(!result.requires_confirmation);
    }

    #[test]
    fn sot23_close_alias_names_are_capped_to_review() {
        let target = fp(
            "SOT-23-3_L2.9-W1.6-P1.90-LS2.8-BR",
            vec![
                pad("1", 1.235075, 0.94996, 1.0700004, 0.5999988),
                pad("2", 1.235075, -0.94996, 1.0700004, 0.5999988),
                pad("3", -1.235075, 0.0, 1.0700004, 0.5999988),
            ],
        );
        let candidate_geometry = fp(
            "candidate",
            vec![
                pad("1", -1.1375, -0.95, 1.325, 0.6),
                pad("2", -1.1375, 0.95, 1.325, 0.6),
                pad("3", 1.1375, 0.0, 1.325, 0.6),
            ],
        );
        let direct = score_footprint_with_designator(
            "Package_TO_SOT_SMD",
            "SOT-23-3",
            &candidate_geometry,
            &target,
            Some("SOT-23-3"),
            Some("Q"),
        );
        assert!(direct.fast_path && direct.eligible_for_auto(), "{direct:?}");

        for alias in ["SOT-23W", "TSOT-23", "SC-59"] {
            let scored = score_footprint_with_designator(
                "Package_TO_SOT_SMD",
                alias,
                &candidate_geometry,
                &target,
                Some("SOT-23-3"),
                Some("Q"),
            );
            assert!(
                !scored.eligible_for_auto(),
                "near-alias {alias} must remain review: {scored:?}"
            );
            assert!(!scored.fast_path, "{alias}");
        }
    }

    fn symbol_from_pins(pins: &[(&str, &str)]) -> SymbolGeometry {
        SymbolGeometry {
            name: "target".into(),
            designator: "U".into(),
            pins: pins
                .iter()
                .map(|(number, name)| SymbolPin {
                    number: (*number).into(),
                    name: (*name).into(),
                    electrical_type: "passive".into(),
                    x_mm: 0.0,
                    y_mm: 0.0,
                    rotation_deg: 0.0,
                    length_mm: 2.54,
                    unit: None,
                })
                .collect(),
        }
    }

    fn context<'a>(
        category: &'a str,
        subcategory: &'a str,
        mpn: &'a str,
        description: &'a str,
    ) -> SymbolContext<'a> {
        SymbolContext {
            category,
            subcategory,
            mpn,
            description,
            designator: "U",
        }
    }

    fn canonical(ctx: &SymbolContext<'_>, pins: &[(&str, &str)]) -> Option<String> {
        canonical_symbol_reference(ctx, &symbol_from_pins(pins))
            .map(|symbol| format!("{}:{}", symbol.library, symbol.name))
    }

    #[test]
    fn category_mapping_selects_canonical_basic_symbols() {
        let two = [("1", ""), ("2", "")];
        let ctx = context("Resistors", "Chip Resistors", "0603WAF1002T5E", "10kΩ");
        assert_eq!(canonical(&ctx, &two).as_deref(), Some("Device:R"));
        assert_eq!(
            canonical(
                &context("Resistors", "Trimmer Potentiometers", "X", "variable"),
                &two
            ),
            None
        );
        assert_eq!(
            canonical(
                &context("Capacitors", "MLCC - SMD/SMT", "CL10B105", "1uF X7R"),
                &two
            )
            .as_deref(),
            Some("Device:C")
        );
        assert_eq!(
            canonical(
                &context("Capacitors", "Aluminum Electrolytic", "X", "100uF polarized electrolytic"),
                &two
            ),
            None
        );
        assert_eq!(
            canonical(
                &context("Inductors, Coils, Chokes", "Power Inductors", "LQW18", "200nH"),
                &two
            )
            .as_deref(),
            Some("Device:L")
        );

        let diode = context("Diodes", "Switching Diodes", "1N4148W", "Switching Diode");
        assert_eq!(
            canonical(&diode, &[("1", "K"), ("2", "A")]).as_deref(),
            Some("Device:D")
        );
        assert_eq!(
            canonical(
                &context("Diodes", "Schottky Diodes", "SS34", "Schottky Barrier Diode"),
                &[("1", "K"), ("2", "A")]
            )
            .as_deref(),
            Some("Device:D_Schottky")
        );
        assert_eq!(
            canonical(
                &context("Diodes", "Zener Diodes", "BZT52", "Zener Diode"),
                &[("1", "K"), ("2", "A")]
            )
            .as_deref(),
            Some("Device:D_Zener")
        );
        // Swapped anode/cathode numbering maps to Device:D with pin_swapped = true
        // (must only be paired with a native 1=K, 2=A footprint).
        let swapped = canonical_symbol_reference(&diode, &symbol_from_pins(&[("1", "A"), ("2", "K")]))
            .expect("swapped diode should map with pin_swapped=true");
        assert_eq!(format!("{}:{}", swapped.library, swapped.name), "Device:D");
        assert!(swapped.pin_swapped);
        assert_eq!(
            canonical(
                &context("Optoelectronics", "LEDs", "KT-0603R", "Red LED 0603"),
                &[("1", "K"), ("2", "A")]
            )
            .as_deref(),
            Some("Device:LED")
        );
    }

    #[test]
    fn category_mapping_selects_canonical_transistors_with_polarity() {
        let pnp_pins = [("1", "B"), ("2", "E"), ("3", "C")];
        let pnp = context(
            "Transistors/Thyristors",
            "Bipolar (BJT)",
            "2SA812(RANGE:300-400)",
            "PNP 100mA 50V",
        );
        assert_eq!(
            canonical(&pnp, &pnp_pins).as_deref(),
            Some("Transistor_BJT:Q_PNP_BEC")
        );
        let npn_pins = [("1", "B"), ("2", "C"), ("3", "E")];
        let npn = context(
            "Transistors/Thyristors",
            "Bipolar (BJT)",
            "S8050",
            "NPN 500mA",
        );
        assert_eq!(
            canonical(&npn, &npn_pins).as_deref(),
            Some("Transistor_BJT:Q_NPN_BCE")
        );
        // Unknown polarity or a different pinout is never guessed.
        assert_eq!(
            canonical(
                &context("Transistors/Thyristors", "Bipolar (BJT)", "X123", "BJT"),
                &pnp_pins
            ),
            None
        );
        assert_eq!(
            canonical(&pnp, &[("1", "B"), ("2", "C"), ("3", "E")]).as_deref(),
            Some("Transistor_BJT:Q_PNP_BCE")
        );
        assert_eq!(canonical(&pnp, &[("1", "1"), ("2", "2"), ("3", "3")]), None);

        let nmos_pins = [("1", "G"), ("2", "S"), ("3", "D")];
        let nmos = context(
            "Transistors/Thyristors",
            "MOSFETs",
            "2N7002",
            "N-Channel 60V 115mA",
        );
        assert_eq!(
            canonical(&nmos, &nmos_pins).as_deref(),
            Some("Transistor_FET:Q_NMOS_GSD")
        );
        let pmos = context(
            "Transistors/Thyristors",
            "MOSFETs",
            "AO3401",
            "P-Channel -30V",
        );
        assert_eq!(
            canonical(&pmos, &nmos_pins).as_deref(),
            Some("Transistor_FET:Q_PMOS_GSD")
        );
        assert_eq!(
            canonical(
                &context("Transistors/Thyristors", "MOSFETs", "X1", "MOSFET"),
                &nmos_pins
            ),
            None
        );
    }

    #[test]
    fn category_mapping_selects_crystal_and_dual_opamp_symbols() {
        let crystal_pins = [("1", "OSC1"), ("2", "GND"), ("3", "OSC2"), ("4", "GND")];
        let crystal = context(
            "Crystals, Oscillators, Resonators",
            "Crystals",
            "X322525MMB4SI",
            "25MHz 3225 Crystal Oscillator",
        );
        assert_eq!(
            canonical(&crystal, &crystal_pins).as_deref(),
            Some("Device:Crystal_GND24")
        );
        assert_eq!(
            canonical(&crystal, &[("1", "1"), ("2", "2")]).as_deref(),
            Some("Device:Crystal")
        );
        // A four-pin part with non-crystal pin meanings stays dynamic.
        assert_eq!(
            canonical(
                &crystal,
                &[("1", "VCC"), ("2", "GND"), ("3", "OUT"), ("4", "EN")]
            ),
            None
        );

        let opamp_pins = [
            ("1", "OUT1"),
            ("2", "IN1-"),
            ("3", "IN1+"),
            ("4", "VCC-/GND"),
            ("5", "IN2+"),
            ("6", "IN2-"),
            ("7", "OUT2"),
            ("8", "VCC+"),
        ];
        let opamp = context(
            "Amplifiers/Comparators",
            "Operational Amplifier",
            "NE5532DR",
            "Dual Operational Amplifier",
        );
        assert_eq!(
            canonical(&opamp, &opamp_pins).as_deref(),
            Some("Amplifier_Operational:Opamp_Dual")
        );
        let comparator = context(
            "Amplifiers/Comparators",
            "Comparators",
            "LM393DR",
            "Dual Comparator",
        );
        assert_eq!(canonical(&comparator, &opamp_pins), None);
        assert_eq!(
            canonical(
                &context("Connectors", "Pin Headers", "PZ254", "1x4P 2.54mm"),
                &[("1", "1"), ("2", "2"), ("3", "3"), ("4", "4")]
            ),
            None
        );
    }

    fn high_candidate(library: &str, name: &str, score: f64) -> MatchCandidate {
        MatchCandidate {
            library: library.to_owned(),
            asset_name: name.to_owned(),
            source_path: None,
            score,
            confidence: Confidence::High,
            hard_conflicts: vec![],
            reasons: vec![],
            score_breakdown: vec![],
            fast_path: false,
        }
    }

    #[test]
    fn generic_crystal_footprint_is_preferred_among_vendor_variants() {
        let mut candidates = vec![
            high_candidate("Crystal", "Crystal_SMD_Abracon_ABM8G-4Pin_3.2x2.5mm", 0.862),
            high_candidate("Crystal", "Crystal_SMD_3225-4Pin_3.2x2.5mm", 0.862),
            high_candidate("Crystal", "Crystal_SMD_TXC_7M-4Pin_3.2x2.5mm", 0.862),
        ];
        assert_eq!(
            promote_generic_crystal_footprint("Crystals, Oscillators, Resonators", &mut candidates)
                .as_deref(),
            Some("Crystal:Crystal_SMD_3225-4Pin_3.2x2.5mm")
        );
        let match_result =
            AssetMatch::from_candidates(AssetKind::Footprint, candidates, "crystal")
                .selected
                .expect("generic crystal footprint should auto-select");
        assert_eq!(
            match_result.reference(),
            "Crystal:Crystal_SMD_3225-4Pin_3.2x2.5mm"
        );
        assert!(match_result.fast_path);

        let mut unrelated = vec![high_candidate(
            "Crystal",
            "Crystal_SMD_3225-4Pin_3.2x2.5mm",
            0.862,
        )];
        assert_eq!(
            promote_generic_crystal_footprint("Resistors", &mut unrelated),
            None
        );
    }
}
