//! 历史回补 + 缺口检测
//!
//! 策略：
//!   1. 从"现在"往前翻页（`after` 参数表示"只要更早的"）
//!   2. 每页 100 根（OKX history-candles 上限），逐页 upsert
//!   3. 全量排序后扫描时间连续性，缺口写进 `market.data_gap`
//!
//! **不要用"有没有收到 WS 消息"来判断缺口**：OKX 的 K 线推送是成交驱动的，
//! 无成交的分钟根本不会推（BTC 主力合约很少出现，但换品种就会）。

use std::collections::HashMap;

use chrono::{DateTime, Duration as ChronoDuration, Timelike, Utc};
use serde::Serialize;
use sqlx::PgPool;
use tracing::{info, warn};

use server_core::db;
use server_core::error::{AppError, Result};
use server_core::okx::OkxRest;
use server_core::store;
use server_core::types::Candle;

const PAGE: u32 = 100;
const UPSERT_CHUNK: usize = 500;
const BAR_SECS: i64 = 60;

#[derive(Debug, Serialize)]
pub struct RepairStats {
    pub inst: String,
    pub start: Option<DateTime<Utc>>,
    pub end: DateTime<Utc>,
    pub missing_before: i64,
    pub rows_written: u64,
    pub requests: usize,
    pub remaining: i64,
    pub repaired_records: u64,
}

/// 从真实闭合分钟序列扫描，而不是依赖可能漏记的 data_gap 或最近一次下载。
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Series {
    Trades,
    DownloadedTrades,
    Marks,
}

pub(crate) async fn missing_ranges(
    pool: &PgPool,
    inst: &str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    series: Series,
) -> Result<Vec<(DateTime<Utc>, DateTime<Utc>)>> {
    let source = match series {
        Series::Trades | Series::DownloadedTrades => "market.saved_candle_1m",
        Series::Marks => "market.mark_candle_1m",
    };
    let filter = if series == Series::DownloadedTrades {
        " AND source='download'"
    } else {
        ""
    };
    Ok(sqlx::query_as(&format!(
        "WITH ordered AS (
           SELECT ts, lag(ts, 1, $2::timestamptz - interval '1 minute') OVER (ORDER BY ts) AS prev
           FROM (
             SELECT ts FROM {source}
              WHERE inst_id=$1 AND ts >= $2 AND ts < $3 AND is_closed{filter}
             UNION ALL SELECT $3::timestamptz
           ) closed_and_end
         ) SELECT prev + interval '1 minute', ts FROM ordered
            WHERE ts > prev + interval '1 minute' ORDER BY ts",
    ))
    .bind(inst)
    .bind(start)
    .bind(end)
    .fetch_all(pool)
    .await?)
}

pub(crate) fn repair_page(
    batch: Vec<Candle>,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    cursor: i64,
) -> Result<(i64, Vec<Candle>)> {
    let oldest = batch
        .iter()
        .map(|c| c.ts.timestamp_millis())
        .min()
        .ok_or_else(|| AppError::Config("缺口尚未补齐，但交易所返回空页".into()))?;
    if oldest >= cursor || batch.iter().any(|c| c.ts.timestamp_millis() >= cursor) {
        return Err(AppError::Config("历史修复分页游标未严格向前推进".into()));
    }
    let rows = batch
        .into_iter()
        .filter(|c| c.is_closed && c.ts >= start && c.ts < end)
        .collect();
    Ok((oldest, rows))
}

