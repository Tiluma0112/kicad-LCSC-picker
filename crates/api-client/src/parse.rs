use lcsc_domain::{
    normalize_lcsc, parse_catalog_prices, Attribute, ComponentDetail, EasyEdaDevice,
    EasyEdaDocument, LibraryType, PriceBreak,
};

use crate::error::ApiError;

fn as_string(value: Option<&serde_json::Value>) -> Option<String> {
    match value? {
        serde_json::Value::String(text) if !text.is_empty() => Some(text.clone()),
        serde_json::Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn as_u64(value: Option<&serde_json::Value>) -> Option<u64> {
    match value? {
        serde_json::Value::Number(number) => number
            .as_u64()
            .or_else(|| number.as_f64().filter(|v| *v >= 0.0).map(|v| v as u64)),
        serde_json::Value::String(text) => text.parse().ok(),
        _ => None,
    }
}

fn as_i64(value: Option<&serde_json::Value>) -> Option<i64> {
    match value? {
        serde_json::Value::Number(number) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|v| v as i64)),
        serde_json::Value::String(text) => text.parse().ok(),
        _ => None,
    }
}

fn as_f64(value: Option<&serde_json::Value>) -> Option<f64> {
    match value? {
        serde_json::Value::Number(number) => number.as_f64(),
        serde_json::Value::String(text) => text.parse().ok(),
        _ => None,
    }
}

fn present_nonempty(value: Option<&serde_json::Value>) -> Option<String> {
    as_string(value).and_then(|v| if v.trim().is_empty() { None } else { Some(v) })
}

/// Parse a detail payload from endpoint 4 into the stable domain model.
pub fn parse_detail_json(bytes: &[u8]) -> Result<ComponentDetail, ApiError> {
    let envelope: serde_json::Value = serde_json::from_slice(bytes)
        .map_err(|error| ApiError::InvalidResponse(format!("详情不是 JSON：{error}")))?;
    let code = as_i64(envelope.get("code"))
        .ok_or_else(|| ApiError::InvalidResponse("详情响应缺少数值 code".to_owned()))?;
    let message = present_nonempty(envelope.get("message")).unwrap_or_default();
    if matches!(code, 400 | 404) {
        return Err(ApiError::InvalidInput(format!(
            "无效或不存在的 LCSC 编号：{message}"
        )));
    }
    if code != 200 {
        return Err(ApiError::Business { code, message });
    }
    let data = envelope
        .get("data")
        .filter(|value| value.is_object() || value.is_string())
        .ok_or_else(|| ApiError::InvalidResponse("详情 data 缺失或为空".to_owned()))?;
    // Some historical responses encode `data` as a JSON string.
    let owned;
    let data = if let Some(text) = data.as_str() {
        owned = serde_json::from_str::<serde_json::Value>(text)
            .map_err(|error| ApiError::InvalidResponse(format!("data 字符串不是 JSON：{error}")))?;
        &owned
    } else {
        data
    };
    if !data.is_object() {
        return Err(ApiError::InvalidResponse("详情 data 不是对象".to_owned()));
    }
    let raw_lcsc = present_nonempty(data.get("componentCode"))
        .ok_or_else(|| ApiError::InvalidResponse("详情缺少 componentCode".to_owned()))?;
    let lcsc =
        normalize_lcsc(&raw_lcsc).map_err(|error| ApiError::InvalidResponse(error.to_string()))?;
    let prices = parse_detail_price_array(data.get("prices"));
    let jlc_prices = parse_detail_price_array(data.get("jlcPrices"));
    let attributes = data
        .get("attributes")
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let name = present_nonempty(item.get("attribute_name_en"))
                        .or_else(|| present_nonempty(item.get("attribute_name")))?;
                    let value = present_nonempty(item.get("attribute_value_name"))
                        .or_else(|| present_nonempty(item.get("attribute_value")))
                        .unwrap_or_default();
                    Some(Attribute { name, value })
                })
                .collect()
        })
        .unwrap_or_default();
    let library_type =
        LibraryType::parse(&present_nonempty(data.get("componentLibraryType")).unwrap_or_default());
    Ok(ComponentDetail {
        lcsc,
        brand: present_nonempty(data.get("componentBrandEn")).unwrap_or_default(),
        mpn: present_nonempty(data.get("componentModelEn")).unwrap_or_default(),
        name: present_nonempty(data.get("componentName"))
            .or_else(|| present_nonempty(data.get("componentNameEn")))
            .unwrap_or_default(),
        package: present_nonempty(data.get("componentSpecificationEn")).unwrap_or_default(),
        description: present_nonempty(data.get("describe")).unwrap_or_default(),
        library_type,
        component_product_type: as_i64(data.get("componentProductType")).map(|v| v as i32),
        assembly_process: present_nonempty(data.get("assemblyProcess")),
        stock: as_u64(data.get("stockCount"))
            .unwrap_or(0)
            .min(u32::MAX as u64) as u32,
        least_number: as_u64(data.get("leastNumber")).map(|v| v.min(u32::MAX as u64) as u32),
        least_number_price: as_f64(data.get("leastNumberPrice")),
        designator: present_nonempty(data.get("componentDesignator")).unwrap_or_default(),
        first_category: present_nonempty(data.get("firstTypeNameEn")).unwrap_or_default(),
        second_category: present_nonempty(data.get("secondTypeNameEn")).unwrap_or_default(),
        attributes,
        prices,
        jlc_prices,
        datasheet_url: present_nonempty(data.get("dataManualUrl")),
        datasheet_file_access_id: present_nonempty(data.get("dataManualFileAccessId")),
        lcsc_url: present_nonempty(data.get("lcscGoodsUrl")),
        min_image: present_nonempty(data.get("minImage")),
        min_image_access_id: present_nonempty(data.get("minImageAccessId")),
        big_image_access_id: present_nonempty(data.get("productBigImageAccessId")),
    })
}

