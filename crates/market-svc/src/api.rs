//! 本地 HTTP / WebSocket 接口。
//!
//! 行情查询和实时分发的**唯一权威来源**是 Rust 服务：
//!   * 桌面端 UI（Iced）通过 HTTP 拉历史、WebSocket 收实时；
//!   * 内置 Python 运行时通过**同一个** HTTP 接口拿数据。
//!
//! 这是"Python 能获取与 UI 同源的行情数据"那条验收标准的技术保证——
//! 如果 Python 自己连 OKX 或直连 Postgres，同源就成了一句口号。

use axum::http::StatusCode;
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Query, State,
    },
    response::IntoResponse,
    routing::get,
    Json, Router,
};
use chrono::{DateTime, TimeZone, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::broadcast;
use tracing::{info, warn};

use server_core::types::{Candle, CandleSource};

use crate::candle_cache::bucket_sql;
use crate::hub::Hub;
use market_timeframe::Timeframe;

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    /// 实时 K 线广播：写入器每收到一条就发一次，
    /// UI 因此能看见"正在形成的这根"在动，而不是等收盘才跳一下。
    pub live: broadcast::Sender<Candle>,
    /// 各条链路的真实状态。
    ///
    /// 界面上的"已连接"必须能分清是哪一段：
    /// OKX → 本服务 是一条，本服务 → 桌面端 是另一条。
    /// 只报"连上了"而不说是哪条，等于没报。
    pub link: Arc<LinkStatus>,
    /// 临时标的（没采集过、按需向交易所取）的目录、懒加载与订阅
    pub hub: Arc<Hub>,
    pub paper: Arc<crate::paper::PaperService>,
}

/// 采集链路状态，由 live 写入器更新、由 `/api/status` 读取。
#[derive(Default)]
pub struct LinkStatus {
    pub downloads: crate::download::Downloads,
    pub data_changes: tokio::sync::Mutex<()>,
    pub collection: Option<tokio::sync::mpsc::Sender<crate::startup::Change>>,
    pub history: crate::startup::History,
    /// OKX 行情 WebSocket 当前是否连着
    pub okx_ws: AtomicBool,
    /// 最近一条行情消息的时间戳（秒）。用"多久没消息"判断链路是否僵死，
    /// 比一个布尔量可靠得多——连接还在但没数据，这才是要报警的情况。
    pub last_tick_at: AtomicI64,
    /// 启动时刻，用于算 uptime
    pub started_at: i64,
    /// 本次进程累计写入的 K 线条数
    pub bars_written: AtomicU64,
    pub bars_received: AtomicU64,
    pub pending_bars: AtomicU64,
    pub write_failures: AtomicU64,
    /// 最近一次成功写入的时间
    pub last_write_at: AtomicI64,
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .merge(crate::paper::routes())
        .merge(crate::download::routes())
        .route("/api/health", get(health))
        .route("/api/status", get(status))
        .route("/api/instruments", get(instruments))
        .route("/api/search", get(search))
        .route("/api/candles", get(candles))
        .route("/api/mark-candles", get(mark_candles))
        .route("/api/ticker", get(ticker))
        .route("/api/coverage", get(coverage))
        .route("/api/derivs", get(derivs))
        .route("/api/funding", get(funding_history))
        .route("/api/funding/coverage", get(funding_coverage))
        .route("/api/position-tiers", get(position_tiers))
        .route("/ws", get(ws_handler))
        .with_state(state)
}

pub async fn serve(
    listener: tokio::net::TcpListener,
    state: AppState,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> anyhow::Result<()> {
    info!(bind = %listener.local_addr()?, "HTTP/WS 接口已监听");
    axum::serve(listener, router(state))
        .with_graceful_shutdown(shutdown)
        .await?;
    Ok(())
}

// ---------------------------------------------------------------- DTO

#[derive(Serialize)]
struct BarDto {
    ts: i64,
    o: String,
    h: String,
    l: String,
    c: String,
    v: String,
    closed: bool,
}

fn bar_dto(c: &Candle) -> BarDto {
    BarDto {
        ts: c.ts.timestamp(),
        o: c.open.to_string(),
        h: c.high.to_string(),
        l: c.low.to_string(),
        c: c.close.to_string(),
        v: c.vol.to_string(),
        closed: c.is_closed,
    }
}

#[derive(Serialize)]
struct HealthDto {
    ok: bool,
    db: bool,
    live_clients: usize,
    now: i64,
    /// 服务身份与接口兼容号。桌面端据此确认连的是自己的实例、版本也匹配。
    service: ServiceInfo,
}

/// 服务身份。`instance` 来自部署时的 BTCQ_INSTANCE_ID，用来区分同机多套实例。
#[derive(Serialize, Clone)]
struct ServiceInfo {
    name: &'static str,
    version: &'static str,
    api: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    instance: Option<String>,
}

const SERVICE_NAME: &str = "btcq-server";
/// 接口兼容号：破坏性变更才加一，桌面端比对的是"能不能理解"而不是版本字符串。
pub(crate) const API_VERSION: u32 = 2;

fn service_info() -> ServiceInfo {
    ServiceInfo {
        name: SERVICE_NAME,
        version: env!("CARGO_PKG_VERSION"),
        api: API_VERSION,
        instance: std::env::var("BTCQ_INSTANCE_ID")
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty()),
    }
}

async fn health(State(st): State<AppState>) -> impl IntoResponse {
    let db = sqlx::query_scalar::<_, i32>("SELECT 1")
        .fetch_one(&st.pool)
        .await
        .is_ok();
    Json(HealthDto {
        ok: db,
        db,
        live_clients: st.live.receiver_count(),
        now: Utc::now().timestamp(),
        service: service_info(),
    })
}

#[derive(Serialize)]
struct InstDto {
    inst_id: String,
    inst_type: String,
    ct_val: Option<String>,
    lot_sz: Option<String>,
    min_sz: Option<String>,
    tick_sz: Option<String>,
    max_lever: Option<String>,
    listed_at: Option<i64>,
}

type ApiFailure = (StatusCode, Json<serde_json::Value>);

fn invalid_request(message: &str) -> ApiFailure {
    (
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({"error": message})),
    )
}

fn query_failed(error: sqlx::Error) -> ApiFailure {
    warn!(err = %error, "行情查询失败");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(serde_json::json!({"error": "行情数据库查询失败，请检查服务日志"})),
    )
}

