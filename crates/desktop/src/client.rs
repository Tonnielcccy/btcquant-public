//! 与本地 Rust 服务通信的客户端。
//!
//! 桌面端**不直连 OKX、也不直连 Postgres**：
//! 所有行情都从 `http://127.0.0.1:8788` 拿。这样"UI 和 Python 同源"
//! 是结构上成立的，而不是靠约定。

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};

/// 本地服务的默认端口。多实例或部署实例可以用 BTCQ_API_PORT 改。
pub const DEFAULT_PORT: u16 = 8788;

/// 桌面端要连的端口：只有 `BTCQ_API_PORT` 给出合法端口时才改。
///
/// 之前这里写死 8788，部署实例换了端口后桌面端仍去敲 8788，会连到同机另一个
/// 实例上；端口可配置之后，"连错实例"至少不会因为端口写死而发生。
pub fn api_port() -> u16 {
    std::env::var("BTCQ_API_PORT")
        .ok()
        .and_then(|value| value.trim().parse::<u16>().ok())
        .filter(|port| *port >= 1024)
        .unwrap_or(DEFAULT_PORT)
}

pub fn api_base() -> String {
    format!("http://127.0.0.1:{}", api_port())
}

pub fn ws_url() -> String {
    format!("ws://127.0.0.1:{}/ws", api_port())
}

// ------------------------------------------------------------------ DTO

#[derive(Debug, Clone, Deserialize)]
pub struct BarDto {
    pub ts: i64,
    pub o: String,
    pub h: String,
    pub l: String,
    pub c: String,
    pub v: String,
    #[serde(default)]
    pub closed: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CandlesResp {
    pub inst: String,
    pub tf: String,
    pub bars: Vec<BarDto>,
    #[serde(default)]
    pub collected: Option<bool>,
    #[serde(default)]
    pub has_more: Option<bool>,
    #[serde(default)]
    pub tick_sz: Option<String>,
    #[serde(default)]
    pub counterpart_available: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct TickerDto {
    pub inst: String,
    pub last: Option<String>,
    pub change_pct: Option<String>,
    pub high_24h: Option<String>,
    pub low_24h: Option<String>,
    pub vol_24h: Option<String>,
    /// 成交额（USDT）。和上面的币量不是同一量纲，界面必须分开标注。
    #[serde(default)]
    pub vol_quote_24h: Option<String>,
    pub ts: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct InstrumentDto {
    pub inst_id: String,
    pub inst_type: String,
    pub ct_val: Option<String>,
    pub lot_sz: Option<String>,
    pub min_sz: Option<String>,
    pub tick_sz: Option<String>,
    pub max_lever: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct HealthDto {
    pub ok: bool,
    pub db: bool,
    pub live_clients: usize,
    pub now: i64,
    /// 后端身份。旧版本服务不返回这个字段，所以是可选值。
    #[serde(default)]
    pub service: Option<ServiceInfoDto>,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct ServiceInfoDto {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub version: String,
    /// 接口兼容号：描述"这套接口能不能互相理解"，不是版本字符串。
    #[serde(default)]
    pub api: u32,
    #[serde(default)]
    pub instance: Option<String>,
}

// ------------------------------------------------------------------ 请求

pub(crate) fn client() -> reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .timeout(Duration::from_secs(15))
                // 本机服务绕开代理；复用连接池，避免每次轮询重新建连。
                .no_proxy()
                .build()
                .expect("初始化本地行情客户端失败")
        })
        .clone()
}

/// 把非 2xx 响应翻成一句人话。
///
/// 服务端在 4xx/5xx 时会带 `{"error": "OKX 没有标的 XAU-USDT"}`。
/// 这里必须把它读出来：只显示 "服务返回 404 Not Found"，
/// 等于把"为什么没有"藏起来，用户只能猜。
pub(crate) async fn api_error(resp: reqwest::Response) -> String {
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
        if let Some(message) = value["error"].as_str() {
            return message.to_string();
        }
    }
    format!("服务返回 {status}")
}

pub async fn fetch_bars(
    base: &str,
    inst: &str,
    tf: &str,
    limit: i64,
) -> Result<CandlesResp, String> {
    let url = format!("{base}/api/candles?inst={inst}&tf={tf}&limit={limit}");
    let resp = client()
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("连不上本地服务（{base}）：{e}"))?;
    if !resp.status().is_success() {
        return Err(api_error(resp).await);
    }
    resp.json::<CandlesResp>()
        .await
        .map_err(|e| format!("解析 K 线失败：{e}"))
}

