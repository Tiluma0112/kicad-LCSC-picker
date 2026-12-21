use thiserror::Error;

/// Stable, user-presentable error categories.
///
/// Display text is intentionally useful on its own; callers may prepend the
/// concrete next action from the command or UI layer.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum DomainError {
    #[error("无效的 LCSC 编号：{0}（应形如 C25804）")]
    InvalidLcsc(String),
    #[error("无效的查询条件：{0}")]
    InvalidQuery(String),
    #[error("封装几何缺少可用焊盘，或焊盘编号重复：{0}")]
    InvalidFootprint(String),
    #[error("符号缺少有效引脚，或引脚编号重复：{0}")]
    InvalidSymbol(String),
}

impl DomainError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidLcsc(_) => "E_DOMAIN_LCSC",
            Self::InvalidQuery(_) => "E_DOMAIN_QUERY",
            Self::InvalidFootprint(_) => "E_ASSET_FOOTPRINT",
            Self::InvalidSymbol(_) => "E_ASSET_SYMBOL",
        }
    }
}