async fn instruments(State(st): State<AppState>) -> Result<Json<Vec<InstDto>>, ApiFailure> {
    let rows: Vec<(
        String,
        String,
        Option<Decimal>,
        Option<Decimal>,
        Option<Decimal>,
        Option<Decimal>,
        Option<Decimal>,
        Option<i64>,
    )> = sqlx::query_as(
        "SELECT inst_id, inst_type, ct_val, lot_sz, min_sz, tick_sz, max_lever, floor(extract(epoch FROM listed_at))::bigint
               FROM market.instrument ORDER BY inst_type, inst_id",
    )
    .fetch_all(&st.pool)
    .await
    .map_err(query_failed)?;

    Ok(Json(
        rows.into_iter()
            .map(|(id, ty, ct, lot, min, tick, lev, listed_at)| InstDto {
                listed_at,
                inst_id: id,
                inst_type: ty,
                ct_val: ct.map(|d| d.to_string()),
                lot_sz: lot.map(|d| d.to_string()),
                min_sz: min.map(|d| d.to_string()),
                tick_sz: tick.map(|d| d.to_string()),
                max_lever: lev.map(|d| d.to_string()),
            })
            .collect::<Vec<_>>(),
    ))
}

#[derive(Deserialize)]
struct SearchQuery {
    #[serde(default)]
    q: String,
    #[serde(default)]
    limit: Option<usize>,
}

/// 标的搜索：`/api/search?q=XAUUSDT`。
///
/// 桌面端"换一个标的看看"就靠它。目录来自交易所，不写死任何品种，
/// 所以新上架的产品不需要改代码。
async fn search(
    State(st): State<AppState>,
    Query(q): Query<SearchQuery>,
) -> Result<Json<Vec<crate::hub::SearchHit>>, ApiFailure> {
    let limit = q.limit.unwrap_or(30).clamp(1, 50);
    st.hub
        .search(&q.q, limit)
        .await
        .map(Json)
        .map_err(|message| {
            (
                StatusCode::BAD_GATEWAY,
                Json(serde_json::json!({ "error": message })),
            )
        })
}

/// 交易所侧的错误：产品不存在是 404，其它（限频、网络）是 502。
fn upstream_failure(message: String) -> ApiFailure {
    let status = if message.contains("没有标的") {
        StatusCode::NOT_FOUND
    } else {
        StatusCode::BAD_GATEWAY
    };
    (status, Json(serde_json::json!({ "error": message })))
}

#[derive(Deserialize)]
struct CandleQuery {
    inst: String,
    #[serde(default)]
    tf: Option<String>,
    #[serde(default)]
    limit: Option<i64>,
    /// 只取早于这个时间戳（秒）的数据，用于向左翻页加载历史
    #[serde(default)]
    end: Option<i64>,
    /// 回测只读取持续采集或主动下载的分钟，排除临时行情。
    #[serde(default)]
    require_collected: bool,
}

#[derive(Serialize)]
struct CandleResp {
    inst: String,
    tf: String,
    bars: Vec<BarDto>,
    collected: bool,
    /// 非空页允许继续翻页，空页才表示历史已经到底。
    has_more: bool,
    tick_sz: Option<String>,
    counterpart_available: Option<bool>,
}

async fn mark_candles(
    State(st): State<AppState>,
    Query(q): Query<CandleQuery>,
) -> Result<Json<CandleResp>, ApiFailure> {
    if q.tf.as_deref().unwrap_or("1m") != "1m" {
        return Err(invalid_request("mark-candles only supports 1m"));
    }
    let end = q
        .end
        .map(|s| {
            Utc.timestamp_opt(s, 0)
                .single()
                .ok_or_else(|| invalid_request("invalid end"))
        })
        .transpose()?;
    let rows: Vec<(DateTime<Utc>,Decimal,Decimal,Decimal,Decimal,bool)> = sqlx::query_as(
        "SELECT ts,open,high,low,close,is_closed FROM market.mark_candle_1m WHERE inst_id=$1 AND ($2::timestamptz IS NULL OR ts<$2) ORDER BY ts DESC LIMIT $3")
        .bind(&q.inst).bind(end).bind(q.limit.unwrap_or(500).clamp(1,5000)).fetch_all(&st.pool).await.map_err(query_failed)?;
    let mut bars: Vec<Candle> = rows
        .into_iter()
        .map(|(ts, open, high, low, close, is_closed)| Candle {
            inst_id: q.inst.clone(),
            ts,
            open,
            high,
            low,
            close,
            is_closed,
            vol: Decimal::ZERO,
            vol_ccy: None,
            vol_quote: None,
            source: CandleSource::RestRepair,
        })
        .collect();
    bars.sort_by_key(|b| b.ts);
    Ok(Json(CandleResp {
        inst: q.inst,
        tf: "1m".into(),
        collected: true,
        has_more: !bars.is_empty(),
        bars: bars.iter().map(bar_dto).collect(),
        tick_sz: None,
        counterpart_available: None,
    }))
}