pub async fn fetch_ticker(base: &str, inst: &str) -> Result<TickerDto, String> {
    let url = format!("{base}/api/ticker?inst={inst}");
    let resp = client()
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("连不上本地服务（{base}）：{e}"))?;
    if !resp.status().is_success() {
        return Err(api_error(resp).await);
    }
    resp.json::<TickerDto>()
        .await
        .map_err(|e| format!("解析 24h 行情失败：{e}"))
}

pub async fn fetch_instruments(base: &str) -> Result<Vec<InstrumentDto>, String> {
    let url = format!("{base}/api/instruments");
    client()
        .get(&url)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json::<Vec<InstrumentDto>>()
        .await
        .map_err(|e| e.to_string())
}

/// 搜索结果里的一条。
#[derive(Debug, Clone, Deserialize)]
pub struct SymbolDto {
    pub inst_id: String,
    /// `SPOT` / `SWAP`
    pub inst_type: String,
    pub base_ccy: String,
    pub quote_ccy: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub tick_sz: Option<String>,
    #[serde(default)]
    pub ct_val: Option<String>,
    #[serde(default)]
    pub collected: Option<bool>,
}

impl SymbolDto {
    pub fn is_perp(&self) -> bool {
        self.inst_type.eq_ignore_ascii_case("SWAP")
    }

    pub fn pair(&self) -> String {
        format!("{}/{}", self.base_ccy, self.quote_ccy)
    }

    pub fn kind_label(&self) -> &'static str {
        if self.is_perp() {
            "永续"
        } else {
            "现货"
        }
    }

    pub fn is_live(&self) -> bool {
        self.state.eq_ignore_ascii_case("live")
    }
}

/// 在交易所目录里搜标的。`q` 为空时服务端回热门列表。
pub async fn search_symbols(
    base: &str,
    query: &str,
    limit: usize,
) -> Result<Vec<SymbolDto>, String> {
    let limit = limit.to_string();
    let resp = client()
        .get(format!("{base}/api/search"))
        // 用 query() 而不是拼字符串：`BTC/USDT` 里的 `/` 必须转义
        .query(&[("q", query), ("limit", limit.as_str())])
        .send()
        .await
        .map_err(|e| format!("连不上本地服务（{base}）：{e}"))?;

    let status = resp.status();
    if !status.is_success() {
        // 服务端会带 {"error": "..."}：把原因显示出来，别只给一个状态码
        let text = resp.text().await.unwrap_or_default();
        let message = serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|v| v["error"].as_str().map(str::to_string))
            .unwrap_or_else(|| format!("服务返回 {status}"));
        return Err(message);
    }

    resp.json::<Vec<SymbolDto>>()
        .await
        .map_err(|e| format!("解析标的列表失败：{e}"))
}

pub async fn fetch_health(base: &str) -> Result<HealthDto, String> {
    client()
        .get(format!("{base}/api/health"))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json::<HealthDto>()
        .await
        .map_err(|e| e.to_string())
}

// ------------------------------------------------------------------ WS

