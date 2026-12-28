//! 低频静态数据：资金费率历史 + 保证金阶梯。
//!
//! 这两张表不参与实时推送，但**回测少了它们就是错的**：
//!   * 没有资金费率 → 永续跨结算点的持仓成本按 0 算，结果系统性偏乐观；
//!   * 没有保证金阶梯 → 强平价是猜的。
//!
//! 两者都是"拉一次、增量更新"，所以放在启动阶段做，失败也不阻塞行情采集。

use std::time::Duration;

use chrono::{Duration as ChronoDuration, Utc};
use sqlx::PgPool;
use tracing::{info, warn};

use server_core::error::Result;
use server_core::okx::OkxRest;
use server_core::store;
use server_core::types::InstType;

/// 拉取最近 `days` 天的资金费率。
///
/// 每页 100 条，向前翻页直到越过 `days` 或翻不动为止。
/// **不要按 `00/08/16` 推算结算时刻**——OKX 改过间隔，只能信数据。
pub async fn sync_funding(
    rest: &OkxRest,
    pool: &PgPool,
    inst_id: &str,
    days: i64,
) -> Result<usize> {
    let end = Utc::now();
    let start = end - ChronoDuration::days(days.max(0));
    sync_funding_range(rest, pool, inst_id, start, end).await
}

pub async fn sync_funding_range(
    rest: &OkxRest,
    pool: &PgPool,
    inst: &str,
    start: chrono::DateTime<Utc>,
    end: chrono::DateTime<Utc>,
) -> Result<usize> {
    let mut cursor = end.timestamp_millis().min(Utc::now().timestamp_millis());
    let mut total = 0;
    while cursor > start.timestamp_millis() {
        let batch = rest.funding_rate_history(inst, Some(cursor), 100).await?;
        let Some(first) = batch.first() else { break };
        // 保留起点前最近一次真实结算。它也能证明短区间确实没有跨结算点。
        let offset = batch
            .partition_point(|r| r.funding_ts <= start)
            .saturating_sub(1);
        let until = chrono::DateTime::<Utc>::from_timestamp_millis(cursor).unwrap();
        total += store::upsert_funding_page(pool, &batch[offset..], until).await? as usize;
        cursor = first.funding_ts.timestamp_millis();
        if cursor > start.timestamp_millis() {
            tokio::time::sleep(Duration::from_millis(120)).await;
        }
    }
    info!(%inst,total,"资金费率已同步");
    Ok(total)
}

/// 查询窗口使用毫秒和左闭右开边界。覆盖证据与实际费率分开，便于识别删除和未核验区间。
pub type FundingWindow = (i64, i64, bool);

pub async fn funding_windows(
    pool: &PgPool,
    inst: &str,
    start: chrono::DateTime<Utc>,
    end: chrono::DateTime<Utc>,
) -> std::result::Result<Vec<FundingWindow>, sqlx::Error> {
    sqlx::query_as(
        "SELECT (extract(epoch FROM w.funding_ts)*1000)::bigint,
        (extract(epoch FROM w.checked_until)*1000)::bigint, f.funding_ts IS NOT NULL
        FROM market.funding_window w LEFT JOIN market.funding_rate f USING(inst_id,funding_ts)
        WHERE w.inst_id=$1 AND w.checked_until>$2 AND w.funding_ts<$3 ORDER BY w.funding_ts",
    )
    .bind(inst)
    .bind(start)
    .bind(end)
    .fetch_all(pool)
    .await
}

pub fn funding_coverage(windows: &[FundingWindow], start: i64, end: i64) -> (bool, Vec<i64>) {
    let mut through = start;
    let mut missing = Vec::new();
    for &(ts, until, present) in windows {
        if ts <= through {
            through = through.max(until);
        }
        if ts >= start && ts < end && !present {
            missing.push(ts);
        }
    }
    (through >= end, missing)
}

/// 同步保证金阶梯。`BTC-USDT-SWAP` → 按 `instFamily = BTC-USDT` 查。
pub async fn sync_tiers(rest: &OkxRest, pool: &PgPool, inst_id: &str) -> Result<bool> {
    if !inst_id.ends_with("-SWAP") {
        return Ok(false);
    }
    let family = inst_id.trim_end_matches("-SWAP");

    let tiers = rest
        .position_tiers(InstType::Swap, "isolated", family)
        .await?;
    if tiers.is_empty() {
        return Err(server_core::error::AppError::Config(format!(
            "{inst_id} 保证金阶梯为空"
        )));
    }

    let written = store::sync_position_tiers(pool, inst_id, &tiers).await?;
    info!(
        %inst_id,
        tiers = tiers.len(),
        written,
        mmr_first = %tiers[0].mmr,
        "保证金阶梯已同步"
    );
    Ok(written)
}

/// 采集一次持仓量。永续才有；现货直接跳过。
pub async fn sync_open_interest(rest: &OkxRest, pool: &PgPool, inst_id: &str) -> Result<usize> {
    if !inst_id.ends_with("-SWAP") {
        return Ok(0);
    }
    let rows = rest.open_interest(inst_id).await?;
    if rows.is_empty() {
        return Ok(0);
    }
    store::insert_open_interest(pool, &rows)
        .await
        .map(|n| n as usize)
}

/// 持仓量轮询：每 `interval_secs` 秒一次，一直跑。
///
/// 为什么不走 WS：持仓量在 OKX 的公共频道里更新频率很低（约 3s 一次，
/// 但只对少数品种开放推送），HTTP 轮询更稳定、也不需要维护额外连接。
/// 30 秒的粒度足够看出趋势，也不会把表撑爆（一天 2880 行/品种）。
///
/// 轮询对象 = 采集清单 + 界面上正在看的临时标的：用户切到某个永续，
/// 持仓量应该几秒后就有数，而不是"重启服务才采"。
pub async fn poll_open_interest(
    rest: std::sync::Arc<OkxRest>,
    pool: PgPool,
    hub: std::sync::Arc<crate::hub::Hub>,
    interval_secs: u64,
) {
    let mut tick = tokio::time::interval(Duration::from_secs(interval_secs.max(5)));
    loop {
        tick.tick().await;
        let mut targets = hub.collection_ids(false);
        targets.extend(hub.watched_perps().await);
        targets.sort();
        targets.dedup();
        for inst in &targets {
            if !inst.ends_with("-SWAP") {
                continue;
            }
            match sync_open_interest(&rest, &pool, inst).await {
                Ok(n) if n > 0 => {
                    // 只在第一次和每 100 次时打日志，避免刷屏
                    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                    let c = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if c % 100 == 0 {
                        info!(%inst, rows = n, "持仓量已更新");
                    }
                }
                Ok(_) => {}
                Err(e) => warn!(%inst, err = %e, "持仓量采集失败"),
            }
        }
    }
}
