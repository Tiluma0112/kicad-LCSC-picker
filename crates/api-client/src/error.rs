use thiserror::Error;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ApiError {
    #[error("当前为离线模式，未发起在线请求")]
    Offline,
    #[error("接口请求失败：{0}")]
    Transport(String),
    #[error("接口返回 HTTP {status}：{message}")]
    Http { status: u16, message: String },
    #[error("接口限流（HTTP {status}），建议等待 {retry_after_secs:?} 秒")]
    RateLimited {
        status: u16,
        retry_after_secs: Option<u64>,
    },
    #[error("接口业务错误 {code}：{message}")]
    Business { code: i64, message: String },
    #[error("接口响应格式异常：{0}")]
    InvalidResponse(String),
    #[error("接口输入无效：{0}")]
    InvalidInput(String),
    #[error("未找到该元件或资产：{0}")]
    NotFound(String),
    #[error("响应超过大小上限：{limit} 字节")]
    TooLarge { limit: usize },
    #[error("下载内容不是预期文件：{0}")]
    InvalidFile(String),
}

impl ApiError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Offline => "E_OFFLINE",
            Self::Transport(_) => "E_NET_TRANSPORT",
            Self::Http { .. } => "E_NET_HTTP",
            Self::RateLimited { .. } => "E_NET_RATE_LIMIT",
            Self::Business { .. } => "E_NET_BUSINESS",
            Self::InvalidResponse(_) => "E_NET_RESPONSE",
            Self::InvalidInput(_) => "E_NET_INPUT",
            Self::NotFound(_) => "E_NET_NOT_FOUND",
            Self::TooLarge { .. } => "E_NET_TOO_LARGE",
            Self::InvalidFile(_) => "E_NET_FILE",
        }
    }

    pub fn retryable(&self) -> bool {
        matches!(
            self,
            Self::Transport(_)
                | Self::Http {
                    status: 403 | 429 | 500 | 502 | 503 | 504,
                    ..
                }
                | Self::RateLimited { .. }
        )
    }
}