/// 定向补全库内缺失/过期未收盘分钟，并补到启动前最近的稳定闭合分钟。
/// 每页落库，失败返回错误且保留已完成部分；绝不插值、强改 confirm 或虚报修复。
pub async fn repair_gaps(
    rest: &OkxRest,
    pool: &PgPool,
    inst: &str,
    automatic: bool,
) -> Result<RepairStats> {
    // 事务只持有维护锁；逐页写入独立提交，进程中断仍能续补。
    let mut maintenance = pool.begin().await?;
    let locked: bool = sqlx::query_scalar(
        "SELECT pg_try_advisory_xact_lock(hashtext('btcq_history_repair'), hashtext($1))",
    )
    .bind(inst)
    .fetch_one(&mut *maintenance)
    .await?;
    if !locked {
        return Err(AppError::Config(format!("{inst} 已有历史修复任务运行")));
    }
    let end = Utc::now()
        .with_second(0)
        .and_then(|t| t.with_nanosecond(0))
        .unwrap()
        - ChronoDuration::minutes(1);
    let (start, aligned): (Option<DateTime<Utc>>, bool) = sqlx::query_as(
        "SELECT min(ts), coalesce(bool_and(extract(epoch FROM ts)::bigint % 60 = 0), true)
         FROM market.saved_candle_1m WHERE inst_id=$1 AND ts < $2 AND (NOT $3 OR source <> 'download')",
    )
    .bind(inst)
    .bind(end)
    .bind(automatic)
    .fetch_one(pool)
    .await?;
    if !aligned {
        return Err(AppError::Config(format!(
            "{inst} 库内有未对齐分钟的时间戳，停止自动修复"
        )));
    }
    let mut stats = RepairStats {
        inst: inst.into(),
        start,
        end,
        missing_before: 0,
        rows_written: 0,
        requests: 0,
        remaining: 0,
        repaired_records: 0,
    };
    let Some(start) = start else {
        return Ok(stats);
    };
    let gaps = missing_ranges(pool, inst, start, end, Series::Trades).await?;
    stats.missing_before = gaps.iter().map(|(a, b)| (*b - *a).num_minutes()).sum();
    for (gap_start, gap_end) in gaps {
        let missing = (gap_end - gap_start).num_minutes();
        store::record_gap(
            pool,
            inst,
            "1m",
            gap_start,
            gap_end,
            missing as i32,
            "missing",
        )
        .await?;
        info!(%inst, %gap_start, %gap_end, missing, "开始定向修复历史缺口");
        let mut cursor = gap_end.timestamp_millis();
        while cursor > gap_start.timestamp_millis() {
            // 使用现有客户端的逐端点限频；瞬时网络故障最多重试三次。
            let mut attempts = 0;
            let batch = loop {
                stats.requests += 1;
                match rest.history_candles(inst, "1m", Some(cursor), PAGE).await {
                    Ok(batch) => break batch,
                    Err(error) if attempts < 3 => {
                        warn!(%inst, %error, attempts, "缺口请求失败，稍后重试");
                        tokio::time::sleep(std::time::Duration::from_secs(1 << attempts)).await;
                        attempts += 1;
                    }
                    Err(error) => return Err(error),
                }
            };
            let (next, rows) = repair_page(batch, gap_start, gap_end, cursor)?;
            stats.rows_written += store::upsert_candles(pool, &rows).await?;
            cursor = next;
        }
        info!(%inst, %gap_start, %gap_end, written=stats.rows_written, "缺口下载已落库");
    }
    stats.remaining = missing_ranges(pool, inst, start, end, Series::Trades)
        .await?
        .iter()
        .map(|(a, b)| (*b - *a).num_minutes())
        .sum();
    stats.repaired_records = close_repaired(pool, inst, start, end, Series::Trades).await?;
    info!(?stats, "历史缺口复核完成");
    if stats.remaining != 0 {
        return Err(AppError::Config(format!(
            "{inst} 修复后仍缺 {} 根完整分钟",
            stats.remaining
        )));
    }
    maintenance.commit().await?;
    Ok(stats)
}

pub(crate) async fn close_repaired(
    pool: &PgPool,
    inst: &str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    series: Series,
) -> Result<u64> {
    // 逐条验证原登记区间已被真实闭合分钟完全覆盖，再关闭登记。
    let count = sqlx::query(
        "UPDATE market.data_gap g SET repaired_at=now(), repaired_by='okx_history_repair'
         WHERE g.inst_id=$1 AND g.timeframe='1m' AND g.kind IN ('missing','unclosed')
           AND g.repaired_at IS NULL AND g.gap_end > $2 AND g.gap_start < $3
           AND (SELECT count(*) FROM market.saved_candle_1m c
                WHERE c.inst_id=g.inst_id AND c.ts >= g.gap_start AND c.ts < g.gap_end
                  AND c.is_closed AND (NOT $4 OR c.source = 'download')) = extract(epoch FROM (g.gap_end-g.gap_start))/60",
    )
    .bind(inst)
    .bind(start)
    .bind(end)
    .bind(series == Series::DownloadedTrades)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(count)
}

#[derive(Debug, Default)]
pub struct Stats {
    pub pages: usize,
    pub rows: usize,
    pub gaps: usize,
    pub repaired: usize,
}

