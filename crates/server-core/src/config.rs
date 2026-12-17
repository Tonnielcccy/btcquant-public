use std::env;

use crate::error::{AppError, Result};

pub const DEFAULT_OKX_REST_BASE: &str = "https://openapi.okx.com";
pub const DEFAULT_OKX_WS_PUBLIC: &str = "wss://ws.okx.com/ws/v5/public";
pub const DEFAULT_OKX_WS_BUSINESS: &str = "wss://ws.okx.com/ws/v5/business";

/// 运行配置。全部来自环境变量，便于容器化。
#[derive(Debug, Clone)]
pub struct Config {
    pub database_url: String,
    pub okx_rest_base: String,
    /// 公共频道（tickers / books / bbo-tbt …）
    pub okx_ws_public: String,
    /// 业务频道（**K 线 candle\* 都在这里**；用 public 会报 60018 channel doesn't exist）
    pub okx_ws_business: String,
    /// 要采集的产品，逗号分隔
    pub instruments: Vec<String>,
    /// 启动时回补多少天的 1m 历史
    pub backfill_days: i64,
    /// 是否订阅 BBO（bbo-tbt 频道对 API Key 等级有要求，默认关）
    pub subscribe_bbo: bool,
    /// 启动时回补多少天的**资金费率**历史（永续才有）
    pub funding_days: i64,
    /// K 线写库的聚合刷新间隔（毫秒）
    pub flush_interval_ms: u64,
    /// WebSocket 走的 HTTP 代理（`http://127.0.0.1:7890`）。
    /// 留空则直连；国内直连 OKX WS 会频繁被 TLS reset。
    pub ws_proxy: Option<String>,
    /// 本地 HTTP/WS 接口绑定地址（桌面端和内置 Python 都连这里）
    pub api_bind: String,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let database_url = env::var("DATABASE_URL").map_err(|_| {
            AppError::Config(
                "缺少 DATABASE_URL，例如 postgres://btcquant:pwd@127.0.0.1:5432/btcquant?sslmode=disable"
                    .into(),
            )
        })?;

        let instruments = env::var("INSTRUMENTS")
            .unwrap_or_else(|_| "BTC-USDT,BTC-USDT-SWAP".to_string())
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect::<Vec<_>>();

        if instruments.is_empty() {
            return Err(AppError::Config("INSTRUMENTS 不能为空".into()));
        }

        let backfill_days = parse_env("BACKFILL_DAYS", 2i64)?;
        let subscribe_bbo = parse_env("SUBSCRIBE_BBO", false)?;
        let flush_interval_ms = parse_env("FLUSH_INTERVAL_MS", 2000u64)?;
        let funding_days = parse_env("FUNDING_DAYS", 90i64)?;

        Ok(Self {
            database_url,
            okx_rest_base: env::var("OKX_REST_BASE")
                .unwrap_or_else(|_| DEFAULT_OKX_REST_BASE.to_string()),
            okx_ws_public: env::var("OKX_WS_PUBLIC")
                .unwrap_or_else(|_| DEFAULT_OKX_WS_PUBLIC.to_string()),
            okx_ws_business: env::var("OKX_WS_BUSINESS")
                .unwrap_or_else(|_| DEFAULT_OKX_WS_BUSINESS.to_string()),
            instruments,
            backfill_days,
            subscribe_bbo,
            funding_days,
            flush_interval_ms,
            ws_proxy: detect_ws_proxy(),
            api_bind: env::var("API_BIND").unwrap_or_else(|_| "127.0.0.1:8788".to_string()),
        })
    }
}

/// 优先 `WS_PROXY`，其次 `https_proxy` / `HTTPS_PROXY`。
/// 只接受 http(s) 代理——socks 需要另写协商，第一版不做。
fn detect_ws_proxy() -> Option<String> {
    for key in ["WS_PROXY", "https_proxy", "HTTPS_PROXY"] {
        if let Ok(v) = env::var(key) {
            let v = v.trim().to_string();
            if v.is_empty() {
                continue;
            }
            if v.starts_with("socks") {
                // 明确提示：解析不开就当做没配，而不是静默失败
                tracing::warn!(
                    value = %v,
                    "WS 代理不支持 socks（需要额外的 SOCKS5 握手），本进程将直连"
                );
                return None;
            }
            return Some(v);
        }
    }
    None
}

fn parse_env<T>(key: &str, default: T) -> Result<T>
where
    T: std::str::FromStr,
    T::Err: std::fmt::Display,
{
    match env::var(key) {
        Err(_) => Ok(default),
        Ok(v) if v.trim().is_empty() => Ok(default),
        Ok(v) => v
            .trim()
            .parse::<T>()
            .map_err(|e| AppError::Config(format!("{key}={v} 解析失败: {e}"))),
    }
}
