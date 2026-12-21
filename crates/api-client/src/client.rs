use lcsc_domain::{normalize_lcsc, ComponentDetail, EasyEdaDevice, EasyEdaDocument};
use serde_json::json;

use crate::error::ApiError;
use crate::parse::{
    image_magic, parse_detail_json, parse_devices_json, parse_easyeda_document_json, valid_pdf,
};
use crate::retry::{delay_after, parse_retry_after, RetryPolicy};
use crate::transport::{HttpRequest, HttpTransport};
use crate::{BROWSER_UA, JLCPCB_FILE_PREFIX};
use chrono::Utc;

#[derive(Debug, Clone)]
pub struct Endpoints {
    pub detail: String,
    pub device_search: String,
    pub component_document: String,
    pub file_download: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            detail: "https://cart.jlcpcb.com/shoppingCart/smtGood/getComponentDetail".to_owned(),
            device_search: "https://pro.easyeda.com/api/devices/searchByCodes".to_owned(),
            component_document: "https://pro.easyeda.com/api/components".to_owned(),
            file_download: JLCPCB_FILE_PREFIX.to_owned(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct DownloadResult {
    pub bytes: Vec<u8>,
    pub source: String,
    pub attempts: Vec<String>,
}

pub struct ApiClient<T: HttpTransport> {
    transport: T,
    endpoints: Endpoints,
    pub offline: bool,
    pub retry: RetryPolicy,
}

impl<T: HttpTransport> ApiClient<T> {
    pub fn new(transport: T) -> Self {
        Self {
            transport,
            endpoints: Endpoints::default(),
            offline: false,
            retry: RetryPolicy::default(),
        }
    }

    pub fn with_endpoints(mut self, endpoints: Endpoints) -> Self {
        self.endpoints = endpoints;
        self
    }

    pub fn set_offline(&mut self, offline: bool) {
        self.offline = offline;
    }

    pub fn set_retry(&mut self, retry: RetryPolicy) {
        self.retry = retry;
    }

    pub fn transport(&self) -> &T {
        &self.transport
    }

    fn ensure_online(&self) -> Result<(), ApiError> {
        if self.offline {
            Err(ApiError::Offline)
        } else {
            Ok(())
        }
    }

    fn request_with_retry(&self, request: &HttpRequest) -> Result<crate::HttpResponse, ApiError> {
        let max_attempts = self.retry.max_attempts.max(1);
        let mut attempt = 0_u32;
        loop {
            match self.transport.send(request) {
                Ok(response) if is_retry_status(response.status) && attempt + 1 < max_attempts => {
                    let retry_after = response
                        .header("Retry-After")
                        .and_then(|value| parse_retry_after(value, Utc::now()));
                    let delay = delay_after(&self.retry, attempt, retry_after);
                    if !delay.is_zero() {
                        std::thread::sleep(delay);
                    }
                    attempt += 1;
                }
                Ok(response) => return Ok(response),
                Err(error) if error.retryable() && attempt + 1 < max_attempts => {
                    let delay = delay_after(&self.retry, attempt, None);
                    if !delay.is_zero() {
                        std::thread::sleep(delay);
                    }
                    attempt += 1;
                }
                Err(error) => return Err(error),
            }
        }
    }

    pub fn get_detail(&self, raw_lcsc: &str) -> Result<ComponentDetail, ApiError> {
        self.ensure_online()?;
        let lcsc =
            normalize_lcsc(raw_lcsc).map_err(|error| ApiError::InvalidInput(error.to_string()))?;
        let url = format!("{}?componentCode={lcsc}", self.endpoints.detail);
        let request = HttpRequest::get(url).header("User-Agent", BROWSER_UA);
        let response = self.transport.send(&request)?;
        if response.status == 404 {
            return Err(ApiError::NotFound(format!("LCSC 详情不存在：{lcsc}")));
        }
        if response.status != 200 {
            return Err(http_error(&response));
        }
        parse_detail_json(&response.body)
    }

    /// Endpoint 6: LCSC codes -> EasyEDA symbol/footprint identifiers.
    pub fn search_devices_by_codes(
        &self,
        codes: &[String],
    ) -> Result<Vec<EasyEdaDevice>, ApiError> {
        self.ensure_online()?;
        if codes.is_empty() {
            return Ok(Vec::new());
        }
        if codes.len() > 200 {
            return Err(ApiError::InvalidInput(format!(
                "EasyEDA 批量查询一次最多 200 个编号，收到 {} 个",
                codes.len()
            )));
        }
        let normalized: Vec<String> = codes
            .iter()
            .map(|code| {
                normalize_lcsc(code).map_err(|error| ApiError::InvalidInput(error.to_string()))
            })
            .collect::<Result<_, _>>()?;
        let payload = json!({
            "codes": normalized,
            "path": "0819f05c4eef4c71ace90d822a990e87"
        });
        let body = serde_json::to_vec(&payload)
            .map_err(|error| ApiError::InvalidInput(error.to_string()))?;
        let request = HttpRequest::post_json(&self.endpoints.device_search, &body)
            .header("User-Agent", BROWSER_UA)
            .header("Accept", "application/json, text/plain, */*");
        let response = self.request_with_retry(&request)?;
        if response.status != 200 {
            return Err(http_error(&response));
        }
        let devices = parse_devices_json(&response.body)?;
        if !devices.is_empty() {
            return Ok(devices);
        }
        // The Pro endpoint can answer HTTP 200 with an empty result set when
        // the client has no browser session (observed after a few
        // unauthenticated calls).  A home-page visit establishes the session
        // cookies; retry the same query once before treating it as a miss.
        let Some((origin, cookie)) = self.easyeda_session() else {
            return Ok(devices);
        };
        let retry = HttpRequest::post_json(&self.endpoints.device_search, &body)
            .header("User-Agent", BROWSER_UA)
            .header("Accept", "application/json, text/plain, */*")
            .header("Origin", origin.clone())
            .header("Referer", format!("{origin}/"))
            .header("Cookie", cookie);
        let response = self.request_with_retry(&retry)?;
        if response.status != 200 {
            return Err(http_error(&response));
        }
        parse_devices_json(&response.body)
    }

    /// Visit the Pro home page once to collect session cookies when a batch
    /// lookup comes back empty.  Cookie handling stays inside the transport
    /// abstraction, so offline/fake transports need no new API surface.
    fn easyeda_session(&self) -> Option<(String, String)> {
        let origin = self
            .endpoints
            .device_search
            .split_once("/api/")
            .map(|(base, _)| base.trim_end_matches('/').to_owned())?;
        let request = HttpRequest::get(format!("{origin}/"))
            .header("User-Agent", BROWSER_UA)
            .header("Accept", "text/html,application/xhtml+xml,*/*;q=0.8");
        let response = self.request_with_retry(&request).ok()?;
        if response.status != 200 {
            return None;
        }
        let mut cookies = Vec::new();
        for (name, value) in &response.headers {
            if !name.eq_ignore_ascii_case("set-cookie") {
                continue;
            }
            let Some(pair) = value.split(';').next().map(str::trim) else {
                continue;
            };
            let Some((key, _)) = pair.split_once('=') else {
                continue;
            };
            if !key.trim().is_empty() && !pair.is_empty() && !cookies.contains(&pair.to_owned()) {
                cookies.push(pair.to_owned());
            }
        }
        (!cookies.is_empty()).then(|| (origin, cookies.join("; ")))
    }

    /// Endpoint 7: fetch a Pro symbol/footprint document by UUID.
    pub fn get_easyeda_document(&self, uuid: &str) -> Result<EasyEdaDocument, ApiError> {
        self.ensure_online()?;
        if uuid.is_empty()
            || uuid.len() > 80
            || !uuid
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
        {
            return Err(ApiError::InvalidInput("EasyEDA UUID 格式无效".to_owned()));
        }
        let url = format!(
            "{}/{}",
            self.endpoints.component_document.trim_end_matches('/'),
            uuid
        );
        let request = HttpRequest::get(url)
            .header("User-Agent", BROWSER_UA)
            .header("Accept", "application/json, text/plain, */*");
        let response = self.request_with_retry(&request)?;
        if response.status == 404 {
            return Err(ApiError::NotFound(format!("EasyEDA 文档不存在：{uuid}")));
        }
        if response.status != 200 {
            return Err(http_error(&response));
        }
        parse_easyeda_document_json(&response.body)
    }

    /// Endpoint 5: resolve a file access id to bytes.
    pub fn download_file(&self, file_access_id: &str) -> Result<Vec<u8>, ApiError> {
        self.ensure_online()?;
        if file_access_id.is_empty() || !file_access_id.bytes().all(|b| b.is_ascii_digit()) {
            return Err(ApiError::InvalidInput("文件访问 ID 必须是数字".to_owned()));
        }
        let url = format!(
            "{}/{}",
            self.endpoints.file_download.trim_end_matches('/'),
            file_access_id
        );
        let request = HttpRequest::get(url).header("User-Agent", BROWSER_UA);
        let response = self.transport.send(&request)?;
        if response.status != 200 {
            return Err(http_error(&response));
        }
        Ok(response.body)
    }

    /// Download and validate a PDF, preferring endpoint 5 and only then the
    /// LCSC URL fallback.
    pub fn download_datasheet(&self, detail: &ComponentDetail) -> Result<DownloadResult, ApiError> {
        self.ensure_online()?;
        let mut attempts = Vec::new();
        if let Some(file_id) = detail.datasheet_file_access_id.as_deref() {
            match self.download_file(file_id) {
                Ok(bytes) if valid_pdf(&bytes) => {
                    attempts.push(format!("fileAccessId {file_id}: ok"));
                    return Ok(DownloadResult {
                        bytes,
                        source: format!("jlc_file:{file_id}"),
                        attempts,
                    });
                }
                Ok(_) => attempts.push(format!("fileAccessId {file_id}: 非 PDF 内容")),
                Err(error) => {
                    attempts.push(format!("fileAccessId {file_id}: {}", error.message_short()))
                }
            }
        }
        if let Some(url) = detail.datasheet_url.as_deref() {
            let request = HttpRequest::get(url).header("User-Agent", BROWSER_UA);
            match self.transport.send(&request) {
                Ok(response) if response.status == 200 && valid_pdf(&response.body) => {
                    attempts.push("dataManualUrl: ok".to_owned());
                    return Ok(DownloadResult {
                        bytes: response.body,
                        source: url.to_owned(),
                        attempts,
                    });
                }
                Ok(response) => {
                    attempts.push(format!("dataManualUrl: HTTP {} 或非 PDF", response.status))
                }
                Err(error) => attempts.push(format!("dataManualUrl: {}", error.message_short())),
            }
        }
        Err(ApiError::InvalidFile(format!(
            "所有数据手册来源均未返回有效 PDF（{}）",
            attempts.join("；")
        )))
    }

    /// Return the first valid image from the documented priority order.
    pub fn download_image(&self, detail: &ComponentDetail) -> Result<DownloadResult, ApiError> {
        self.ensure_online()?;
        let mut candidates: Vec<(String, Vec<u8>)> = Vec::new();
        if let Some(url) = detail.min_image.as_deref().filter(|s| !s.is_empty()) {
            let url = url.replace("96x96", "900x900");
            candidates.push((format!("minImage:{}", url), Vec::new()));
        }
        let mut attempts = Vec::new();
        // The first tuple entry may have an explicit image URL; fetch in order
        // and stop at the first valid bitmap.
        for (label, _) in candidates {
            if let Some(url) = label.strip_prefix("minImage:") {
                match self
                    .transport
                    .send(&HttpRequest::get(url).header("User-Agent", BROWSER_UA))
                {
                    Ok(resp) if resp.status == 200 && image_magic(&resp.body) => {
                        attempts.push(format!("{label}: ok"));
                        return Ok(DownloadResult {
                            bytes: resp.body,
                            source: label,
                            attempts,
                        });
                    }
                    Ok(resp) => attempts.push(format!("{label}: HTTP {}", resp.status)),
                    Err(error) => attempts.push(format!("{label}: {}", error.message_short())),
                }
            }
        }
        if let Some(file_id) = detail.big_image_access_id.as_deref() {
            match self.download_file(file_id) {
                Ok(bytes) if image_magic(&bytes) => {
                    attempts.push(format!("bigImageAccessId {file_id}: ok"));
                    return Ok(DownloadResult {
                        bytes,
                        source: format!("jlc_file:{file_id}"),
                        attempts,
                    });
                }
                Ok(_) => attempts.push(format!("bigImageAccessId {file_id}: 非图片内容")),
                Err(error) => attempts.push(format!(
                    "bigImageAccessId {file_id}: {}",
                    error.message_short()
                )),
            }
        }
        if let Some(url) = detail.min_image.as_deref().filter(|s| !s.is_empty()) {
            match self
                .transport
                .send(&HttpRequest::get(url).header("User-Agent", BROWSER_UA))
            {
                Ok(resp) if resp.status == 200 && image_magic(&resp.body) => {
                    attempts.push("minImage: ok".to_owned());
                    return Ok(DownloadResult {
                        bytes: resp.body,
                        source: url.to_owned(),
                        attempts,
                    });
                }
                Ok(resp) => attempts.push(format!("minImage: HTTP {}", resp.status)),
                Err(error) => attempts.push(format!("minImage: {}", error.message_short())),
            }
        }
        Err(ApiError::InvalidFile(format!(
            "图片候选均不可用（{}）",
            attempts.join("；")
        )))
    }
}

impl ApiError {
    fn message_short(&self) -> String {
        match self {
            Self::Http { status, .. } => format!("HTTP {status}"),
            Self::Transport(_) => "网络错误".to_owned(),
            other => other.to_string(),
        }
    }
}

fn is_retry_status(status: u16) -> bool {
    matches!(status, 403 | 429 | 500 | 502 | 503 | 504)
}

fn http_error(response: &crate::HttpResponse) -> ApiError {
    let retry_after_secs = response
        .header("Retry-After")
        .and_then(|value| value.parse::<u64>().ok())
        .map(|value| value.min(600));
    if response.status == 429 {
        ApiError::RateLimited {
            status: response.status,
            retry_after_secs,
        }
    } else {
        ApiError::Http {
            status: response.status,
            message: String::from_utf8_lossy(&response.body)
                .chars()
                .take(200)
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::HttpResponse;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    struct FakeTransport {
        responses: Arc<Mutex<Vec<Result<HttpResponse, ApiError>>>>,
        requests: Arc<Mutex<Vec<HttpRequest>>>,
    }

    impl HttpTransport for FakeTransport {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, ApiError> {
            self.requests.lock().unwrap().push(request.clone());
            self.responses.lock().unwrap().remove(0)
        }
    }

    fn response(status: u16, body: &[u8]) -> HttpResponse {
        HttpResponse {
            status,
            headers: vec![],
            body: body.to_vec(),
        }
    }

    fn client(
        responses: Vec<Result<HttpResponse, ApiError>>,
    ) -> (ApiClient<FakeTransport>, Arc<Mutex<Vec<HttpRequest>>>) {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let transport = FakeTransport {
            responses: Arc::new(Mutex::new(responses)),
            requests: requests.clone(),
        };
        let mut api = ApiClient::new(transport);
        api.set_retry(RetryPolicy {
            max_attempts: 3,
            base_delay: Duration::ZERO,
            max_delay: Duration::ZERO,
        });
        (api, requests)
    }

    #[test]
    fn offline_blocks_every_online_entrypoint() {
        let (mut api, requests) = client(vec![]);
        api.set_offline(true);
        assert_eq!(api.get_detail("C25804").unwrap_err(), ApiError::Offline);
        assert_eq!(
            api.get_easyeda_document("abc").unwrap_err(),
            ApiError::Offline
        );
        assert_eq!(api.download_file("123").unwrap_err(), ApiError::Offline);
        assert!(requests.lock().unwrap().is_empty());
    }

    #[test]
    fn device_search_retries_rate_limit_and_enforces_batch_limit() {
        let ok = br#"{"success":true,"code":0,"result":[]}"#;
        let (api, requests) = client(vec![
            Ok(HttpResponse {
                status: 429,
                headers: vec![("Retry-After".into(), "0".into())],
                body: vec![],
            }),
            Ok(response(200, ok)),
            Ok(response(200, b"<html></html>")),
        ]);
        let result = api.search_devices_by_codes(&["C25804".into()]).unwrap();
        assert!(result.is_empty());
        assert_eq!(requests.lock().unwrap().len(), 3);
        let too_many: Vec<String> = (0..201).map(|n| format!("C{}", n + 1)).collect();
        assert!(matches!(
            api.search_devices_by_codes(&too_many).unwrap_err(),
            ApiError::InvalidInput(_)
        ));
    }

    #[test]
    fn device_search_recovers_empty_session_with_home_cookies() {
        let empty = br#"{"success":true,"code":0,"result":[]}"#;
        let found = br#"{"success":true,"code":0,"result":[{"product_code":"C14663",
            "attributes":{"Supplier Part":"C14663","Symbol":"d126a50cbb9a4a72858002e3c67525f9"},
            "footprint":{"uuid":"f499007f726c45dbbd59d7d6a82bc126","display_title":"C0603"}}]}"#;
        let (api, requests) = client(vec![
            Ok(response(200, empty)),
            Ok(HttpResponse {
                status: 200,
                headers: vec![
                    ("set-cookie".into(), "session=abc; Path=/; HttpOnly".into()),
                    ("set-cookie".into(), "sid=xyz; Path=/".into()),
                ],
                body: b"<html></html>".to_vec(),
            }),
            Ok(response(200, found)),
        ]);
        let devices = api.search_devices_by_codes(&["C14663".into()]).unwrap();
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].lcsc, "C14663");
        assert_eq!(
            devices[0].footprint_uuid.as_deref(),
            Some("f499007f726c45dbbd59d7d6a82bc126")
        );
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[1].method, "GET");
        assert!(requests[1].url.starts_with("https://pro.easyeda.com"));
        assert_eq!(requests[2].method, "POST");
        let cookie = requests[2]
            .headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("Cookie"))
            .unwrap()
            .1
            .clone();
        assert_eq!(cookie, "session=abc; sid=xyz");
    }

    #[test]
    fn datasheet_falls_back_when_first_source_is_html() {
        let detail = ComponentDetail {
            lcsc: "C1".into(),
            brand: String::new(),
            mpn: String::new(),
            name: String::new(),
            package: String::new(),
            description: String::new(),
            library_type: lcsc_domain::LibraryType::Unknown,
            component_product_type: None,
            assembly_process: None,
            stock: 0,
            least_number: None,
            least_number_price: None,
            designator: String::new(),
            first_category: String::new(),
            second_category: String::new(),
            attributes: vec![],
            prices: vec![],
            jlc_prices: vec![],
            datasheet_url: Some("https://example.invalid/ds".into()),
            datasheet_file_access_id: Some("123".into()),
            lcsc_url: None,
            min_image: None,
            min_image_access_id: None,
            big_image_access_id: None,
        };
        let (api, _) = client(vec![
            Ok(response(200, b"<html>error</html>")),
            Ok(response(200, b"%PDF-1.7 valid")),
        ]);
        let result = api.download_datasheet(&detail).unwrap();
        assert_eq!(result.source, "https://example.invalid/ds");
        assert!(valid_pdf(&result.bytes));
        assert_eq!(result.attempts.len(), 2);
    }

    #[test]
    fn image_bad_magic_is_rejected_and_priority_holds() {
        let detail = ComponentDetail {
            lcsc: "C1".into(),
            brand: String::new(),
            mpn: String::new(),
            name: String::new(),
            package: String::new(),
            description: String::new(),
            library_type: lcsc_domain::LibraryType::Unknown,
            component_product_type: None,
            assembly_process: None,
            stock: 0,
            least_number: None,
            least_number_price: None,
            designator: String::new(),
            first_category: String::new(),
            second_category: String::new(),
            attributes: vec![],
            prices: vec![],
            jlc_prices: vec![],
            datasheet_url: None,
            datasheet_file_access_id: None,
            lcsc_url: None,
            min_image: Some("https://img/96x96.png".into()),
            min_image_access_id: None,
            big_image_access_id: Some("42".into()),
        };
        let (api, requests) = client(vec![
            Ok(response(200, b"<html>not image</html>")),
            Ok(response(200, b"\x89PNG\r\n\x1a\nrest")),
        ]);
        let result = api.download_image(&detail).unwrap();
        assert_eq!(result.source, "jlc_file:42");
        let requests = requests.lock().unwrap();
        assert!(requests[0].url.ends_with("900x900.png"));
        assert!(requests[1].url.ends_with("/42"));
    }
}
