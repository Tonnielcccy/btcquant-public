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
    let cutoff = Utc::now() - ChronoDuration::days(days);
    let mut after: Option<i64> = None;
    let mut total = 0usize;
    let mut prev_oldest: Option<i64> = None;

    for page in 0..200 {
        let batch = rest.funding_rate_history(inst_id, after, 100).await?;
        if batch.is_empty() {
            break;
        }

        let oldest = batch.first().map(|f| f.funding_ts).unwrap();
        total += store::upsert_funding(pool, &batch).await? as usize;

        if oldest <= cutoff {
            break;
        }
        // 翻页没有前进 = 接口忽略了 after，继续循环就是死循环
        let oldest_ms = oldest.timestamp_millis();
        if prev_oldest == Some(oldest_ms) {
            warn!(%inst_id, page, "资金费率翻页无进展，停止");
            break;
        }
        prev_oldest = Some(oldest_ms);
        after = Some(oldest_ms);

        tokio::time::sleep(Duration::from_millis(120)).await;
    }

    let span = sqlx::query_scalar::<_, Option<chrono::DateTime<Utc>>>(
        "SELECT min(funding_ts) FROM market.funding_rate WHERE inst_id = $1",
    )
    .bind(inst_id)
    .fetch_one(pool)
    .await?;

    info!(
        %inst_id,
        upserted = total,
        earliest = ?span.map(|t| t.to_rfc3339()),
        "资金费率已同步"
    );
    Ok(total)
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
    instruments: Vec<String>,
    hub: std::sync::Arc<crate::hub::Hub>,
    interval_secs: u64,
) {
    let mut tick = tokio::time::interval(Duration::from_secs(interval_secs.max(5)));
    loop {
        tick.tick().await;
        let mut targets = instruments.clone();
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