pub async fn run(rest: &OkxRest, pool: &PgPool, inst_id: &str, days: i64) -> Result<Stats> {
    let mut stats = Stats::default();

    let now = Utc::now();
    // 对齐到分钟，避免把"当前这一根"算进缺口
    let start = (now - ChronoDuration::days(days))
        .with_second(0)
        .and_then(|t| t.with_nanosecond(0))
        .unwrap_or(now - ChronoDuration::days(days));

    // 关键：**从库里最早的一条往前翻**，而不是从最新的一条往后补。
    //
    // 之前写成 `latest`，结果每次启动都只把最近那段重新拉一遍（实测 30 天
    // 只回补了 12 页），真正缺的历史永远补不上。
    let earliest = db::earliest_candle_ts(pool, inst_id).await?;
    let floor_ms = start.timestamp_millis();
    let first_cursor = match earliest {
        Some(ts) if ts.timestamp_millis() > floor_ms => Some(ts.timestamp_millis()),
        _ => None,
    };

    info!(
        %inst_id,
        days,
        from = %start,
        until = ?earliest.map(|t| t.to_rfc3339()),
        "开始回补历史 K 线（向前翻页）"
    );

    let max_pages = ((days * 1440) / PAGE as i64 + 5).max(1) as usize;
    let mut cursor: Option<i64> = first_cursor;
    // `buf` 是待写批次，`all` 留作最后的缺口扫描（两份内存，换崩溃安全）
    let mut buf: Vec<Candle> = Vec::new();
    let mut all: Vec<Candle> = Vec::new();

    for page in 0..max_pages {
        let batch = match rest.history_candles(inst_id, "1m", cursor, PAGE).await {
            Ok(b) => b,
            Err(e) => {
                flush_candles(pool, &mut buf, &mut stats).await?;
                return Err(e);
            }
        };
        if batch.is_empty() {
            break;
        }

        let oldest_ms = batch
            .first()
            .map(|c| c.ts.timestamp_millis())
            .unwrap_or_default();

        stats.pages += 1;
        let mut done = false;
        for c in batch {
            if c.ts.timestamp_millis() >= floor_ms {
                buf.push(c.clone());
                all.push(c);
            } else {
                done = true;
            }
        }

        // 翻页游标必须严格前进，否则会死循环
        if let Some(prev) = cursor {
            if oldest_ms >= prev {
                return Err(AppError::Config(format!("{inst_id} 回补游标未前进")));
            }
        }
        cursor = Some(oldest_ms);

        // 边翻边写：1300 页如果只在最后写一次，中途被打断就全白干，
        // 而且进程看起来像卡住了（一行日志都不出）。
        if buf.len() >= UPSERT_CHUNK * 4 {
            flush_candles(pool, &mut buf, &mut stats).await?;
            info!(
                %inst_id,
                page = page + 1,
                oldest = %fmt_ms(oldest_ms),
                written = stats.rows,
                "回补进行中"
            );
        }

        if done || oldest_ms <= floor_ms {
            break;
        }
    }
    flush_candles(pool, &mut buf, &mut stats).await?;

    all.sort_by_key(|c| c.ts);
    all.dedup_by_key(|c| c.ts);
    stats.gaps = detect_and_record(pool, inst_id, &all).await?;

    info!(
        %inst_id,
        pages = stats.pages,
        rows = stats.rows,
        gaps = stats.gaps,
        "回补完成"
    );
    Ok(stats)
}

/// 只统计成功提交的批次，任何一次失败都必须反馈给启动状态。
async fn flush_candles(pool: &PgPool, buf: &mut Vec<Candle>, stats: &mut Stats) -> Result<()> {
    buf.sort_by_key(|c| c.ts);
    buf.dedup_by_key(|c| c.ts);
    for chunk in buf.chunks(UPSERT_CHUNK) {
        stats.repaired += store::upsert_candles(pool, chunk).await? as usize;
        stats.rows += chunk.len();
    }
    buf.clear();
    Ok(())
}

fn fmt_ms(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|t| t.to_rfc3339())
        .unwrap_or_default()
}

