use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LibraryType {
    Basic,
    Preferred,
    Extended,
    #[default]
    Unknown,
}

impl LibraryType {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "basic" | "base" => Self::Basic,
            "preferred" => Self::Preferred,
            "extended" | "expand" => Self::Extended,
            _ => Self::Unknown,
        }
    }

    pub fn as_catalog_str(self) -> &'static str {
        match self {
            Self::Basic => "Basic",
            Self::Preferred => "Preferred",
            Self::Extended => "Extended",
            Self::Unknown => "",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PriceBreak {
    pub start: u32,
    /// `None` represents the documented `-1` open upper bound.
    pub end: Option<u32>,
    pub price: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Attribute {
    pub name: String,
    pub value: String,
}

/// A row of the upstream pre-built FTS5 catalog.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CatalogPart {
    pub lcsc: String,
    pub first_category: String,
    pub second_category: String,
    pub mpn: String,
    pub package: String,
    pub solder_joint: String,
    pub manufacturer: String,
    pub library_type: LibraryType,
    pub description: String,
    pub datasheet: String,
    pub price_breaks: Vec<PriceBreak>,
    pub stock: u32,
}

impl CatalogPart {
    pub fn lowest_price(&self) -> Option<f64> {
        self.price_breaks
            .iter()
            .map(|p| p.price)
            .filter(|p| p.is_finite() && *p >= 0.0)
            .reduce(f64::min)
    }

    pub fn price_at(&self, quantity: u32) -> Option<f64> {
        self.price_breaks
            .iter()
            .find(|p| quantity >= p.start && p.end.map_or(true, |e| quantity <= e))
            .map(|p| p.price)
    }
}

/// Parse the upstream catalog `Price` column.
///
/// The published 2026-12-18 database uses a compact string such as
/// `1-199:0.018,200-599:0.015,600-3999:0.013,4000-:0.011` (an empty upper
/// bound means unlimited).  Older/reference builds used a JSON array with
/// `qFrom/qTo/price`; both forms are accepted so cached/older catalogs work.
pub fn parse_catalog_prices(raw: &str) -> Vec<PriceBreak> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if !trimmed.starts_with('[') {
        return trimmed
            .split(',')
            .filter_map(|entry| {
                let (range, price_raw) = entry.trim().split_once(':')?;
                let (start_raw, end_raw) = range.trim().split_once('-')?;
                let start: u32 = start_raw.trim().parse().ok()?;
                let end = if end_raw.trim().is_empty() {
                    None
                } else {
                    Some(end_raw.trim().parse().ok()?)
                };
                let price = price_raw.trim().parse::<f64>().ok()?;
                Some(PriceBreak { start, end, price })
            })
            .collect();
    }
    let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
        return Vec::new();
    };
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let start = item.get("qFrom")?.as_u64()? as u32;
            let end = item.get("qTo").and_then(|v| v.as_i64()).and_then(|v| {
                if v < 0 {
                    None
                } else {
                    Some(v as u32)
                }
            });
            let price = item.get("price")?.as_f64()?;
            Some(PriceBreak { start, end, price })
        })
        .collect()
}

/// A live or cached response from endpoint 4.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComponentDetail {
    pub lcsc: String,
    pub brand: String,
    pub mpn: String,
    pub name: String,
    pub package: String,
    pub description: String,
    pub library_type: LibraryType,
    pub component_product_type: Option<i32>,
    pub assembly_process: Option<String>,
    pub stock: u32,
    pub least_number: Option<u32>,
    pub least_number_price: Option<f64>,
    pub designator: String,
    pub first_category: String,
    pub second_category: String,
    pub attributes: Vec<Attribute>,
    pub prices: Vec<PriceBreak>,
    pub jlc_prices: Vec<PriceBreak>,
    pub datasheet_url: Option<String>,
    pub datasheet_file_access_id: Option<String>,
    pub lcsc_url: Option<String>,
    pub min_image: Option<String>,
    pub min_image_access_id: Option<String>,
    pub big_image_access_id: Option<String>,
}

impl ComponentDetail {
    pub fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case(name))
            .map(|a| a.value.as_str())
    }

    pub fn lowest_price(&self) -> Option<f64> {
        self.prices
            .iter()
            .map(|p| p.price)
            .filter(|p| p.is_finite() && *p >= 0.0)
            .reduce(f64::min)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DataOrigin {
    Live,
    Cache,
    Offline,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DetailEnvelope {
    pub detail: ComponentDetail,
    pub fetched_at: DateTime<Utc>,
    pub origin: DataOrigin,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EasyEdaDevice {
    pub lcsc: String,
    pub symbol_uuid: Option<String>,
    pub footprint_uuid: Option<String>,
    pub footprint_name: Option<String>,
    pub attributes: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EasyEdaDocument {
    pub uuid: String,
    pub title: String,
    pub display_title: String,
    pub doc_type: i32,
    pub data_str: String,
    pub model_3d_uri: Option<String>,
    pub updated_at: Option<String>,
}