fn parse_detail_price_array(value: Option<&serde_json::Value>) -> Vec<PriceBreak> {
    let Some(items) = value.and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let start = as_u64(item.get("startNumber"))? as u32;
            let end_raw = as_i64(item.get("endNumber"));
            let end = end_raw.and_then(|v| if v < 0 { None } else { Some(v as u32) });
            let price = as_f64(item.get("productPrice"))?;
            Some(PriceBreak { start, end, price })
        })
        .collect()
}

/// Parse endpoint 6's `searchByCodes` response.
///
/// Missing records are misses, not errors.  Malformed shapes and non-404
/// business failures are errors so the caller can retry without silently
/// treating a transient outage as "no native asset available".
pub fn parse_devices_json(bytes: &[u8]) -> Result<Vec<EasyEdaDevice>, ApiError> {
    let root: serde_json::Value = serde_json::from_slice(bytes).map_err(|error| {
        ApiError::InvalidResponse(format!("EasyEDA 批量响应不是 JSON：{error}"))
    })?;
    let success = root
        .get("success")
        .and_then(|v| v.as_bool())
        .ok_or_else(|| ApiError::InvalidResponse("EasyEDA 响应缺少布尔 success".to_owned()))?;
    let code = as_i64(root.get("code")).unwrap_or(0);
    if !success {
        if code == 404 {
            return Ok(Vec::new());
        }
        return Err(ApiError::Business {
            code,
            message: present_nonempty(root.get("message")).unwrap_or_default(),
        });
    }
    if code != 0 {
        return Err(ApiError::Business {
            code,
            message: present_nonempty(root.get("message")).unwrap_or_default(),
        });
    }
    let result = root
        .get("result")
        .ok_or_else(|| ApiError::InvalidResponse("EasyEDA 响应缺少 result".to_owned()))?;
    let list_value = if let Some(array) = result.as_array() {
        Some(array)
    } else if let Some(array) = result.get("lists").and_then(|v| v.as_array()) {
        Some(array)
    } else {
        None
    };
    let Some(items) = list_value else {
        return Err(ApiError::InvalidResponse(
            "EasyEDA result 既不是数组也不是 {lists:[...]}".to_owned(),
        ));
    };
    let mut devices = Vec::new();
    for item in items {
        if !item.is_object() {
            return Err(ApiError::InvalidResponse(
                "EasyEDA result 数组包含非对象元素".to_owned(),
            ));
        }
        let Some(code_raw) = present_nonempty(item.get("product_code")) else {
            continue;
        };
        let Ok(lcsc) = normalize_lcsc(&code_raw) else {
            continue;
        };
        let footprint_uuid = present_nonempty(item.pointer("/footprint/uuid"))
            .or_else(|| present_nonempty(item.pointer("/attributes/Footprint")));
        let footprint_name = present_nonempty(item.pointer("/footprint/display_title"))
            .or_else(|| present_nonempty(item.pointer("/footprint/title")));
        let symbol_uuid = present_nonempty(item.pointer("/attributes/Symbol"));
        if footprint_uuid.is_none() {
            continue;
        }
        let attributes = item
            .get("attributes")
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default();
        devices.push(EasyEdaDevice {
            lcsc,
            symbol_uuid,
            footprint_uuid,
            footprint_name,
            attributes,
        });
    }
    Ok(devices)
}

