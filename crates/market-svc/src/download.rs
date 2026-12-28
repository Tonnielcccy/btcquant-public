//! A single sequential download/repair queue. Resume from committed closed minutes.
use crate::{
    api::AppState,
    backfill::{missing_ranges, repair_page, Series},
    mark_history, static_data,
};
use axum::{
    extract::State,
    http::StatusCode,
    routing::{get, post},
    Json, Router,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use server_core::{store, types::CandleSource};
use std::{sync::Mutex, time::Duration};
use tokio::sync::oneshot;

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Request {
    inst: String,
    start: i64,
    end: i64,
}

fn validate_inst(inst: &str) -> Result<(), &'static str> {
    let pair = inst.strip_suffix("-SWAP").unwrap_or(inst);
    let mut parts = pair.split('-');
    if inst.len() > 64
        || parts.clone().count() != 2
        || !parts.all(|s| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        })
    {
        return Err("请输入现货或永续品种，例如 BTC-USDT 或 BTC-USDT-SWAP");
    }
    Ok(())
}
impl Request {
    fn validate(&self, now: i64) -> Result<(), &'static str> {
        validate_inst(&self.inst)?;
        if self.start < 1483228800
            || self.end > now
            || self.start >= self.end
            || self.start % 60 != 0
            || self.end % 60 != 0
        {
            return Err("请选择 2017 年起、已结束的完整分钟区间");
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct Batch {
    insts: Vec<String>,
    start: i64,
    end: i64,
    #[serde(default)]
    repair: bool,
}

impl Batch {
    fn requests(self, now: i64) -> Result<Vec<Request>, Failure> {
        if self.insts.is_empty() || self.insts.len() > 50 {
            return Err(invalid("每批请选择 1 至 50 个品种"));
        }
        let mut seen = std::collections::HashSet::new();
        self.insts
            .into_iter()
            .filter(|id| seen.insert(id.clone()))
            .map(|inst| {
                let req = Request {
                    inst,
                    start: self.start,
                    end: self.end,
                };
                req.validate(now).map_err(invalid)?;
                Ok(req)
            })
            .collect()
    }
}

#[derive(Clone, Debug, Serialize)]
struct Item {
    inst: String,
    state: &'static str,
    written: i64,
    message: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Progress {
    id: i64,
    items: Vec<Item>,
    repair: bool,
    #[serde(flatten)]
    request: Request,
    state: &'static str,
    stage: &'static str,
    covered: i64,
    total: i64,
    written: i64,
    message: String,
}

struct Job {
    progress: Progress,
    stop: Option<oneshot::Sender<()>>,
}

#[derive(Default)]
pub struct Downloads(Mutex<Option<Job>>);

impl Downloads {
    pub fn snapshot(&self) -> Option<Progress> {
        self.0
            .lock()
            .unwrap()
            .as_ref()
            .map(|job| job.progress.clone())
    }

    fn update(&self, f: impl FnOnce(&mut Progress)) {
        if let Some(job) = self.0.lock().unwrap().as_mut() {
            f(&mut job.progress);
        }
    }

    pub fn involves(&self, inst: &str) -> bool {
        self.0.lock().unwrap().as_ref().is_some_and(|job| {
            matches!(job.progress.state, "running" | "cancelling")
                && job.progress.items.iter().any(|i| i.inst == inst)
        })
    }

    fn begin(
        &self,
        requests: &[Request],
        repair: bool,
    ) -> Result<(Progress, oneshot::Receiver<()>), Failure> {
        let mut slot = self.0.lock().unwrap();
        if slot
            .as_ref()
            .is_some_and(|j| matches!(j.progress.state, "running" | "cancelling"))
        {
            return Err(conflict("已有下载任务，请等待完成或先取消"));
        }
        let (stop, rx) = oneshot::channel();
        let id = Utc::now()
            .timestamp_millis()
            .max(slot.as_ref().map_or(1, |j| j.progress.id + 1));
        let request = requests[0].clone();
        let progress = Progress {
            id,
            repair,
            items: requests
                .iter()
                .enumerate()
                .map(|(i, r)| Item {
                    inst: r.inst.clone(),
                    state: if i == 0 { "running" } else { "queued" },
                    written: 0,
                    message: String::new(),
                })
                .collect(),
            total: (request.end - request.start) / 60,
            request,
            state: "running",
            stage: "核对品种",
            covered: 0,
            written: 0,
            message: String::new(),
        };
        *slot = Some(Job {
            progress: progress.clone(),
            stop: Some(stop),
        });
        Ok((progress, rx))
    }

    fn cancel(&self, id: i64) -> Result<Json<Progress>, Failure> {
        let mut slot = self.0.lock().unwrap();
        let job = slot
            .as_mut()
            .filter(|j| j.progress.id == id && j.progress.state == "running")
            .ok_or_else(|| conflict("任务已结束或已变更，请刷新后重试"))?;
        job.progress.state = "cancelling";
        if let Some(stop) = job.stop.take() {
            let _ = stop.send(());
        }
        Ok(Json(job.progress.clone()))
    }
}

type Failure = (StatusCode, Json<serde_json::Value>);
fn invalid(message: &str) -> Failure {
    (
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({"error":message})),
    )
}
fn database_error(error: sqlx::Error) -> Failure {
    tracing::warn!(%error,"数据管理查询失败");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(serde_json::json!({"error":"读取本地数据失败"})),
    )
}

fn conflict(message: &str) -> Failure {
    (
        StatusCode::CONFLICT,
        Json(serde_json::json!({"error":message})),
    )
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/history/ranges", get(ranges))
        .route("/api/history/download", post(start))
        .route("/api/history/cancel", post(cancel))
        .route("/api/history/batch", post(batch))
        .route("/api/history/gaps", post(gaps))
        .route("/api/collection", post(collection))
}

// Only scan the timeline on demand. A recent temporary quote must not extend an old download.
#[derive(Serialize)]
struct Interval {
    inst: String,
    start: i64,
    end: i64,
}

async fn ranges(State(st): State<AppState>) -> Result<Json<Vec<Interval>>, Failure> {
    let rows: Vec<(String,i64,i64)> = sqlx::query_as(
        "WITH minutes AS (
            SELECT inst_id,ts, ts - row_number() OVER (PARTITION BY inst_id ORDER BY ts) * interval '1 minute' AS grp
            FROM market.backtest_candle_1m
        )
        SELECT inst_id, extract(epoch FROM min(ts))::bigint, extract(epoch FROM max(ts))::bigint + 60
        FROM minutes GROUP BY inst_id,grp ORDER BY max(ts) DESC,inst_id LIMIT 201")
        .fetch_all(&st.pool).await.map_err(database_error)?;
    Ok(Json(
        rows.into_iter()
            .map(|(inst, start, end)| Interval { inst, start, end })
            .collect(),
    ))
}

#[derive(Deserialize)]
struct Cancellation {
    id: i64,
}

async fn cancel(
    State(st): State<AppState>,
    Json(body): Json<Cancellation>,
) -> Result<Json<Progress>, Failure> {
    st.link.downloads.cancel(body.id)
}

#[derive(Deserialize)]
struct Selection {
    inst: String,
    enabled: bool,
}

async fn collection(
    State(st): State<AppState>,
    Json(change): Json<Selection>,
) -> Result<Json<crate::startup::Phases>, Failure> {
    let Selection { inst, enabled } = change;
    validate_inst(&inst).map_err(invalid)?;
    let tx = st
        .link
        .collection
        .as_ref()
        .ok_or_else(|| conflict("持续采集服务不可用"))?;
    if enabled && !st.hub.is_collected(&inst) {
        if !st.hub.ensure_catalog().await {
            return Err(conflict("品种目录不可用，请检查网络"));
        }
        let item = st
            .hub
            .instrument(&inst)
            .await
            .ok_or_else(|| invalid("未找到交易品种"))?;
        if item.trade_status != "live" {
            return Err(invalid("只能添加交易中的品种"));
        }
        store::upsert_instruments(&st.pool, &[item])
            .await
            .map_err(|e| {
                tracing::warn!(%e,"写入采集品种失败");
                conflict("无法保存产品信息")
            })?;
    }
    let (reply, rx) = oneshot::channel();
    tx.send(crate::startup::Change {
        inst,
        enabled,
        reply,
    })
    .await
    .map_err(|_| conflict("采集服务已停止"))?;
    rx.await
        .map_err(|_| conflict("采集服务已停止"))?
        .map(Json)
        .map_err(|e| conflict(&e))
}

#[derive(Serialize)]
struct GapSummary {
    inst: String,
    series: &'static str,
    missing: i64,
    count: usize,
    ranges: Vec<(i64, i64)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    listed_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    verified: Option<bool>,
}

// 上市所在的一分钟可以有真实成交。优先使用最新目录，离线时读取本地产品表。
async fn effective_start(
    st: &AppState,
    inst: &str,
    start: DateTime<Utc>,
) -> Result<DateTime<Utc>, sqlx::Error> {
    let listing = match st
        .hub
        .instrument(inst)
        .await
        .and_then(|item| item.listed_at)
    {
        Some(t) => Some(t),
        None => sqlx::query_scalar::<_, Option<DateTime<Utc>>>(
            "SELECT listed_at FROM market.instrument WHERE inst_id=$1",
        )
        .bind(inst)
        .fetch_optional(&st.pool)
        .await?
        .flatten(),
    };
    Ok(listing
        .and_then(|t| DateTime::from_timestamp(t.timestamp().div_euclid(60) * 60, 0))
        .map_or(start, |t| t.max(start)))
}

async fn funding_gaps(
    st: &AppState,
    inst: &str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Result<(bool, Vec<i64>), sqlx::Error> {
    let windows = static_data::funding_windows(&st.pool, inst, start, end).await?;
    Ok(static_data::funding_coverage(
        &windows,
        start.timestamp_millis(),
        end.timestamp_millis(),
    ))
}

fn trade_series(st: &AppState, inst: &str) -> Series {
    if st.hub.has_collected(inst) {
        Series::Trades
    } else {
        Series::DownloadedTrades
    }
}

async fn gaps(
    State(st): State<AppState>,
    Json(batch): Json<Batch>,
) -> Result<Json<Vec<GapSummary>>, Failure> {
    let requests = batch.requests(Utc::now().timestamp())?;
    let mut result = Vec::new();
    for req in requests {
        let start = DateTime::from_timestamp(req.start, 0).unwrap();
        let end = DateTime::from_timestamp(req.end, 0).unwrap();
        let start = effective_start(&st, &req.inst, start)
            .await
            .map_err(database_error)?;
        let listed_at = (start.timestamp() > req.start).then_some(start.timestamp());
        if start >= end {
            result.push(GapSummary {
                inst: req.inst,
                series: "before_listing",
                missing: 0,
                count: 0,
                ranges: vec![],
                listed_at,
                verified: None,
            });
            continue;
        }
        for series in [trade_series(&st, &req.inst), Series::Marks] {
            if series == Series::Marks && !req.inst.ends_with("-SWAP") {
                continue;
            }
            let list = missing_ranges(&st.pool, &req.inst, start, end, series)
                .await
                .map_err(|e| {
                    tracing::warn!(%e,"读取分钟缺口失败");
                    conflict("无法检查本地分钟数据")
                })?;
            result.push(GapSummary {
                inst: req.inst.clone(),
                series: if series == Series::Marks {
                    "marks"
                } else {
                    "trades"
                },
                missing: list.iter().map(|(a, b)| (*b - *a).num_minutes()).sum(),
                count: list.len(),
                listed_at: if series == Series::Marks {
                    None
                } else {
                    listed_at
                },
                verified: None,
                ranges: list
                    .into_iter()
                    .take(20)
                    .map(|(a, b)| (a.timestamp(), b.timestamp()))
                    .collect(),
            });
        }
        if req.inst.ends_with("-SWAP") {
            let (verified, missing) = funding_gaps(&st, &req.inst, start, end)
                .await
                .map_err(database_error)?;
            result.push(GapSummary {
                inst: req.inst,
                series: "funding",
                missing: missing.len() as i64,
                count: missing.len(),
                ranges: missing
                    .into_iter()
                    .take(20)
                    .map(|t| (t / 1000, t / 1000))
                    .collect(),
                listed_at: None,
                verified: Some(verified),
            });
        }
    }
    Ok(Json(result))
}

async fn start(
    State(st): State<AppState>,
    Json(req): Json<Request>,
) -> Result<Json<Progress>, Failure> {
    req.validate(Utc::now().timestamp()).map_err(invalid)?;
    if let Some(reason) = st.link.history.unavailable(&req.inst) {
        return Err(conflict(&reason));
    }
    enqueue(st, vec![req], false).await
}

async fn batch(
    State(st): State<AppState>,
    Json(batch): Json<Batch>,
) -> Result<Json<Progress>, Failure> {
    let repair = batch.repair;
    enqueue(st, batch.requests(Utc::now().timestamp())?, repair).await
}

async fn enqueue(
    st: AppState,
    requests: Vec<Request>,
    repair: bool,
) -> Result<Json<Progress>, Failure> {
    let (progress, mut stop) = {
        let _lock = st.link.data_changes.lock().await;
        st.link.downloads.begin(&requests, repair)?
    };
    tokio::spawn(async move {
        for (index, req) in requests.iter().enumerate() {
            let result = tokio::select! {
                biased;
                _ = &mut stop => None,
                result = run(&st,req,repair) => Some(result),
            };
            st.hub.invalidate_history(&req.inst).await;
            let mut finished = false;
            st.link.downloads.update(|p| {
                let item = &mut p.items[index];
                item.written = p.written;
                let (state, message) = match result {
                    None => ("cancelled", "已保留已写入的数据".to_owned()),
                    Some(Ok(message)) => ("done", message),
                    Some(Err(error)) => {
                        tracing::warn!(inst=%req.inst,%error,"历史任务未完成");
                        ("failed", error.to_string())
                    }
                };
                item.state = state;
                item.message = message.clone();
                let cancel = p.state == "cancelling" || state == "cancelled";
                if !cancel {
                    if let Some(next) = requests.get(index + 1) {
                        p.items[index + 1].state = "running";
                        p.request = next.clone();
                        p.stage = "核对品种";
                        p.covered = 0;
                        p.written = 0;
                        return;
                    }
                }
                finished = true;
                for other in &mut p.items {
                    if other.state == "queued" {
                        other.state = "cancelled";
                    }
                }
                let done = p.items.iter().filter(|i| i.state == "done").count();
                p.state = if done == p.items.len() {
                    "done"
                } else if cancel {
                    "cancelled"
                } else {
                    "failed"
                };
                p.message = if p.items.len() == 1 {
                    message
                } else {
                    format!("已完成 {done} / {} 个品种", p.items.len())
                };
            });
            if finished {
                break;
            }
        }
    });
    Ok(Json(progress))
}

async fn run(st: &AppState, req: &Request, repair: bool) -> anyhow::Result<String> {
    if let Some(reason) = st.link.history.unavailable(&req.inst) {
        anyhow::bail!("{reason}");
    }
    let inst = &req.inst;
    let start = DateTime::from_timestamp(req.start, 0).unwrap();
    let end = DateTime::from_timestamp(req.end, 0).unwrap();
    let tracked = st.hub.is_collected(inst);
    if !tracked {
        anyhow::ensure!(
            st.hub.ensure_catalog().await,
            "无法加载 OKX 品种目录，请检查网络"
        );
        let item = st
            .hub
            .instrument(inst)
            .await
            .ok_or_else(|| anyhow::anyhow!("OKX 找不到该现货或永续品种"))?;
        store::upsert_instruments(&st.pool, &[item]).await?;
    }
    let start = effective_start(st, inst, start).await?;
    anyhow::ensure!(start < end, "所选日期早于品种上市时间，请调整日期");
    st.link
        .downloads
        .update(|p| p.total = (end - start).num_minutes());
    let trades = trade_series(st, inst);
    let trade_result = fill(st, inst, start, end, trades).await;
    // 即使交易所只返回部分分钟，也要按实际覆盖情况关闭已经修好的缺口。
    crate::backfill::close_repaired(&st.pool, inst, start, end, trades).await?;
    if !inst.ends_with("-SWAP") {
        trade_result?;
        return Ok("成交 K 线已核验".into());
    }
    let mark_result = fill(st, inst, start, end, Series::Marks).await;
    trade_result?;
    mark_result?;
    let rest = &st.hub.rest;
    st.link.downloads.update(|p| p.stage = "核对资金费率");
    let (mut verified, mut missing) = funding_gaps(st, inst, start, end).await?;
    if !verified || !missing.is_empty() {
        static_data::sync_funding_range(rest, &st.pool, inst, start, end).await?;
        (verified, missing) = funding_gaps(st, inst, start, end).await?;
    }
    if !repair {
        st.link.downloads.update(|p| p.stage = "保证金阶梯");
        static_data::sync_tiers(rest, &st.pool, inst).await?;
    }
    anyhow::ensure!(
        missing.is_empty(),
        "仍缺 {} 条资金费率，请检查交易所可用历史",
        missing.len()
    );
    anyhow::ensure!(
        verified,
        "分钟线已保存，资金费率覆盖尚未核实，请检查交易所可用历史或缩短区间"
    );
    Ok("成交、标记价格与资金费率已核验".into())
}

async fn fill(
    st: &AppState,
    inst: &str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    series: Series,
) -> anyhow::Result<()> {
    let marks = series == Series::Marks;
    let stage = if marks {
        "标记价格"
    } else {
        "成交 K 线"
    };
    let gaps = missing_ranges(&st.pool, inst, start, end, series).await?;
    let missing = |ranges: &[(DateTime<Utc>, DateTime<Utc>)]| -> i64 {
        ranges.iter().map(|(a, b)| (*b - *a).num_minutes()).sum()
    };
    st.link.downloads.update(|p| {
        p.stage = stage;
        p.covered = p.total - missing(&gaps);
    });
    for (from, until) in gaps {
        let mut cursor = until.timestamp_millis();
        while cursor > from.timestamp_millis() {
            let mut retries = 0;
            let batch = loop {
                let result = if marks {
                    st.hub.rest.history_mark_candles(inst, cursor).await
                } else {
                    st.hub
                        .rest
                        .history_candles(inst, "1m", Some(cursor), 100)
                        .await
                };
                match result {
                    Ok(batch) => break batch,
                    Err(error) if retries < 3 => {
                        tracing::warn!(%inst,%error,"历史请求重试");
                        tokio::time::sleep(Duration::from_secs(1 << retries)).await;
                        retries += 1;
                    }
                    Err(error) => {
                        tracing::warn!(%inst,%error,"历史请求失败");
                        anyhow::bail!("{stage}请求失败，请检查网络或稍后重试");
                    }
                }
            };
            if batch.is_empty() {
                break;
            }
            let (next, mut rows) = repair_page(batch, from, until, cursor)?;
            anyhow::ensure!(
                rows.iter().all(|c| c.inst_id == inst
                    && c.ts.timestamp() % 60 == 0
                    && c.ts.timestamp_subsec_nanos() == 0),
                "交易所返回了不匹配的品种或分钟时间"
            );
            rows.sort_by_key(|c| c.ts);
            rows.dedup_by_key(|c| c.ts);
            if marks {
                mark_history::store_marks(&st.pool, &rows.iter().collect::<Vec<_>>()).await?;
            } else if !rows.is_empty() {
                for c in &mut rows {
                    c.source = CandleSource::Download;
                }
                store::upsert_candles(&st.pool, &rows).await?;
                if !st.hub.is_collected(inst) {
                    st.hub.record_download(inst).await;
                }
            }
            st.link.downloads.update(|p| {
                p.written += rows.len() as i64;
                p.covered += rows.len() as i64;
            });
            cursor = next;
        }
    }
    let left = missing(&missing_ranges(&st.pool, inst, start, end, series).await?);
    st.link.downloads.update(|p| p.covered = p.total - left);
    anyhow::ensure!(
        left == 0,
        "{stage}仍缺 {left} 根，请核对上市时间和交易所可用历史"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{api::history_tests::offline_state, hub::Hub};
    use axum::extract::Query;
    use server_core::{db, okx::OkxRest};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    fn request() -> Request {
        Request {
            inst: "ETH-USDT".into(),
            start: 1711929600,
            end: 1711929900,
        }
    }

    #[test]
    fn validates_bounds_and_instrument_before_starting() {
        let req = request();
        assert!(req.validate(req.end).is_ok());
        assert!(req.validate(req.end - 1).is_err());
        for inst in ["ETH", "ETH--SWAP", "BTC-USDT-OTHER", "../USD", "BTC /USDT"] {
            assert!(Request {
                inst: inst.into(),
                ..request()
            }
            .validate(req.end)
            .is_err());
        }
        for start in [req.end, req.end + 60, req.start + 1, 0, i64::MIN] {
            assert!(Request { start, ..request() }.validate(req.end).is_err());
        }
    }

    #[test]
    fn batch_validates_before_queueing_and_deduplicates_in_order() {
        let req = request();
        let build = |insts: Vec<&str>| {
            Batch {
                insts: insts.into_iter().map(String::from).collect(),
                start: req.start,
                end: req.end,
                repair: true,
            }
            .requests(req.end)
        };
        for bad in [vec![], vec!["BTC-USDT"; 51], vec!["BTC-USDT", "wrong"]] {
            assert!(build(bad).is_err());
        }
        let items = build(vec!["ETH-USDT", "BTC-USDT", "ETH-USDT"]).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].inst, "ETH-USDT");
        let jobs = Downloads::default();
        let (progress, _) = jobs.begin(&items, true).unwrap();
        assert!(jobs.involves("BTC-USDT"));
        assert!(progress.repair);
        assert_eq!(progress.items[1].state, "queued");
    }

    #[tokio::test]
    #[ignore = "requires BTCQ_TEST_DATABASE_URL; creates a disposable database"]
    async fn database_integration_management_gaps_and_stopped_history() {
        let db = db::test_support::TestDatabase::create().await;
        db::ensure_ready(&db.pool).await.unwrap();
        let mut st = offline_state();
        st.pool = db.pool.clone();
        let req = request();
        let inst = "ETH-USDT-SWAP";
        sqlx::raw_sql("INSERT INTO market.instrument(inst_id,inst_type,base_ccy,quote_ccy,lot_sz,min_sz,tick_sz)
            VALUES ('ETH-USDT-SWAP','SWAP','ETH','USDT',1,1,1);
            INSERT INTO market.candle_1m(inst_id,ts,open,high,low,close,vol,is_closed,source)
            VALUES ('ETH-USDT-SWAP',to_timestamp(1711929600),1,1,1,1,1,true,'ws'),
                   ('ETH-USDT-SWAP',to_timestamp(1711929660),1,1,1,1,1,true,'download'),
                   ('ETH-USDT-SWAP',to_timestamp(1711929720),1,1,1,1,1,false,'download'),
                   ('ETH-USDT-SWAP',to_timestamp(1711929780),1,1,1,1,1,true,'download');
            INSERT INTO market.mark_candle_1m(inst_id,ts,open,high,low,close,is_closed)
            VALUES ('ETH-USDT-SWAP',to_timestamp(1711929720),1,1,1,1,true);
            INSERT INTO market.data_gap(inst_id,timeframe,gap_start,gap_end,kind)
            VALUES ('ETH-USDT-SWAP','1m',to_timestamp(1711929660),to_timestamp(1711929780),'missing');
            UPDATE market.candle_1m SET ingested_at=to_timestamp(1711929660) WHERE source='ws';
            INSERT INTO market.collection_preference VALUES ('ETH-USDT-SWAP',false,now()),('SOL-USDT',true,NULL);")
            .execute(&db.pool).await.unwrap();
        let mut active = vec![inst.to_owned(), "BTC-USDT".to_owned()];
        let stopped = crate::startup::restore(&db.pool, &mut active)
            .await
            .unwrap();
        assert_eq!(active, ["BTC-USDT", "SOL-USDT"]);
        assert_eq!(stopped, [inst]);
        st.hub.restore_stopped(stopped);
        assert!(!st.hub.is_collected(inst));
        assert!(st.hub.has_collected(inst));
        let scan = || {
            gaps(
                State(st.clone()),
                Json(Batch {
                    insts: vec![inst.to_owned()],
                    start: req.start,
                    end: req.end,
                    repair: false,
                }),
            )
        };
        let Json(rows) = scan().await.unwrap();
        assert_eq!((rows[0].missing, rows[0].count), (3, 3));
        assert_eq!(
            rows[0].ranges,
            [
                (1711929600, 1711929660),
                (1711929720, 1711929780),
                (1711929840, 1711929900)
            ]
        );
        assert_eq!(
            (rows[1].series, rows[1].missing, rows[1].count),
            ("marks", 4, 2)
        );
        let close = || {
            crate::backfill::close_repaired(
                &db.pool,
                inst,
                DateTime::from_timestamp(req.start, 0).unwrap(),
                DateTime::from_timestamp(req.end, 0).unwrap(),
                Series::Trades,
            )
        };
        assert_eq!(close().await.unwrap(), 0);
        sqlx::query("UPDATE market.candle_1m SET is_closed=true WHERE NOT is_closed")
            .execute(&db.pool)
            .await
            .unwrap();
        assert_eq!(close().await.unwrap(), 1);
        assert_eq!(scan().await.unwrap().0[0].missing, 2);
        // 旧版临时 WS 即使在加入采集后也不能出现在 Python/HTTP 的回测视图。
        let eligible = || {
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM market.backtest_candle_1m")
                .fetch_one(&db.pool)
        };
        assert_eq!(eligible().await.unwrap(), 3);
        sqlx::query("UPDATE market.instrument SET listed_at=to_timestamp(1711929672)")
            .execute(&db.pool)
            .await
            .unwrap();
        let Json(rows) = scan().await.unwrap();
        assert_eq!(rows[0].listed_at, Some(1711929660));
        assert_eq!(rows[0].missing, 1);
        assert_eq!(rows[1].missing, 3);
        assert_eq!(rows[2].verified, Some(false));
        sqlx::query("UPDATE market.instrument SET listed_at=to_timestamp(1711929900)")
            .execute(&db.pool)
            .await
            .unwrap();
        let Json(before) = scan().await.unwrap();
        assert_eq!(before.len(), 1);
        assert_eq!(before[0].series, "before_listing");
        assert_eq!(before[0].missing, 0);
        db.close().await;
    }

    #[tokio::test]
    #[ignore = "requires BTCQ_TEST_DATABASE_URL; creates a disposable database"]
    async fn database_integration_funding_windows_do_not_assume_intervals() {
        use server_core::types::FundingRecord;
        let db = db::test_support::TestDatabase::create().await;
        db::ensure_ready(&db.pool).await.unwrap();
        let mut st = offline_state();
        st.pool = db.pool.clone();
        let inst = "ETH-USDT-SWAP";
        let at = |n: i64| DateTime::from_timestamp(1711929600 + n * 60, 0).unwrap();
        let row = |n| FundingRecord {
            inst_id: inst.to_owned(),
            funding_ts: at(n),
            funding_rate: Default::default(),
            realized_rate: None,
        };
        let check = |a, b| funding_gaps(&st, inst, at(a), at(b));
        store::upsert_funding(&db.pool, &[row(2)]).await.unwrap();
        assert!(
            !check(0, 15).await.unwrap().0,
            "legacy data has no pagination evidence"
        );
        store::upsert_funding_page(&db.pool, &[row(7), row(11)], at(15))
            .await
            .unwrap();
        store::upsert_funding_page(&db.pool, &[row(-2), row(2)], at(7))
            .await
            .unwrap();
        assert_eq!(check(0, 15).await.unwrap(), (true, vec![]));
        assert_eq!(check(3, 7).await.unwrap(), (true, vec![]));
        assert_eq!(check(0, 16).await.unwrap(), (false, vec![]));
        assert!(
            store::upsert_funding_page(&db.pool, &[row(7), row(7)], at(12))
                .await
                .is_err()
        );
        sqlx::query("DELETE FROM market.funding_rate WHERE funding_ts=$1")
            .bind(at(7))
            .execute(&db.pool)
            .await
            .unwrap();
        assert_eq!(
            check(0, 15).await.unwrap(),
            (true, vec![at(7).timestamp_millis()])
        );
        assert_eq!(check(3, 7).await.unwrap(), (true, vec![]));
        store::upsert_funding_page(&db.pool, &[row(7)], at(8))
            .await
            .unwrap();
        assert_eq!(check(0, 15).await.unwrap(), (true, vec![]));
        db.close().await;
    }

    #[tokio::test]
    async fn no_parallel_download_or_stale_cancellation() {
        let jobs = Downloads::default();
        let (p, rx) = jobs.begin(&[request()], false).unwrap();
        assert!(jobs.begin(&[request()], false).is_err());
        assert!(jobs.cancel(p.id + 1).is_err());
        let _ = jobs.cancel(p.id).unwrap();
        rx.await.unwrap();
        assert!(jobs.begin(&[request()], false).is_err());
        jobs.update(|p| p.state = "cancelled");
        let (next, _) = jobs.begin(&[request()], false).unwrap();
        assert_ne!(next.id, p.id);
        assert!(jobs.cancel(p.id).is_err());
    }

    #[tokio::test]
    #[ignore = "requires BTCQ_TEST_DATABASE_URL; creates a disposable database"]
    async fn database_integration_download_ranges_resume_and_restart() {
        let database = db::test_support::TestDatabase::create().await;
        db::ensure_ready(&database.pool).await.unwrap();
        let req = request();
        sqlx::raw_sql("INSERT INTO market.instrument(inst_id,inst_type,base_ccy,quote_ccy,lot_sz,min_sz,tick_sz)
            VALUES ('ETH-USDT','SPOT','ETH','USDT',1,1,1);
            INSERT INTO market.candle_1m(inst_id,ts,open,high,low,close,vol,is_closed,source)
            VALUES ('ETH-USDT',to_timestamp(1711929660),1,1,1,1,1,true,'download'),
                   ('ETH-USDT',to_timestamp(1711929900),1,1,1,1,1,true,'ws');")
            .execute(&database.pool).await.unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let router = Router::new().route(
            "/api/v5/market/history-candles",
            get(
                move |Query(q): Query<std::collections::HashMap<String, String>>| {
                    let call = count.fetch_add(1, Ordering::Relaxed);
                    async move {
                        let end: i64 = q["after"].parse().unwrap();
                        let rows: Vec<_> = (1..=3)
                            .map(|n| {
                                let ts = end - n * 60000;
                                let closed = if call == 1 && n == 2 { "0" } else { "1" };
                                serde_json::json!([
                                    ts.to_string(),
                                    "1",
                                    "2",
                                    "1",
                                    "2",
                                    "3",
                                    "1",
                                    "2",
                                    closed
                                ])
                            })
                            .collect();
                        Json(serde_json::json!({"code":"0","data":rows}))
                    }
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let rest =
            Arc::new(OkxRest::new(format!("http://{}", listener.local_addr().unwrap())).unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let mut state = offline_state();
        state.pool = database.pool.clone();
        let hub = || {
            let (tx, _) = tokio::sync::mpsc::unbounded_channel();
            Arc::new(Hub::new(database.pool.clone(), rest.clone(), tx, vec![]))
        };
        state.hub = hub();
        let (progress, _) = state
            .link
            .downloads
            .begin(std::slice::from_ref(&req), false)
            .unwrap();
        let start = DateTime::from_timestamp(req.start, 0).unwrap();
        let end = DateTime::from_timestamp(req.end, 0).unwrap();
        let run = || fill(&state, &req.inst, start, end, Series::DownloadedTrades);
        assert!(
            run().await.is_err(),
            "open minutes must not be reported complete"
        );
        let Json(parts) = ranges(State(state.clone())).await.unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(
            parts[0].end, req.end,
            "temporary quote must not extend the range"
        );
        assert_eq!(progress.total, 5);
        run().await.unwrap();
        let requests = calls.load(Ordering::Relaxed);
        assert_eq!(requests, 3);
        run().await.unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), requests);
        let Json(parts) = ranges(State(state.clone())).await.unwrap();
        assert_eq!(parts.len(), 1);
        assert_eq!((parts[0].start, parts[0].end), (req.start, req.end));
        let original: i64 = sqlx::query_scalar(
            "SELECT close::bigint FROM market.saved_candle_1m WHERE ts=to_timestamp(1711929660)",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(original, 1);
        let restored = hub();
        restored.restore_downloads().await.unwrap();
        assert!(restored.downloaded(&req.inst).await);
        assert!(!restored.is_collected(&req.inst));
        server.abort();
        database.close().await;
    }
}