/// 实时 K 线流。断线后自动重连，永不结束——订阅一旦建立就一直活着。
///
/// `inst` 用来过滤：服务端把所有品种都广播出来，每个窗口只关心自己那个。
pub fn live_stream(inst: String) -> impl futures_util::Stream<Item = LiveEvent> + Send + 'static {
    iced::stream::channel(256, move |mut output| async move {
        // 端口在流创建时解析一次：断了重连也连同一个实例
        let url = ws_url();
        loop {
            match tokio_tungstenite::connect_async(&url).await {
                Ok((mut ws, _)) => {
                    let _ = output.send(LiveEvent::Connected).await;
                    while let Some(msg) = ws.next().await {
                        let Ok(msg) = msg else { break };
                        let tokio_tungstenite::tungstenite::Message::Text(t) = msg else {
                            continue;
                        };
                        let Ok(v) = serde_json::from_str::<serde_json::Value>(&t) else {
                            continue;
                        };
                        if v["type"] == "candle" && v["inst"] == inst.as_str() {
                            if let Ok(bar) = serde_json::from_value::<BarDto>(v["bar"].clone()) {
                                if output.send(LiveEvent::Bar(bar)).await.is_err() {
                                    return;
                                }
                            }
                        }
                    }
                    let _ = output.send(LiveEvent::Disconnected).await;
                }
                Err(_) => {
                    let _ = output.send(LiveEvent::Disconnected).await;
                }
            }
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
    })
}

#[derive(Debug, Clone)]
pub enum LiveEvent {
    Connected,
    Disconnected,
    Bar(BarDto),
}

// ------------------------------------------------------------------ 链路状态

#[derive(Debug, Clone, Deserialize)]
pub struct StatusDto {
    #[serde(default)]
    pub download: Option<crate::download::Progress>,
    #[serde(default)]
    pub history: std::collections::BTreeMap<String, String>,
    pub server: ServerPart,
    pub db: DbPart,
    pub okx: OkxPart,
    pub live_clients: usize,
    pub instruments: Vec<InstCoverageDto>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ServerPart {
    pub ok: bool,
    pub uptime_secs: i64,
    pub now: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DbPart {
    pub ok: bool,
    pub latency_ms: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct OkxPart {
    pub ws_connected: bool,
    pub last_tick_age_secs: Option<i64>,
    pub bars_written: u64,
    pub last_write_age_secs: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct InstCoverageDto {
    pub inst: String,
    pub bars: i64,
    pub first_ts: Option<i64>,
    pub last_ts: Option<i64>,
    pub last_bar_age_secs: Option<i64>,
    pub gaps_open: i64,
}

pub async fn fetch_status(base: &str) -> Result<StatusDto, String> {
    client()
        .get(format!("{base}/api/status"))
        .timeout(Duration::from_secs(6))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json::<StatusDto>()
        .await
        .map_err(|e| e.to_string())
}

#[derive(Debug, Clone, Deserialize)]
pub struct DerivDto {
    pub inst: String,
    pub funding_rate: Option<String>,
    pub funding_ts: Option<i64>,
    pub next_funding_ts: Option<i64>,
    pub next_funding_in_secs: Option<i64>,
    pub recent: Vec<FundingDto>,

    /// 持仓量（张）
    #[serde(default)]
    pub oi: Option<String>,
    /// 持仓量（币）
    #[serde(default)]
    pub oi_ccy: Option<String>,
    /// 名义价值（USDT）——张数对使用者没意义，这个才是"场内多少钱"
    #[serde(default)]
    pub oi_notional: Option<String>,
    #[serde(default)]
    pub oi_ts: Option<i64>,
    /// 与 1 小时前相比的变化率（%）；样本不足时为 None
    #[serde(default)]
    pub oi_change_1h_pct: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct FundingDto {
    pub ts: i64,
    pub rate: String,
}

pub async fn fetch_derivs(base: &str, inst: &str) -> Result<DerivDto, String> {
    client()
        .get(format!("{base}/api/derivs?inst={inst}"))
        .timeout(Duration::from_secs(6))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json::<DerivDto>()
        .await
        .map_err(|e| e.to_string())
}

/// 向左翻页：取比 `end` 更早的一页历史。
pub async fn fetch_bars_before(
    base: &str,
    inst: &str,
    tf: &str,
    limit: i64,
    end: i64,
) -> Result<CandlesResp, String> {
    let url = format!("{base}/api/candles?inst={inst}&tf={tf}&limit={limit}&end={end}");
    let resp = client()
        .get(&url)
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|e| format!("加载更早的数据失败：{e}"))?;
    if !resp.status().is_success() {
        return Err(api_error(resp).await);
    }
    resp.json::<CandlesResp>()
        .await
        .map_err(|e| format!("解析 K 线失败：{e}"))
}
