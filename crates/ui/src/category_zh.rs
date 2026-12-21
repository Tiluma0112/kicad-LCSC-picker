use std::collections::HashMap;
use std::sync::OnceLock;

const CATEGORY_ZH_JSON: &str = include_str!("../assets/categories_zh.json");
static CATEGORY_MAP: OnceLock<HashMap<String, String>> = OnceLock::new();

fn category_map() -> &'static HashMap<String, String> {
    CATEGORY_MAP.get_or_init(|| {
        serde_json::from_str(CATEGORY_ZH_JSON)
            .expect("embedded categories_zh.json must be a valid string map")
    })
}

/// Translate an upstream second-level category to Chinese.
///
/// The embedded map covers every second-level category in the published
/// `current-parts` snapshot (671 entries).  Unknown future categories fall
/// back to a Chinese label instead of exposing untranslated English in the
/// tree or product badges.
pub fn translate_second<'a>(raw: &'a str) -> &'a str {
    category_map()
        .get(raw)
        .map(String::as_str)
        .unwrap_or("其他分类")
}

#[cfg(test)]
fn translated_count() -> usize {
    category_map().len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn covers_all_published_second_categories_in_chinese() {
        assert_eq!(translated_count(), 671);
        let samples = [
            (
                "Multilayer Ceramic Capacitors MLCC - SMD/SMT",
                "贴片多层陶瓷电容（MLCC）",
            ),
            ("Chip Resistor - Surface Mount", "贴片片式电阻"),
            ("Operational Amplifier", "运算放大器"),
            ("Future English Category", "其他分类"),
        ];
        for (raw, expected) in samples {
            assert_eq!(translate_second(raw), expected, "{raw}");
        }
        for (raw, translated) in category_map() {
            assert!(
                translated
                    .chars()
                    .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
                "{raw} still has no Chinese translation: {translated}"
            );
        }
    }
}
