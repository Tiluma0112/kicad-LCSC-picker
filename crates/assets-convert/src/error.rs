use thiserror::Error;

#[derive(Debug, Error)]
pub enum ConvertError {
    #[error("EasyEDA 文档格式不支持：{0}")]
    UnsupportedDocument(String),
    #[error("EasyEDA 文档内容损坏：{0}")]
    InvalidDocument(String),
    #[error("资产几何校验失败：{0}")]
    InvalidGeometry(String),
    #[error("文件写入失败：{0}")]
    Io(#[from] std::io::Error),
    #[error("文件操作失败（{path}）：{source}")]
    IoPath {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("来源元数据序列化失败：{0}")]
    Json(String),
}

impl ConvertError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::UnsupportedDocument(_) => "E_ASSET_UNSUPPORTED",
            Self::InvalidDocument(_) => "E_ASSET_DOCUMENT",
            Self::InvalidGeometry(_) => "E_ASSET_GEOMETRY",
            Self::Io(_) => "E_ASSET_IO",
            Self::IoPath { .. } => "E_ASSET_IO",
            Self::Json(_) => "E_ASSET_METADATA",
        }
    }
}