async fn candles(
    State(st): State<AppState>,
    Query(q): Query<CandleQuery>,
) -> Result<Json<CandleResp>, ApiFailure> {
    let tf = q.tf.unwrap_or_else(|| "1m".to_string());
    let period = Timeframe::parse(&tf).map_err(|e| invalid_request(&e))?;
    let minutes = period.seconds() / 60;
    let limit = q.limit.unwrap_or(500).clamp(1, 5000);
    let collected = st.hub.is_collected(&q.inst);
    let archived = q.require_collected && !collected && st.hub.has_collected(&q.inst);
    let collected = collected || archived;
    let downloaded = q.require_collected && !collected && st.hub.downloaded(&q.inst).await;
    if q.require_collected && !collected && !downloaded {
        return Err(invalid_request(&format!(
            "{} 当前仅提供临时行情，请先在「设置 → 数据管理」中下载回测区间",
            q.inst
        )));
    }

    if q.require_collected {
        if let Some(reason) = st.link.history.unavailable(&q.inst) {
            return Err((
                StatusCode::SERVICE_UNAVAILABLE,
                Json(serde_json::json!({"error":reason})),
            ));
        }
    }

    let end = q
        .end
        .map(|s| {
            Utc.timestamp_opt(s, 0)
                .single()
                .ok_or_else(|| invalid_request("end 必须是有效的 Unix 秒时间戳"))
        })
        .transpose()?;

    // 聚合要往前多取 (周期倍数 × 所需根数) 根 1m
    let need_1m = (limit * minutes).clamp(1, 200_000);

    // 没采集过的标的：按需向交易所要，不经过数据库。
    // 它们本来就是为了"随便看一眼"存在的，把整套历史灌进 candle_1m
    // 要翻上百页；直接取交易所现成的周期 K 线是一次请求。
    if !collected && !downloaded {
        let bars = st
            .hub
            .candles(&q.inst, period, limit, end)
            .await
            .map_err(upstream_failure)?;
        let start = bars.len().saturating_sub(limit as usize);
        return Ok(Json(CandleResp {
            collected: false,
            has_more: !bars.is_empty(),
            tick_sz: st.hub.tick_size(&q.inst).await,
            counterpart_available: st.hub.counterpart_available(&q.inst).await,
            inst: q.inst,
            tf,
            bars: bars[start..].iter().map(bar_dto).collect(),
        }));
    }

    if minutes > 1440 {
        let bars = if q.require_collected {
            crate::candle_cache::query_period(&st.pool, &q.inst, period, limit, end, None, true)
                .await
        } else {
            st.hub.long_candles(&q.inst, period, limit, end).await
        }
        .map_err(query_failed)?;
        let tick_sz = sqlx::query_scalar::<_, Decimal>(
            "SELECT tick_sz FROM market.instrument WHERE inst_id = $1",
        )
        .bind(&q.inst)
        .fetch_optional(&st.pool)
        .await
        .ok()
        .flatten()
        .map(|v| v.to_string());
        return Ok(Json(CandleResp {
            collected: true,
            has_more: !bars.is_empty(),
            tick_sz,
            counterpart_available: st.hub.counterpart_available(&q.inst).await,
            inst: q.inst,
            tf,
            bars: bars.iter().map(bar_dto).collect(),
        }));
    }
    let source = if q.require_collected {
        "market.backtest_candle_1m"
    } else {
        "market.saved_candle_1m"
    };
    let sql = format!(
        "SELECT ts, open, high, low, close, vol, is_closed
                 FROM {source}
                WHERE inst_id = $1
                  AND ($2::timestamptz IS NULL OR ts < $2)
                ORDER BY ts DESC LIMIT $3"
    );

    let rows: Vec<(
        DateTime<Utc>,
        Decimal,
        Decimal,
        Decimal,
        Decimal,
        Decimal,
        bool,
    )> = match sqlx::query_as(&sql)
        .bind(&q.inst)
        .bind(end)
        .bind(need_1m)
        .fetch_all(&st.pool)
        .await
    {
        Ok(r) => r,
        Err(e) => return Err(query_failed(e)),
    };

    let mut bars: Vec<Candle> = rows
        .into_iter()
        .map(|(ts, o, h, l, c, v, closed)| Candle {
            inst_id: q.inst.clone(),
            ts,
            open: o,
            high: h,
            low: l,
            close: c,
            vol: v,
            vol_ccy: None,
            vol_quote: None,
            is_closed: closed,
            source: CandleSource::Ws,
        })
        .collect();
    bars.sort_by_key(|b| b.ts);

    let bars = if minutes == 1 {
        bars
    } else {
        aggregate(&bars, minutes)
    };

    let start = bars.len().saturating_sub(limit as usize);
    let tick_sz = if limit > 2 {
        sqlx::query_scalar::<_, Decimal>("SELECT tick_sz FROM market.instrument WHERE inst_id = $1")
            .bind(&q.inst)
            .fetch_optional(&st.pool)
            .await
            .ok()
            .flatten()
            .map(|d| d.to_string())
    } else {
        None
    };
    Ok(Json(CandleResp {
        collected: true,
        has_more: !bars.is_empty(),
        tick_sz,
        counterpart_available: st.hub.counterpart_available(&q.inst).await,
        inst: q.inst,
        tf,
        bars: bars[start..].iter().map(bar_dto).collect(),
    }))
}

#[derive(Deserialize)]
struct FundingQuery {
    inst: String,
    start: i64,
    end: i64,
}

fn funding_range(q: &FundingQuery) -> Result<(DateTime<Utc>, DateTime<Utc>), ApiFailure> {
    let start = Utc
        .timestamp_opt(q.start, 0)
        .single()
        .ok_or_else(|| invalid_request("start 时间戳无效"))?;
    let end = Utc
        .timestamp_opt(q.end, 0)
        .single()
        .ok_or_else(|| invalid_request("end 时间戳无效"))?;
    if start >= end {
        return Err(invalid_request("需要 start < end，区间为 [start, end)"));
    }
    Ok((start, end))
}

async fn funding_coverage(
    State(st): State<AppState>,
    Query(q): Query<FundingQuery>,
) -> Result<Json<Vec<crate::static_data::FundingWindow>>, ApiFailure> {
    let (start, end) = funding_range(&q)?;
    crate::static_data::funding_windows(&st.pool, &q.inst, start, end)
        .await
        .map(Json)
        .map_err(query_failed)
}

async fn funding_history(
    State(st): State<AppState>,
    Query(q): Query<FundingQuery>,
) -> Result<Json<Vec<FundingDto>>, ApiFailure> {
    let (start, end) = funding_range(&q)?;
    let rows: Vec<(DateTime<Utc>, Decimal)> = sqlx::query_as(
        "SELECT funding_ts, funding_rate FROM market.funding_rate
         WHERE inst_id = $1 AND funding_ts >= $2 AND funding_ts < $3 ORDER BY funding_ts",
    )
    .bind(&q.inst)
    .bind(start)
    .bind(end)
    .fetch_all(&st.pool)
    .await
    .map_err(query_failed)?;
    Ok(Json(
        rows.into_iter()
            .map(|(ts, rate)| FundingDto {
                ts: ts.timestamp(),
                rate: rate.to_string(),
            })
            .collect(),
    ))
}

#[derive(Serialize)]
struct TierDto {
    min_sz: String,
    max_sz: Option<String>,
    mmr: String,
}

async fn position_tiers(
    State(st): State<AppState>,
    Query(q): Query<TickerQuery>,
) -> Result<Json<Vec<TierDto>>, ApiFailure> {
    let rows: Vec<(Decimal, Option<Decimal>, Decimal)> = sqlx::query_as(
        "SELECT min_sz, max_sz, mmr FROM market.position_tier
         WHERE inst_id = $1 AND synced_at = (
             SELECT max(synced_at) FROM market.position_tier WHERE inst_id = $1)
         ORDER BY tier",
    )
    .bind(&q.inst)
    .fetch_all(&st.pool)
    .await
    .map_err(query_failed)?;
    Ok(Json(
        rows.into_iter()
            .map(|(min, max, mmr)| TierDto {
                min_sz: min.to_string(),
                max_sz: max.map(|v| v.to_string()),
                mmr: mmr.to_string(),
            })
            .collect(),
    ))
}

#[derive(Deserialize)]
struct TickerQuery {
    inst: String,
}

#[derive(Serialize)]
struct TickerDto {
    inst: String,
    last: Option<String>,
    change_pct: Option<String>,
    high_24h: Option<String>,
    low_24h: Option<String>,
    /// 币量（现货为 BTC，永续为张数）
    vol_24h: Option<String>,
    /// 成交额（USDT）。和币量不是同一个量纲，界面必须分开标注。
    vol_quote_24h: Option<String>,
    ts: i64,
}

