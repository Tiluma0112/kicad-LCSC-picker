//! Blocking HTTP adapters for the public JLCPCB / LCSC / EasyEDA endpoints.
//!
//! All protocol parsing is separated from the transport so every error class
//! can be exercised offline with deterministic fixtures.

pub mod client;
pub mod error;
pub mod parse;
pub mod retry;
pub mod transport;

pub use client::{ApiClient, DownloadResult, Endpoints};
pub use error::ApiError;
pub use parse::{
    image_magic, parse_detail_json, parse_devices_json, parse_easyeda_document_json, valid_pdf,
};
pub use retry::{delay_after, parse_retry_after, RetryPolicy};
pub use transport::{HttpRequest, HttpResponse, HttpTransport, ReqwestTransport};

pub const JLCPCB_FILE_PREFIX: &str = "https://jlcpcb.com/api/file/downloadByFileSystemAccessId/";
pub const BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36";