/// 修复"上一次进程退出时还没收盘"的 K 线。
///
/// 这是最容易漏的一个 bug：进程在 12:34:20 退出时，12:34 那根被写成
/// `is_closed = false` 落库；下次启动 WS 只推**当前**这根，不会回头补
/// 12:34 的收盘推送。于是库里永久留下一根"永远未收盘"的 K 线——
/// 按 `is_closed` 过滤的回测会凭空少一根，不按它过滤则可能用到半根数据。
///
/// 修法：启动时用 REST 拉最近 `limit` 根（cap 300）覆盖写一遍，REST 的
/// `confirm` 字段是权威的。
pub async fn repair_recent(
    rest: &OkxRest,
    pool: &PgPool,
    inst_id: &str,
    limit: u32,
) -> Result<usize> {
    let limit = limit.min(300);

    // 修前统计：库里"过期但仍未收盘"的根数
    let before = stale_unclosed(pool, inst_id).await?;

    // 用 REST 的权威数据覆盖最近若干根（REST 的 confirm 字段才是准的）
    let candles = rest.candles(inst_id, "1m", limit).await?;
    if candles.is_empty() {
        return Ok(0);
    }
    store::upsert_candles(pool, &candles).await?;

    let after = stale_unclosed(pool, inst_id).await?;
    let fixed = before.saturating_sub(after) as usize;
    if fixed > 0 {
        info!(%inst_id, fixed, "修复了退出时未收盘的 K 线");
    }
    Ok(fixed)
}

async fn stale_unclosed(pool: &PgPool, inst_id: &str) -> Result<i64> {
    let n: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM market.saved_candle_1m \
         WHERE inst_id = $1 AND NOT is_closed \
           AND ts < date_trunc('minute', now()) - interval '1 minute'",
    )
    .bind(inst_id)
    .fetch_one(pool)
    .await?;
    Ok(n)
}

/// 扫描时间连续性，登记缺口。
async fn detect_and_record(pool: &PgPool, inst_id: &str, candles: &[Candle]) -> Result<usize> {
    let mut found = 0usize;
    for pair in candles.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        let delta = (b.ts - a.ts).num_seconds();
        if delta > BAR_SECS {
            let missing = ((delta / BAR_SECS) - 1) as i32;
            let gap_start = a.ts + ChronoDuration::seconds(BAR_SECS);
            let gap_end = b.ts;
            store::record_gap(pool, inst_id, "1m", gap_start, gap_end, missing, "missing").await?;
            found += 1;
            warn!(
                %inst_id,
                from = %gap_start,
                to = %gap_end,
                missing,
                "发现 K 线缺口"
            );
        }
    }
    Ok(found)
}

/// 汇总当前未修复的缺口，启动时打印一次。
pub async fn print_gap_summary(pool: &PgPool, inst_ids: &[String]) -> Result<()> {
    for inst in inst_ids {
        let summary = store::gap_summary(pool, inst).await?;
        if summary.is_empty() {
            info!(%inst, "无未修复缺口");
        } else {
            let map: HashMap<_, _> = summary.into_iter().map(|(k, c, m)| (k, (c, m))).collect();
            warn!(%inst, ?map, "存在未修复缺口（回测前必须处理）");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::Decimal;
    use server_core::types::CandleSource;

    fn candle(minute: i64, closed: bool) -> Candle {
        Candle {
            inst_id: "BTC-USDT".into(),
            ts: DateTime::from_timestamp(minute * 60, 0).unwrap(),
            open: Decimal::ONE,
            high: Decimal::ONE,
            low: Decimal::ONE,
            close: Decimal::ONE,
            vol: Decimal::ONE,
            vol_ccy: None,
            vol_quote: None,
            is_closed: closed,
            source: CandleSource::RestRepair,
        }
    }

    #[test]
    fn repair_only_accepts_closed_rows_within_requested_gap() {
        let a = candle(10, true).ts;
        let b = candle(14, true).ts;
        let (next, rows) = repair_page(
            vec![
                candle(9, true),
                candle(10, true),
                candle(11, false),
                candle(12, true),
                candle(13, true),
            ],
            a,
            b,
            b.timestamp_millis(),
        )
        .unwrap();
        assert_eq!(next, 9 * 60 * 1000);
        assert_eq!(
            rows.iter()
                .map(|c| c.ts.timestamp() / 60)
                .collect::<Vec<_>>(),
            vec![10, 12, 13]
        );
    }

    #[test]
    fn repair_rejects_empty_or_nonadvancing_exchange_pages() {
        let a = candle(10, true).ts;
        let b = candle(14, true).ts;
        assert!(repair_page(vec![], a, b, b.timestamp_millis()).is_err());
        assert!(repair_page(vec![candle(14, true)], a, b, b.timestamp_millis()).is_err());
        assert!(repair_page(
            vec![candle(13, true), candle(14, true)],
            a,
            b,
            b.timestamp_millis()
        )
        .is_err());
    }
}
