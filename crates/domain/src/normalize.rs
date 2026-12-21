use crate::DomainError;

/// Normalize and validate a supplier part number.
pub fn normalize_lcsc(raw: &str) -> Result<String, DomainError> {
    let code = raw.trim().to_ascii_uppercase();
    let valid = code.len() >= 2
        && code.len() <= 24
        && code.starts_with('C')
        && code[1..].bytes().all(|b| b.is_ascii_digit());
    if valid {
        Ok(code)
    } else {
        Err(DomainError::InvalidLcsc(raw.to_owned()))
    }
}

/// Normalize human-entered package names for alias and exact comparisons.
pub fn normalize_package(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_uppercase());
        } else if ch == '.' && !out.ends_with('_') && !out.is_empty() {
            out.push('_');
        } else if matches!(ch, '-' | '_' | ' ' | '/' | '\\')
            && !out.ends_with('_')
            && !out.is_empty()
        {
            out.push('_');
        }
    }
    while out.ends_with('_') {
        out.pop();
    }
    out
}

/// EasyEDA pad numbers are strings.  Leading zeroes are ignored only for
/// pairing, never for display or generated source metadata.
pub fn normalize_pad_number(raw: &str) -> String {
    let trimmed = raw.trim();
    let stripped = trimmed.trim_start_matches('0');
    if stripped.is_empty() {
        if trimmed.is_empty() {
            String::new()
        } else {
            "0".to_owned()
        }
    } else {
        stripped.to_owned()
    }
}

/// Normalize a component designator prefix (`R1` -> `R`, `U?` -> `U`).
pub fn normalize_designator_prefix(raw: &str) -> String {
    raw.trim()
        .trim_end_matches(|c: char| c == '?' || c.is_ascii_digit())
        .trim_end_matches('_')
        .to_ascii_uppercase()
}

/// Turn arbitrary supplier/footprint text into a portable file stem.
///
/// Only ASCII letters, digits, `_`, and `-` survive.  Empty or dot-only inputs
/// fall back to `unnamed`; the caller still supplies the authoritative LCSC
/// code as the primary filename component.
pub fn safe_file_stem(raw: &str, max_len: usize) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-') {
            out.push(ch);
        } else if !out.ends_with('_') {
            out.push('_');
        }
        if out.len() >= max_len {
            break;
        }
    }
    let out = out.trim_matches('_').to_owned();
    if out.is_empty() {
        "unnamed".to_owned()
    } else {
        out
    }
}

/// Convert mil to millimetres (EasyEDA Pro footprint PAD coordinates).
pub fn mil_to_mm(mil: f64) -> f64 {
    mil * 0.0254
}

/// Convert EasyEDA symbol/canvas units to millimetres.
///
/// Symbol records use the traditional 10 mil drawing unit (0.254 mm per unit);
/// footprint PAD records use actual mils and go through [`mil_to_mm`].
pub fn symbol_unit_to_mm(units: f64) -> f64 {
    units * 0.254
}

/// A bounded Levenshtein similarity in `[0, 1]`.
pub fn text_similarity(a: &str, b: &str) -> f64 {
    let a: Vec<char> = a.trim().to_lowercase().chars().collect();
    let b: Vec<char> = b.trim().to_lowercase().chars().collect();
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    let distance = prev[b.len()] as f64;
    1.0 - distance / a.len().max(b.len()) as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_tokens() {
        assert_eq!(normalize_lcsc(" c25804 ").unwrap(), "C25804");
        assert!(normalize_lcsc("C").is_err());
        assert!(normalize_lcsc("C12a").is_err());
        assert!(normalize_lcsc("../C1").is_err());
    }

    #[test]
    fn canonicalizes_package_and_pin_names() {
        assert_eq!(normalize_package(" sot-23-3 "), "SOT_23_3");
        assert_eq!(normalize_pad_number("001"), "1");
        assert_eq!(normalize_pad_number("0"), "0");
        assert_eq!(normalize_pad_number("A01"), "A01");
    }

    #[test]
    fn strips_designator_suffix() {
        assert_eq!(normalize_designator_prefix("R?"), "R");
        assert_eq!(normalize_designator_prefix("U12"), "U");
        assert_eq!(normalize_designator_prefix(" sw "), "SW");
    }

    #[test]
    fn sanitizes_output_names() {
        assert_eq!(safe_file_stem("../../R? *", 40), "R");
        assert_eq!(safe_file_stem("...", 40), "unnamed");
        assert_eq!(safe_file_stem("0603 WAF", 40), "0603_WAF");
    }

    #[test]
    fn converts_documented_units() {
        assert!((mil_to_mm(29.66) - 0.753364).abs() < 1e-12);
        assert!((symbol_unit_to_mm(20.0) - 5.08).abs() < 1e-12);
    }

    #[test]
    fn parses_compact_catalog_price_text() {
        let parsed = crate::parse_catalog_prices("1-199:0.018,200-599:0.015,600-:0.011");
        assert_eq!(parsed.len(), 3);
        assert_eq!(
            parsed[0],
            crate::PriceBreak {
                start: 1,
                end: Some(199),
                price: 0.018
            }
        );
        assert_eq!(
            parsed[2],
            crate::PriceBreak {
                start: 600,
                end: None,
                price: 0.011
            }
        );
        assert!(crate::parse_catalog_prices("").is_empty());
        assert!(crate::parse_catalog_prices("broken").is_empty());
    }
}
