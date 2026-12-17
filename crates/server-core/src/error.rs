use thiserror::Error;

#[derive(Debug, Error)]
pub enum AppError {
    #[error("配置错误: {0}")]
    Config(String),

    #[error("HTTP 请求失败: {0}")]
    Http(#[from] reqwest::Error),

    #[error("JSON 解析失败: {0}")]
    Json(#[from] serde_json::Error),

    #[error("数据库错误: {0}")]
    Db(#[from] sqlx::Error),

    #[error("数值解析失败: 字段 {field} 的值 {value:?} 不是合法数字")]
    Number { field: &'static str, value: String },

    #[error("OKX 返回错误: code={code} msg={msg}")]
    Okx { code: String, msg: String },

    #[error("WebSocket 错误: {0}")]
    Ws(String),

    #[error("URL 非法: {0}")]
    Url(#[from] url::ParseError),
}

pub type Result<T> = std::result::Result<T, AppError>;

impl AppError {
    pub fn number(field: &'static str, value: &str) -> Self {
        Self::Number { field, value: value.to_string() }
    }
}
