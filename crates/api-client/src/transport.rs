use std::io::Read;
use std::time::Duration;

use reqwest::blocking::Client;
use reqwest::header::{HeaderName, HeaderValue};
use reqwest::Method;

use crate::error::ApiError;
use crate::BROWSER_UA;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
}

impl HttpRequest {
    pub fn get(url: impl Into<String>) -> Self {
        Self {
            method: "GET".to_owned(),
            url: url.into(),
            headers: Vec::new(),
            body: None,
        }
    }

    pub fn post_json(url: impl Into<String>, body: &[u8]) -> Self {
        Self {
            method: "POST".to_owned(),
            url: url.into(),
            headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
            body: Some(body.to_vec()),
        }
    }

    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

pub trait HttpTransport: Send + Sync {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, ApiError>;
}

/// Production transport.  TLS uses the OS-native backend on Windows/macOS.
pub struct ReqwestTransport {
    client: Client,
    max_body_bytes: usize,
}

impl ReqwestTransport {
    pub fn new(timeout: Duration, max_body_bytes: usize) -> Result<Self, ApiError> {
        let client = Client::builder()
            .timeout(timeout)
            .connect_timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::limited(5))
            .user_agent(BROWSER_UA)
            .build()
            .map_err(|error| ApiError::Transport(error.to_string()))?;
        Ok(Self {
            client,
            max_body_bytes,
        })
    }

    pub fn production() -> Result<Self, ApiError> {
        Self::new(Duration::from_secs(15), 64 * 1024 * 1024)
    }
}

impl HttpTransport for ReqwestTransport {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, ApiError> {
        let method = Method::from_bytes(request.method.as_bytes())
            .map_err(|error| ApiError::InvalidInput(format!("HTTP 方法无效：{error}")))?;
        let mut builder = self.client.request(method, &request.url);
        for (name, value) in &request.headers {
            let header_name = HeaderName::from_bytes(name.as_bytes())
                .map_err(|error| ApiError::InvalidInput(format!("请求头名无效：{error}")))?;
            let header_value = HeaderValue::from_str(value)
                .map_err(|error| ApiError::InvalidInput(format!("请求头值无效：{error}")))?;
            builder = builder.header(header_name, header_value);
        }
        if let Some(body) = &request.body {
            builder = builder.body(body.clone());
        }
        let mut response = builder
            .send()
            .map_err(|error| ApiError::Transport(error.to_string()))?;
        let status = response.status().as_u16();
        let headers = response
            .headers()
            .iter()
            .filter_map(|(name, value)| {
                value
                    .to_str()
                    .ok()
                    .map(|value| (name.as_str().to_owned(), value.to_owned()))
            })
            .collect();
        let mut body = Vec::new();
        (&mut response)
            .take(self.max_body_bytes as u64 + 1)
            .read_to_end(&mut body)
            .map_err(|error| ApiError::Transport(error.to_string()))?;
        if body.len() > self.max_body_bytes {
            return Err(ApiError::TooLarge {
                limit: self.max_body_bytes,
            });
        }
        Ok(HttpResponse {
            status,
            headers,
            body,
        })
    }
}