/// Parse endpoint 7's component document response.
pub fn parse_easyeda_document_json(bytes: &[u8]) -> Result<EasyEdaDocument, ApiError> {
    let root: serde_json::Value = serde_json::from_slice(bytes).map_err(|error| {
        ApiError::InvalidResponse(format!("EasyEDA 文档响应不是 JSON：{error}"))
    })?;
    let success = root
        .get("success")
        .and_then(|v| v.as_bool())
        .ok_or_else(|| ApiError::InvalidResponse("EasyEDA 文档响应缺少布尔 success".to_owned()))?;
    let code = as_i64(root.get("code")).unwrap_or(0);
    if !success {
        if code == 404 {
            return Err(ApiError::NotFound("EasyEDA 文档不存在".to_owned()));
        }
        return Err(ApiError::Business {
            code,
            message: present_nonempty(root.get("message")).unwrap_or_default(),
        });
    }
    if code != 0 {
        return Err(ApiError::Business {
            code,
            message: present_nonempty(root.get("message")).unwrap_or_default(),
        });
    }
    let result = root
        .get("result")
        .filter(|v| v.is_object())
        .ok_or_else(|| ApiError::NotFound("EasyEDA result 为空".to_owned()))?;
    if result.as_object().is_some_and(|object| object.is_empty()) {
        return Err(ApiError::NotFound("EasyEDA result 为空".to_owned()));
    }
    let data_str = match result.get("dataStr") {
        Some(serde_json::Value::String(text)) if !text.trim().is_empty() => text.clone(),
        Some(value @ serde_json::Value::Object(_)) => serde_json::to_string(value)
            .map_err(|error| ApiError::InvalidResponse(format!("dataStr 序列化失败：{error}")))?,
        Some(serde_json::Value::Array(_)) => {
            return Err(ApiError::InvalidResponse(
                "dataStr 为数组，不是 Pro 文本或经典对象".to_owned(),
            ));
        }
        _ => {
            return Err(ApiError::InvalidResponse(
                "EasyEDA 文档缺少 dataStr".to_owned(),
            ))
        }
    };
    let doc_type = as_i64(result.get("docType"))
        .ok_or_else(|| ApiError::InvalidResponse("EasyEDA 文档缺少 docType".to_owned()))?
        as i32;
    let uuid = present_nonempty(result.get("uuid"))
        .ok_or_else(|| ApiError::InvalidResponse("EasyEDA 文档缺少 uuid".to_owned()))?;
    let title = present_nonempty(result.get("title")).unwrap_or_default();
    let display_title =
        present_nonempty(result.get("display_title")).unwrap_or_else(|| title.clone());
    Ok(EasyEdaDocument {
        uuid,
        title,
        display_title,
        doc_type,
        data_str,
        model_3d_uri: present_nonempty(result.pointer("/model_3d/uri")),
        updated_at: present_nonempty(result.get("updated_at")),
    })
}

pub fn valid_pdf(bytes: &[u8]) -> bool {
    bytes.starts_with(b"%PDF-") && bytes.len() <= 64 * 1024 * 1024
}