async fn ticker(State(st): State<AppState>, Query(q): Query<TickerQuery>) -> impl IntoResponse {
    // 临时标的：直接用交易所的 24h 快照。数据库里只有零星几根，
    // 按库统计会显示"24h 涨跌幅 0.00%"这种假数据。
    if !st.hub.is_collected(&q.inst) {
        let row = st.hub.ticker(&q.inst).await;
        let dto = match row {
            Some(t) => {
                let change = if t.open_24h > Decimal::ZERO {
                    ((t.last - t.open_24h) / t.open_24h * Decimal::from(100)).round_dp(2)
                } else {
                    Decimal::ZERO
                };
                // OKX 的量纲：现货 vol24h=币、volCcy24h=计价货币；
                // 永续 vol24h=张、volCcy24h=币。成交额统一折成计价货币。
                let (vol, quote_vol) = if q.inst.ends_with("-SWAP") {
                    (t.vol_24h, t.vol_ccy_24h * t.last)
                } else {
                    (t.vol_24h, t.vol_ccy_24h)
                };
                TickerDto {
                    inst: q.inst.clone(),
                    last: Some(t.last.to_string()),
                    change_pct: Some(change.to_string()),
                    high_24h: Some(t.high_24h.to_string()),
                    low_24h: Some(t.low_24h.to_string()),
                    vol_24h: Some(vol.round_dp(4).to_string()),
                    vol_quote_24h: Some(quote_vol.round_dp(2).to_string()),
                    ts: t.ts.timestamp(),
                }
            }
            None => TickerDto {
                inst: q.inst.clone(),
                last: None,
                change_pct: None,
                high_24h: None,
                low_24h: None,
                vol_24h: None,
                vol_quote_24h: None,
                ts: Utc::now().timestamp(),
            },
        };
        return Json(dto);
    }

    // 24h 统计只查一次，避免三次往返
    // 成交额必须乘合约面值：永续的 vol 是**张数**，直接拿 close*vol 会算成
    // "币价×张数"，和真实名义价值差一个 ctVal（BTC 永续是 0.01）。
    let row: Option<(Decimal, Decimal, Decimal, Decimal, Decimal, Decimal)> = sqlx::query_as(
        "SELECT max(c.high), min(c.low), sum(c.vol),
                (array_agg(c.close ORDER BY c.ts DESC))[1],
                (array_agg(c.close ORDER BY c.ts ASC))[1],
                sum(c.close * c.vol * COALESCE(i.ct_val, 1))
           FROM market.saved_candle_1m c
           LEFT JOIN market.instrument i ON i.inst_id = c.inst_id
          WHERE c.inst_id = $1 AND c.ts >= now() - interval '24 hours'",
    )
    .bind(&q.inst)
    .fetch_optional(&st.pool)
    .await
    .ok()
    .flatten();

    let dto = match row {
        Some((hi, lo, vol, last, first, quote_vol)) => {
            let change = if first > Decimal::ZERO {
                ((last - first) / first * Decimal::from(100)).round_dp(2)
            } else {
                Decimal::ZERO
            };
            TickerDto {
                inst: q.inst,
                last: Some(last.to_string()),
                change_pct: Some(change.to_string()),
                high_24h: Some(hi.to_string()),
                low_24h: Some(lo.to_string()),
                vol_24h: Some(vol.round_dp(4).to_string()),
                vol_quote_24h: Some(quote_vol.round_dp(2).to_string()),
                ts: Utc::now().timestamp(),
            }
        }
        None => TickerDto {
            inst: q.inst,
            last: None,
            change_pct: None,
            high_24h: None,
            low_24h: None,
            vol_24h: None,
            vol_quote_24h: None,
            ts: Utc::now().timestamp(),
        },
    };
    Json(dto)
}

// ---------------------------------------------------------------- WS

async fn ws_handler(ws: WebSocketUpgrade, State(st): State<AppState>) -> impl IntoResponse {
    ws.on_upgrade(move |socket| ws_loop(socket, st))
}

