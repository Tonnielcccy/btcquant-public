//! Resumable, verified mark-price history. Missing minutes are never interpolated.
use chrono::{DateTime, Utc};
use server_core::{okx::OkxRest, types::Candle};
use sqlx::{PgPool, QueryBuilder};
use std::{sync::Arc, time::Duration};
use tracing::info;

pub async fn repair(
    rest: Arc<OkxRest>,
    pool: &PgPool,
    inst: &str,
    automatic: bool,
) -> anyhow::Result<()> {
    if !inst.ends_with("-SWAP") {
        return Ok(());
    }
    let mut lock = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(format!("mark-history:{inst}"))
        .execute(&mut *lock)
        .await?;
    let bounds: (Option<DateTime<Utc>>, Option<DateTime<Utc>>) = sqlx::query_as(
        "SELECT min(ts), LEAST(max(ts), date_trunc('minute',now()) - interval '2 minutes') FROM market.saved_candle_1m WHERE inst_id=$1 AND is_closed AND (NOT $2 OR source <> 'download')")
        .bind(inst).bind(automatic).fetch_one(pool).await?;
    let (Some(start), Some(last)) = bounds else {
        return Ok(());
    };
    let gaps: Vec<(DateTime<Utc>, DateTime<Utc>)> = sqlx::query_as(
        "WITH missing AS (SELECT t, t-row_number() OVER (ORDER BY t)*interval '1 minute' AS g
          FROM generate_series($2::timestamptz,$3::timestamptz,interval '1 minute') t
          LEFT JOIN market.mark_candle_1m c ON c.inst_id=$1 AND c.ts=t AND c.is_closed
          WHERE c.ts IS NULL) SELECT min(t),max(t)+interval '1 minute' FROM missing GROUP BY g ORDER BY min(t)")
        .bind(inst).bind(start).bind(last).fetch_all(pool).await?;
    let mut jobs = tokio::task::JoinSet::new();
    for (mut from, end) in gaps {
        while from < end {
            let until = (from + chrono::Duration::days(7)).min(end);
            let r = Arc::clone(&rest);
            let p = pool.clone();
            let i = inst.to_string();
            jobs.spawn(async move { download(r, p, i, from, until).await });
            from = until;
            if jobs.len() >= 4 {
                jobs.join_next().await.unwrap()??;
            }
        }
    }
    while let Some(result) = jobs.join_next().await {
        result??;
    }
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM market.mark_candle_1m WHERE inst_id=$1 AND ts >=$2 AND ts <=$3 AND is_closed")
        .bind(inst).bind(start).bind(last).fetch_one(pool).await?;
    let expected = (last - start).num_minutes() + 1;
    anyhow::ensure!(
        count == expected,
        "{inst}: mark coverage {count}/{expected}; rerun to resume"
    );
    info!(%inst,%start,%last,count,"标记价格历史已核验，无缺口");
    lock.commit().await?;
    Ok(())
}

async fn download(
    rest: Arc<OkxRest>,
    pool: PgPool,
    inst: String,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> anyhow::Result<()> {
    let mut cursor = end.timestamp_millis();
    let mut pages = 0;
    while cursor > start.timestamp_millis() {
        let mut attempt = 0;
        let batch = loop {
            match rest.history_mark_candles(&inst, cursor).await {
                Ok(b) => break b,
                Err(e) if attempt < 4 => {
                    attempt += 1;
                    tokio::time::sleep(Duration::from_secs(attempt * 2)).await;
                    tracing::warn!(%inst,%e,attempt,"标记历史重试");
                }
                Err(e) => return Err(e.into()),
            }
        };
        anyhow::ensure!(
            !batch.is_empty(),
            "{inst}: empty mark history before {cursor}"
        );
        let oldest = batch[0].ts.timestamp_millis();
        anyhow::ensure!(
            oldest < cursor && batch.iter().all(|c| c.ts.timestamp_millis() < cursor),
            "mark cursor did not advance"
        );
        let rows: Vec<&Candle> = batch
            .iter()
            .filter(|c| c.is_closed && c.ts >= start && c.ts < end)
            .collect();
        store_marks(&pool, &rows).await?;
        cursor = oldest;
        pages += 1;
        if pages % 50 == 0 {
            info!(%inst,%start,%end,pages,%cursor,"标记历史回补进度");
        }
    }
    Ok(())
}

pub(crate) async fn store_marks(pool: &PgPool, rows: &[&Candle]) -> anyhow::Result<()> {
    if !rows.is_empty() {
        let mut q = QueryBuilder::new(
            "INSERT INTO market.mark_candle_1m (inst_id,ts,open,high,low,close,is_closed) ",
        );
        q.push_values(rows.iter().copied(), |mut b, c| {
            b.push_bind(&c.inst_id)
                .push_bind(c.ts)
                .push_bind(c.open)
                .push_bind(c.high)
                .push_bind(c.low)
                .push_bind(c.close)
                .push_bind(c.is_closed);
        });
        q.push(" ON CONFLICT(inst_id,ts) DO UPDATE SET open=excluded.open, high=excluded.high, low=excluded.low, close=excluded.close, is_closed=excluded.is_closed, synced_at=now()");
        q.build().execute(pool).await?;
    }
    Ok(())
}
