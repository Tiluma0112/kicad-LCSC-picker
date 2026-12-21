use thiserror::Error;

#[derive(Debug, Error)]
pub enum CatalogError {
    #[error("目录数据库错误：{0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("目录文件 I/O 错误：{0}")]
    Io(#[from] std::io::Error),
    #[error("目录数据库不可用：{0}")]
    InvalidDatabase(String),
    #[error("目录更新失败：{0}")]
    Update(String),
    #[error("下载压缩包无效：{0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("网络请求失败：{0}")]
    Http(#[from] reqwest::Error),
}

impl CatalogError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Sqlite(_) => "E_DB_SQLITE",
            Self::Io(_) => "E_DB_IO",
            Self::InvalidDatabase(_) => "E_DB_INVALID",
            Self::Update(_) => "E_DB_UPDATE",
            Self::Zip(_) => "E_DB_ZIP",
            Self::Http(_) => "E_NET_HTTP",
        }
    }
}