/// Validate image headers accepted by the product (does not decode pixels).
pub fn image_magic(bytes: &[u8]) -> bool {
    if bytes.len() < 4 {
        return false;
    }
    bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        || bytes.starts_with(&[0xFF, 0xD8, 0xFF])
        || bytes.starts_with(b"GIF87a")
        || bytes.starts_with(b"GIF89a")
        || bytes.starts_with(b"BM")
        || bytes.starts_with(&[0x49, 0x49, 0x2A, 0x00])
        || bytes.starts_with(&[0x4D, 0x4D, 0x00, 0x2A])
        || bytes.starts_with(&[0x00, 0x00, 0x01, 0x00])
        || (bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP")
}

/// Shared fallback parser for catalog-like numeric price text.
pub fn parse_price_json_text(raw: &str) -> Vec<PriceBreak> {
    parse_catalog_prices(raw)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn fixture(name: &str) -> Vec<u8> {
        fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/fixtures")
                .join(name),
        )
        .unwrap()
    }

    #[test]
    fn parses_real_detail_fixture() {
        let detail = parse_detail_json(&fixture("catalog/detail-C25804.json")).unwrap();
        assert_eq!(detail.lcsc, "C25804");
        assert_eq!(detail.mpn, "0603WAF1002T5E");
        assert_eq!(detail.brand, "UNI-ROYAL(Uniroyal Elec)");
        assert_eq!(detail.package, "0603");
        assert_eq!(detail.library_type, LibraryType::Basic);
        // Live stock changes between requests; the fixture is the source of truth.
        assert!(detail.stock > 40_000_000);
        assert_eq!(detail.component_product_type, Some(0));
        assert_eq!(detail.assembly_process.as_deref(), Some("SMT"));
        assert_eq!(detail.attribute("Resistance"), Some("10kΩ"));
        assert_eq!(detail.prices.len(), 6);
        assert_eq!(detail.prices.last().unwrap().end, None);
        assert_eq!(
            detail.datasheet_file_access_id.as_deref(),
            Some("8579706381320323072")
        );
        assert_eq!(
            detail.big_image_access_id.as_deref(),
            Some("8821087581136486400")
        );
        assert_eq!(detail.lowest_price(), Some(0.0010));
    }

    #[test]
    fn invalid_code_is_input_error() {
        let error = parse_detail_json(&fixture("catalog/detail-invalid.json")).unwrap_err();
        assert!(matches!(error, ApiError::InvalidInput(_)));
    }

    #[test]
    fn parses_real_easyeda_docs() {
        let fp = parse_easyeda_document_json(&fixture("easyeda/fp-R0603.json")).unwrap();
        assert_eq!(fp.uuid, "b44c1b381d26462586b8a8d9fac22ec8");
        assert_eq!(fp.doc_type, 4);
        assert_eq!(fp.display_title, "R0603");
        assert!(fp
            .data_str
            .starts_with("[\"DOCTYPE\",\"FOOTPRINT\",\"1.8\"]"));
        assert_eq!(
            fp.model_3d_uri.as_deref(),
            Some("112863783b5b41f1b5254f87eedc7932")
        );
        let sym = parse_easyeda_document_json(&fixture("easyeda/sym-R0603.json")).unwrap();
        assert_eq!(sym.doc_type, 2);
        assert!(sym.data_str.starts_with("[\"DOCTYPE\",\"SYMBOL\",\"1.1\"]"));
    }

    #[test]
    fn empty_device_result_is_a_miss_but_bad_shapes_fail() {
        let devices =
            parse_devices_json(&fixture("easyeda/searchByCodes-C25804-C2132.json")).unwrap();
        assert!(devices.is_empty());
        assert!(matches!(
            parse_devices_json(br#"{"success":true,"code":0,"result":{}}"#).unwrap_err(),
            ApiError::InvalidResponse(_)
        ));
        assert!(matches!(
            parse_devices_json(br#"{"success":false,"code":500,"message":"busy"}"#).unwrap_err(),
            ApiError::Business { .. }
        ));
        assert!(parse_devices_json(br#"{"success":false,"code":404}"#)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn device_parser_accepts_lists_wrapper() {
        let raw = br#"{"success":true,"code":0,"result":{"lists":[{"product_code":"C25804","footprint":{"uuid":"fp","display_title":"R0603"},"attributes":{"Symbol":"sym","Footprint":"fallback"}},{"product_code":"C42","attributes":{}}]}}"#;
        let devices = parse_devices_json(raw).unwrap();
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].symbol_uuid.as_deref(), Some("sym"));
        assert_eq!(devices[0].footprint_name.as_deref(), Some("R0603"));
    }

    #[test]
    fn validates_magic_and_truncated_files() {
        assert!(valid_pdf(b"%PDF-1.7\n"));
        assert!(!valid_pdf(b"<html>not pdf</html>"));
        assert!(image_magic(b"\x89PNG\r\n\x1a\nrest"));
        assert!(image_magic(b"\xff\xd8\xff\xe0"));
        assert!(image_magic(b"RIFF1234WEBPxxx"));
        assert!(!image_magic(b"<!DOCTYPE html>"));
    }
}