async fn ws_loop(mut socket: WebSocket, st: AppState) {
    let mut rx = st.live.subscribe();
    let hello = serde_json::json!({"type": "hello", "clients": rx.len()});
    if socket
        .send(Message::Text(hello.to_string().into()))
        .await
        .is_err()
    {
        return;
    }

    loop {
        tokio::select! {
            incoming = socket.recv() => {
                match incoming {
                    None | Some(Ok(Message::Close(_))) | Some(Err(_)) => break,
                    _ => {} // ping/pong 交给 axum
                }
            }
            ev = rx.recv() => {
                match ev {
                    Ok(c) => {
                        let payload = serde_json::json!({
                            "type": "candle",
                            "inst": c.inst_id,
                            "tf": "1m",
                            "bar": bar_dto(&c),
                        });
                        if socket.send(Message::Text(payload.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        warn!(skipped = n, "WS 客户端处理不过来，丢弃部分推送");
                    }
                    Err(_) => break,
                }
            }
        }
    }
}

// ---------------------------------------------------------------- 聚合

fn tf_minutes(tf: &str) -> Option<i64> {
    Timeframe::parse(tf).ok().map(|t| t.seconds() / 60)
}

/// 按 UTC 对齐把 1m 聚合成更大周期。
///
/// 对齐基准是 **epoch**（UTC 零点），不是本地时区——用本地时区会让
/// 日线和小时线在夏令时/时区切换时错位半小时。
pub(crate) fn aggregate(bars: &[Candle], minutes: i64) -> Vec<Candle> {
    aggregate_period(bars, Timeframe::Minutes(minutes as u32), Timeframe::M1)
}

pub(crate) fn aggregate_period(bars: &[Candle], period: Timeframe, base: Timeframe) -> Vec<Candle> {
    let mut out: Vec<Candle> = Vec::new();
    let mut cur: Option<Candle> = None;
    let mut cur_bucket = i64::MIN;
    let mut expected = 0;

    for b in bars {
        let Some(bucket) = period.bucket_start(b.ts.timestamp()) else {
            continue;
        };
        match cur.as_mut() {
            Some(c) if bucket == cur_bucket => {
                c.high = c.high.max(b.high);
                c.low = c.low.min(b.low);
                c.close = b.close;
                c.vol += b.vol;
                c.is_closed &= b.is_closed && b.ts.timestamp() == expected;
            }
            _ => {
                if let Some(mut c) = cur.take() {
                    c.is_closed &= Some(expected) == period.next_open(cur_bucket);
                    out.push(c);
                }
                let mut c = b.clone();
                c.ts = Utc.timestamp_opt(bucket, 0).single().unwrap_or(b.ts);
                c.inst_id = b.inst_id.clone();
                c.is_closed &= b.ts.timestamp() == bucket;
                cur = Some(c);
                cur_bucket = bucket;
            }
        }
        expected = base.next_open(b.ts.timestamp()).unwrap_or(i64::MIN);
    }
    if let Some(mut c) = cur {
        c.is_closed &= Some(expected) == period.next_open(cur_bucket);
        out.push(c);
    }
    out
}

#[cfg(test)]
pub(crate) mod history_tests {
    use super::*;

    #[test]
    fn shared_python_rust_calendar_contract() {
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../../contracts/acceptance.json")).unwrap();
        for case in fixture["timeframes"].as_array().unwrap() {
            let stamp = |key: &str| {
                DateTime::parse_from_rfc3339(case[key].as_str().unwrap())
                    .unwrap()
                    .timestamp()
            };
            let period = Timeframe::parse(case["period"].as_str().unwrap()).unwrap();
            let start = period.bucket_start(stamp("at")).unwrap();
            assert_eq!(start, stamp("open"));
            assert_eq!(period.next_open(start), Some(stamp("next")));
        }
    }

    #[test]
    fn health_reports_service_identity_and_api_version() {
        // 桌面端靠这几个字段判断"连的是不是自己的实例、版本能不能互认"，
        // 字段改名/丢字段会让它退化成只报"启动失败"。
        let info = service_info();
        assert_eq!(info.name, "btcq-server");
        assert_eq!(info.api, API_VERSION);
        assert!(!info.version.is_empty());
        let value = serde_json::to_value(&info).unwrap();
        assert_eq!(value["name"], "btcq-server");
        assert_eq!(value["api"], API_VERSION);
        assert_eq!(value["version"], env!("CARGO_PKG_VERSION"));
    }

    #[tokio::test]
    #[ignore = "requires BTCQ_TEST_DATABASE_URL; creates a disposable database"]
    async fn database_integration_api_contract() {
        let database = server_core::db::test_support::TestDatabase::create().await;
        let pool = &database.pool;
        server_core::db::ensure_ready(pool).await.unwrap();
        sqlx::raw_sql("INSERT INTO market.instrument(inst_id,inst_type,base_ccy,quote_ccy,lot_sz,min_sz,tick_sz)
            VALUES ('BTC-USDT','SPOT','BTC','USDT',0.00000001,0.00000001,0.00000001);
            INSERT INTO market.candle_1m(inst_id,ts,open,high,low,close,vol,is_closed)
            SELECT 'BTC-USDT', t, 1.123456789012345678, 2, 1, 1.123456789012345678, 3, true
            FROM generate_series('2026-12-01 00:00:00+00'::timestamptz,'2026-12-01 00:09:00+00'::timestamptz,'1 minute') t;
            INSERT INTO market.mark_candle_1m(inst_id,ts,open,high,low,close,is_closed)
            VALUES ('BTC-USDT','2026-12-01 00:00:00+00',1,2,1,1.123456789012345678,true);
            INSERT INTO market.funding_rate(inst_id,funding_ts,funding_rate)
            VALUES ('BTC-USDT-SWAP','2026-12-01 00:02:00+00',0.000123456789);
            INSERT INTO market.position_tier(inst_id,tier,min_sz,max_sz,mmr,imr,max_lever)
            VALUES ('BTC-USDT-SWAP',1,0,1000000,0.005,0.01,100);")
            .execute(pool).await.unwrap();
        let mut state = offline_state();
        state.pool = pool.clone();
        let (subs, _keep) = tokio::sync::mpsc::unbounded_channel();
        state.hub = Arc::new(Hub::new(
            pool.clone(),
            Arc::new(server_core::okx::OkxRest::new("http://127.0.0.1:1").unwrap()),
            subs,
            vec!["BTC-USDT".into()],
        ));
        crate::startup::save_config(pool, &["BTC-USDT".into()])
            .await
            .unwrap();
        let query = || {
            Query(CandleQuery {
                inst: "BTC-USDT".into(),
                tf: Some("5m".into()),
                limit: Some(10),
                end: None,
                require_collected: true,
            })
        };
        let Json(response) = candles(State(state.clone()), query()).await.unwrap();
        assert_eq!(response.bars.len(), 2);
        assert!(response.bars.iter().all(|b| b.closed));
        assert_eq!(
            response.bars[0].c.parse::<Decimal>().unwrap(),
            "1.123456789012345678".parse::<Decimal>().unwrap()
        );
        assert_eq!(
            response.bars[0].v.parse::<Decimal>().unwrap(),
            Decimal::from(15)
        );
        sqlx::query("DELETE FROM market.candle_1m WHERE ts='2026-12-01 00:02:00+00'")
            .execute(pool)
            .await
            .unwrap();
        let Json(response) = candles(State(state.clone()), query()).await.unwrap();
        assert!(!response.bars[0].closed);
        assert!(response.bars[1].closed);
        let Json(marks) = mark_candles(
            State(state.clone()),
            Query(CandleQuery {
                inst: "BTC-USDT".into(),
                tf: Some("1m".into()),
                limit: Some(10),
                end: None,
                require_collected: true,
            }),
        )
        .await
        .unwrap();
        assert_eq!(marks.bars.len(), 1);
        let start = Utc
            .with_ymd_and_hms(2026, 12, 1, 0, 0, 0)
            .unwrap()
            .timestamp();
        let Json(fundings) = funding_history(
            State(state.clone()),
            Query(FundingQuery {
                inst: "BTC-USDT-SWAP".into(),
                start,
                end: start + 600,
            }),
        )
        .await
        .unwrap();
        assert_eq!(fundings.len(), 1);
        assert_eq!(
            fundings[0].rate.parse::<Decimal>().unwrap(),
            "0.000123456789".parse::<Decimal>().unwrap()
        );
        let Json(tiers) = position_tiers(
            State(state.clone()),
            Query(TickerQuery {
                inst: "BTC-USDT-SWAP".into(),
            }),
        )
        .await
        .unwrap();
        assert_eq!(tiers.len(), 1);
        assert_eq!(
            tiers[0].mmr.parse::<Decimal>().unwrap(),
            "0.005".parse::<Decimal>().unwrap()
        );
        state.link.bars_received.store(10, Ordering::Relaxed);
        state.link.pending_bars.store(1, Ordering::Relaxed);
        let response = status(State(state)).await.into_response();
        let bytes = axum::body::to_bytes(response.into_body(), 65536)
            .await
            .unwrap();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["okx"]["bars_received"], 10);
        assert_eq!(value["okx"]["bars_written"], 0);
        assert!(value["okx"]["last_write_age_secs"].is_null());
        database.close().await;
    }

    fn sample(count: i64) -> Vec<Candle> {
        (0..count)
            .map(|i| Candle {
                inst_id: "BTC-USDT".into(),
                ts: Utc.timestamp_opt(1_767_225_600 + i * 60, 0).unwrap(),
                open: Decimal::from(100),
                high: Decimal::from(101),
                low: Decimal::from(99),
                close: Decimal::from(100),
                vol: Decimal::ONE,
                vol_ccy: None,
                vol_quote: None,
                is_closed: true,
                source: CandleSource::Ws,
            })
            .collect()
    }

    #[test]
    fn calendar_aggregation_preserves_leap_days_and_rejects_missing_months() {
        let mut days = sample(366);
        let start = Utc.with_ymd_and_hms(2024, 1, 1, 0, 0, 0).unwrap();
        for (i, bar) in days.iter_mut().enumerate() {
            bar.ts = start + chrono::Duration::days(i as i64);
        }
        let months = aggregate_period(&days, Timeframe::Month, Timeframe::D1);
        assert_eq!(months.len(), 12);
        assert_eq!(months[1].vol, Decimal::from(29));
        assert!(months.iter().all(|b| b.is_closed));
        let year = aggregate_period(&months, Timeframe::Year, Timeframe::Month);
        assert_eq!(year[0].vol, Decimal::from(366));
        assert!(year[0].is_closed);
        let mut missing = months;
        missing.remove(1);
        assert!(!aggregate_period(&missing, Timeframe::Year, Timeframe::Month)[0].is_closed);
        let weeks = aggregate_period(&days[..14], Timeframe::Week, Timeframe::D1);
        assert_eq!(weeks.len(), 2);
        assert!(weeks
            .iter()
            .all(|b| b.is_closed && b.vol == Decimal::from(7)));
    }

    #[test]
    fn aggregation_requires_a_complete_closed_bucket() {
        let mut bars = sample(10);
        assert!(aggregate(&bars, 5).iter().all(|c| c.is_closed));
        bars[2].is_closed = false;
        let got = aggregate(&bars, 5);
        assert!(!got[0].is_closed);
        assert!(got[1].is_closed);
        bars.remove(7);
        assert!(!aggregate(&bars, 5)[1].is_closed);
        assert!(!aggregate(&bars[1..], 5)[0].is_closed);
        assert_eq!(got[0].vol, Decimal::from(5));
    }

    #[test]
    fn rejects_invalid_or_overflowing_timeframes_without_panicking() {
        for tf in [
            "",
            "0m",
            "-1H",
            "9223372036854775807D",
            "分钟",
            "1441m",
            "1.5h",
            "2d",
        ] {
            assert_eq!(tf_minutes(tf), None);
        }
        assert_eq!(tf_minutes("4H"), Some(240));
        assert_eq!(tf_minutes("1D"), Some(1440));
    }

    #[test]
    fn custom_minute_periods_aggregate_on_their_own_utc_boundaries() {
        for n in 1..=1440 {
            assert_eq!(tf_minutes(&format!("{n}m")), Some(n));
        }
        assert_eq!(tf_minutes("90m"), Some(90));
        assert_eq!(tf_minutes("2h"), Some(120));
        let mut bars = sample(21);
        let start = bars[0].ts.timestamp().div_euclid(420) * 420;
        for (i, bar) in bars.iter_mut().enumerate() {
            bar.ts = Utc.timestamp_opt(start + i as i64 * 60, 0).unwrap();
        }
        let out = aggregate(&bars, 7);
        assert_eq!(out.len(), 3);
        assert!(out
            .iter()
            .all(|bar| bar.is_closed && bar.vol == Decimal::from(7)));
        assert!(out
            .windows(2)
            .all(|w| (w[1].ts - w[0].ts).num_seconds() == 420));
    }

    pub(crate) fn offline_state() -> AppState {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_millis(20))
            .connect_lazy("postgres://test@127.0.0.1:1/test")
            .unwrap();
        let (live, _) = broadcast::channel(1);
        // 采集清单一律写死成 BTC：这些用例测的是"数据库失败要报错"，
        // 不能让它们掉进"临时标的 → 交易所"那条分支（那会变成网络错误）
        let (subs, keep) = tokio::sync::mpsc::unbounded_channel();
        std::mem::forget(keep);
        let hub = Arc::new(Hub::new(
            pool.clone(),
            Arc::new(server_core::okx::OkxRest::new("http://127.0.0.1:1").unwrap()),
            subs,
            vec!["BTC-USDT".into(), "BTC-USDT-SWAP".into()],
        ));
        AppState {
            pool,
            live,
            link: Arc::new(LinkStatus::default()),
            hub,
            paper: crate::paper::PaperService::new(
                "ws://127.0.0.1:1".into(),
                None,
                Arc::new(server_core::okx::OkxRest::new("http://127.0.0.1:1").unwrap()),
            ),
        }
    }

    #[tokio::test]
    async fn database_failure_is_an_error_instead_of_empty_history() {
        let st = offline_state();
        assert!(matches!(
            instruments(State(st.clone())).await,
            Err((StatusCode::INTERNAL_SERVER_ERROR, _))
        ));
        assert!(matches!(
            candles(
                State(st.clone()),
                Query(CandleQuery {
                    inst: "BTC-USDT".into(),
                    tf: None,
                    limit: None,
                    end: None,
                    require_collected: false,
                })
            )
            .await,
            Err((StatusCode::INTERNAL_SERVER_ERROR, _))
        ));
        assert!(matches!(
            funding_history(
                State(st.clone()),
                Query(FundingQuery {
                    inst: "BTC-USDT-SWAP".into(),
                    start: 0,
                    end: 1
                })
            )
            .await,
            Err((StatusCode::INTERNAL_SERVER_ERROR, _))
        ));
        assert!(matches!(
            position_tiers(
                State(st),
                Query(TickerQuery {
                    inst: "BTC-USDT-SWAP".into()
                })
            )
            .await,
            Err((StatusCode::INTERNAL_SERVER_ERROR, _))
        ));
    }

    #[tokio::test]
    async fn temporary_backtest_requests_are_rejected_before_any_upstream_call() {
        let st = offline_state();
        let result = candles(
            State(st),
            Query(CandleQuery {
                inst: "XAUT-USDT".into(),
                tf: None,
                limit: None,
                end: None,
                require_collected: true,
            }),
        )
        .await;
        match result {
            Err((StatusCode::BAD_REQUEST, Json(body))) => {
                assert!(body["error"].as_str().unwrap().contains("临时行情"));
            }
            _ => panic!("临时品种应在查询数据库或交易所之前被拒绝"),
        }
    }

    #[tokio::test]
    async fn invalid_history_parameters_fail_before_querying_database() {
        let st = offline_state();
        assert!(matches!(
            candles(
                State(st.clone()),
                Query(CandleQuery {
                    inst: "BTC-USDT".into(),
                    tf: Some("0m".into()),
                    limit: None,
                    end: None,
                    require_collected: false,
                })
            )
            .await,
            Err((StatusCode::BAD_REQUEST, _))
        ));
        assert!(matches!(
            candles(
                State(st.clone()),
                Query(CandleQuery {
                    inst: "BTC-USDT".into(),
                    tf: None,
                    limit: None,
                    end: Some(i64::MAX),
                    require_collected: false,
                })
            )
            .await,
            Err((StatusCode::BAD_REQUEST, _))
        ));
        assert!(matches!(
            funding_history(
                State(st),
                Query(FundingQuery {
                    inst: "BTC-USDT-SWAP".into(),
                    start: 1,
                    end: 0
                })
            )
            .await,
            Err((StatusCode::BAD_REQUEST, _))
        ));
    }
}

// ---------------------------------------------------------------- 链路状态

/// 覆盖度统计要扫全表（26 万行），5 秒缓存一次。
///
/// 用模块级静态量而不是塞进 `AppState`，是因为它纯粹是查询缓存、
/// 没有业务语义，放进来只会污染状态结构。
static COVERAGE_CACHE: std::sync::OnceLock<std::sync::Mutex<(i64, Vec<InstCoverage>)>> =
    std::sync::OnceLock::new();

#[derive(Serialize, Clone)]
struct ServerPart {
    ok: bool,
    uptime_secs: i64,
    now: i64,
}

#[derive(Serialize, Clone)]
struct DbPart {
    ok: bool,
    latency_ms: i64,
}

#[derive(Serialize, Clone)]
struct OkxPart {
    /// OKX → 本服务 的行情连接
    ws_connected: bool,
    /// 距最近一条行情的秒数。连接在但没数据，这个数会一直涨。
    last_tick_age_secs: Option<i64>,
    bars_written: u64,
    bars_received: u64,
    pending_bars: u64,
    write_failures: u64,
    last_write_age_secs: Option<i64>,
}

#[derive(Serialize, Clone)]
struct InstCoverage {
    inst: String,
    bars: i64,
    first_ts: Option<i64>,
    last_ts: Option<i64>,
    last_bar_age_secs: Option<i64>,
    /// 未修复的缺口数。**这才是"数据可靠"的指标**，不是连接状态。
    gaps_open: i64,
}

#[derive(Serialize)]
struct StatusDto {
    download: Option<crate::download::Progress>,
    history: crate::startup::Phases,
    service: ServiceInfo,
    server: ServerPart,
    db: DbPart,
    okx: OkxPart,
    /// 本服务 → 桌面端/Python 的连接数
    live_clients: usize,
    instruments: Vec<InstCoverage>,
}

async fn status(State(st): State<AppState>) -> impl IntoResponse {
    let now = Utc::now().timestamp();

    let t0 = std::time::Instant::now();
    let db_ok = sqlx::query_scalar::<_, i32>("SELECT 1")
        .fetch_one(&st.pool)
        .await
        .is_ok();
    let db_ms = t0.elapsed().as_millis() as i64;

    let last_tick = st.link.last_tick_at.load(Ordering::Relaxed);
    let last_write = st.link.last_write_at.load(Ordering::Relaxed);
    let started = st.link.started_at;

    Json(StatusDto {
        download: st.link.downloads.snapshot(),
        history: st.link.history.snapshot(),
        service: service_info(),
        server: ServerPart {
            ok: true,
            uptime_secs: if started > 0 { now - started } else { 0 },
            now,
        },
        db: DbPart {
            ok: db_ok,
            latency_ms: db_ms,
        },
        okx: OkxPart {
            ws_connected: st.link.okx_ws.load(Ordering::Relaxed),
            last_tick_age_secs: (last_tick > 0).then(|| now - last_tick),
            bars_written: st.link.bars_written.load(Ordering::Relaxed),
            bars_received: st.link.bars_received.load(Ordering::Relaxed),
            pending_bars: st.link.pending_bars.load(Ordering::Relaxed),
            write_failures: st.link.write_failures.load(Ordering::Relaxed),
            last_write_age_secs: (last_write > 0).then(|| now - last_write),
        },
        live_clients: st.live.receiver_count(),
        instruments: coverage_cached(&st.pool, now).await,
    })
}

async fn coverage_cached(pool: &PgPool, now: i64) -> Vec<InstCoverage> {
    let cell = COVERAGE_CACHE.get_or_init(|| std::sync::Mutex::new((0, Vec::new())));

    if let Ok(g) = cell.lock() {
        if now - g.0 < 5 && !g.1.is_empty() {
            return g.1.clone();
        }
    }

    let rows: Vec<(String, i64, Option<i64>, Option<i64>)> = sqlx::query_as(
        "SELECT inst_id,
                count(*)::bigint,
                extract(epoch FROM min(ts))::bigint,
                extract(epoch FROM max(ts))::bigint
           FROM market.backtest_candle_1m
          GROUP BY inst_id
          ORDER BY inst_id",
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let gaps: Vec<(String, i64)> = sqlx::query_as(
        "SELECT inst_id, count(*)::bigint
           FROM market.data_gap
          WHERE repaired_at IS NULL
          GROUP BY inst_id",
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let out: Vec<InstCoverage> = rows
        .into_iter()
        .map(|(inst, bars, first_ts, last_ts)| InstCoverage {
            gaps_open: gaps
                .iter()
                .find(|(i, _)| i == &inst)
                .map(|(_, n)| *n)
                .unwrap_or(0),
            inst,
            bars,
            first_ts,
            last_ts,
            last_bar_age_secs: last_ts.map(|t| now - t),
        })
        .collect();

    if let Ok(mut g) = cell.lock() {
        *g = (now, out.clone());
    }
    out
}

// ---------------------------------------------------------------- 数据覆盖

#[derive(Deserialize)]
struct CoverageQuery {
    inst: String,
    #[serde(default)]
    tf: Option<String>,
}

#[derive(Serialize)]
struct CoverageDto {
    inst: String,
    tf: String,
    first_ts: Option<i64>,
    last_ts: Option<i64>,
    bars: i64,
    /// 按该周期应有的根数 − 实际根数
    missing: i64,
    gaps: Vec<GapDto>,
}

#[derive(Serialize)]
struct GapDto {
    start: i64,
    end: i64,
    missing_bars: Option<i32>,
    kind: String,
}

async fn coverage(State(st): State<AppState>, Query(q): Query<CoverageQuery>) -> impl IntoResponse {
    let tf = q.tf.unwrap_or_else(|| "1m".to_string());

    // 1m 直接查分区表；其他周期由 1m 聚合而来，覆盖范围就是 1m 的范围。
    let period = Timeframe::parse(&tf).unwrap_or(Timeframe::M1);
    let aggregated = period.seconds() > 86400;
    let query = if aggregated {
        let (bucket, _) = bucket_sql(period);
        format!(
            "SELECT count(DISTINCT bucket)::bigint, extract(epoch FROM min(bucket))::bigint,
                 extract(epoch FROM max(bucket))::bigint FROM (
                 SELECT {bucket} AS bucket FROM market.backtest_candle_1m WHERE inst_id = $1) source"
        )
    } else {
        "SELECT count(*)::bigint, extract(epoch FROM min(ts))::bigint,
                extract(epoch FROM max(ts))::bigint FROM market.backtest_candle_1m WHERE inst_id = $1"
            .into()
    };
    let (bars, first_ts, last_ts): (i64, Option<i64>, Option<i64>) = sqlx::query_as(&query)
        .bind(&q.inst)
        .fetch_one(&st.pool)
        .await
        .unwrap_or((0, None, None));

    let step = tf_minutes(&tf).unwrap_or(1) * 60;
    let expected = match (first_ts, last_ts) {
        (Some(a), Some(b)) if b >= a => period.steps_between(a, b).unwrap_or(0) + 1,
        _ => 0,
    };
    // 1m 之外，用 1m 根数换算应有根数
    let own_bars = if step == 60 || aggregated {
        bars
    } else {
        bars / (step / 60).max(1)
    };

    let gaps: Vec<(i64, i64, Option<i32>, String)> = sqlx::query_as(
        "SELECT extract(epoch FROM gap_start)::bigint,
                extract(epoch FROM gap_end)::bigint,
                missing_bars,
                kind
           FROM market.data_gap
          WHERE inst_id = $1 AND timeframe = $2 AND repaired_at IS NULL
          ORDER BY gap_start DESC
          LIMIT 50",
    )
    .bind(&q.inst)
    .bind(&tf)
    .fetch_all(&st.pool)
    .await
    .unwrap_or_default();

    Json(CoverageDto {
        inst: q.inst,
        tf,
        first_ts,
        last_ts,
        bars: own_bars,
        missing: (expected - own_bars).max(0),
        gaps: gaps
            .into_iter()
            .map(|(start, end, missing_bars, kind)| GapDto {
                start,
                end,
                missing_bars,
                kind,
            })
            .collect(),
    })
}

// ---------------------------------------------------------------- 永续衍生数据

#[derive(Deserialize)]
struct DerivQuery {
    inst: String,
}

#[derive(Serialize)]
struct DerivDto {
    inst: String,
    /// 当前资金费率（最近一次已结算）
    funding_rate: Option<String>,
    funding_ts: Option<i64>,
    /// 下一次结算时间（OKX 永续为每 8 小时，UTC 00/08/16）
    next_funding_ts: Option<i64>,
    next_funding_in_secs: Option<i64>,
    /// 近 3 次费率，用于判断费率环境
    recent: Vec<FundingDto>,

    /// 持仓量（张）
    oi: Option<String>,
    /// 持仓量（币）
    oi_ccy: Option<String>,
    /// 持仓量名义价值（USDT）——张数对用户没有意义，这个才是"多少资金在场内"
    oi_notional: Option<String>,
    oi_ts: Option<i64>,
    /// 与 1 小时前相比的变化率（%）
    oi_change_1h_pct: Option<String>,
}

#[derive(Serialize)]
struct FundingDto {
    ts: i64,
    rate: String,
}

async fn derivs(State(st): State<AppState>, Query(q): Query<DerivQuery>) -> impl IntoResponse {
    let now = Utc::now().timestamp();

    let rows: Vec<(i64, Decimal, Option<i64>)> = sqlx::query_as(
        "SELECT extract(epoch FROM funding_ts)::bigint,
                funding_rate,
                extract(epoch FROM next_funding_ts)::bigint
           FROM market.funding_rate
          WHERE inst_id = $1
          ORDER BY funding_ts DESC
          LIMIT 3",
    )
    .bind(&q.inst)
    .fetch_all(&st.pool)
    .await
    .unwrap_or_default();

    let latest = rows.first().cloned();

    // 持仓量：最新一条 + 1 小时前那条（算变化率）
    let oi_rows: Vec<(Decimal, Decimal, i64)> = sqlx::query_as(
        "SELECT oi, oi_ccy, extract(epoch FROM ts)::bigint
           FROM market.open_interest
          WHERE inst_id = $1
          ORDER BY ts DESC
          LIMIT 2",
    )
    .bind(&q.inst)
    .fetch_all(&st.pool)
    .await
    .unwrap_or_default();

    // 1 小时前的快照：不保证正好有点，取"最接近且不晚于 1 小时前"的那条
    let oi_prev: Option<(Decimal,)> = sqlx::query_as(
        "SELECT oi FROM market.open_interest
          WHERE inst_id = $1 AND ts <= now() - interval '1 hour'
          ORDER BY ts DESC LIMIT 1",
    )
    .bind(&q.inst)
    .fetch_optional(&st.pool)
    .await
    .ok()
    .flatten();

    // 名义价值需要合约面值 ctVal，从 instrument 表取
    let ct_val: Option<Decimal> =
        sqlx::query_scalar("SELECT ct_val FROM market.instrument WHERE inst_id = $1")
            .bind(&q.inst)
            .fetch_optional(&st.pool)
            .await
            .ok()
            .flatten();

    // 数据库里没有 next_funding_ts 时自己算：永续合约固定 8 小时结算
    let next_ts = latest
        .as_ref()
        .and_then(|(_, _, nxt)| *nxt)
        .or_else(|| Some(((now / 28_800) + 1) * 28_800));

    let oi_latest = oi_rows.first();
    let oi_notional = match (oi_latest, ct_val) {
        (Some((oi, _, _)), Some(cv)) => {
            // 持仓量(张) × 面值(币/张) × 价格 = 名义价值(USDT)
            let price: Option<Decimal> = sqlx::query_scalar(
                "SELECT close FROM market.saved_candle_1m WHERE inst_id = $1 ORDER BY ts DESC LIMIT 1",
            )
            .bind(&q.inst)
            .fetch_optional(&st.pool)
            .await
            .ok()
            .flatten();
            price.map(|p| (*oi * cv * p).round_dp(2).to_string())
        }
        _ => None,
    };

    let oi_change = match (oi_latest, oi_prev) {
        (Some((cur, _, _)), Some((prev,))) if prev > Decimal::ZERO => Some(
            ((*cur - prev) / prev * Decimal::from(100))
                .round_dp(2)
                .to_string(),
        ),
        _ => None,
    };

    Json(DerivDto {
        inst: q.inst,
        funding_rate: latest.as_ref().map(|(_, r, _)| r.to_string()),
        funding_ts: latest.as_ref().map(|(ts, _, _)| *ts),
        next_funding_ts: next_ts,
        next_funding_in_secs: next_ts.map(|t| t - now),
        recent: rows
            .into_iter()
            .map(|(ts, rate, _)| FundingDto {
                ts,
                rate: rate.to_string(),
            })
            .collect(),
        oi: oi_latest.map(|(o, _, _)| o.to_string()),
        oi_ccy: oi_latest.map(|(_, c, _)| c.to_string()),
        oi_notional,
        oi_ts: oi_latest.map(|(_, _, t)| *t),
        oi_change_1h_pct: oi_change,
    })
}
