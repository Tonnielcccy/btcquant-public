//! PostgreSQL 写入层。
//!
//! 全部用 `QueryBuilder::push_values` 做批量 upsert，避免一行一个 round-trip。
//! 价格/数量走 `Decimal` → `numeric`，绝不经过 f64。

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use sqlx::{PgPool, QueryBuilder};
use tracing::debug;

use crate::error::Result;
use crate::types::{Candle, FundingRecord, Instrument, OpenInterestRow, PositionTierRow};

/// 产品属性 upsert。属性变更时保留旧版本到 `instrument_history`。
pub async fn upsert_instruments(pool: &PgPool, insts: &[Instrument]) -> Result<u64> {
    if insts.is_empty() {
        return Ok(0);
    }

    // 有变化就归档旧版本（供回测复现历史属性）
    sqlx::query(
        r#"
        INSERT INTO market.instrument_history
            (inst_id, inst_type, base_ccy, quote_ccy, settle_ccy, ct_val, lot_sz, min_sz,
             tick_sz, max_lever, ct_type, trade_status, listed_at, raw, synced_at)
        SELECT i.inst_id, i.inst_type, i.base_ccy, i.quote_ccy, i.settle_ccy, i.ct_val, i.lot_sz,
               i.min_sz, i.tick_sz, i.max_lever, i.ct_type, i.trade_status, i.listed_at, i.raw,
               i.synced_at
        FROM market.instrument i
        WHERE i.inst_id = ANY($1)
          AND i.synced_at < now() - interval '1 minute'
        "#,
    )
    .bind(insts.iter().map(|i| i.inst_id.clone()).collect::<Vec<_>>())
    .execute(pool)
    .await?;

    let mut qb = QueryBuilder::new(
        "INSERT INTO market.instrument \
         (inst_id, inst_type, base_ccy, quote_ccy, settle_ccy, ct_val, lot_sz, min_sz, tick_sz, \
          max_lever, ct_type, trade_status, listed_at, raw) ",
    );

    qb.push_values(insts, |mut b, i| {
        b.push_bind(i.inst_id.clone())
            .push_bind(match i.inst_type {
                crate::types::InstType::Spot => "SPOT",
                crate::types::InstType::Swap => "SWAP",
            })
            .push_bind(i.base_ccy.clone())
            .push_bind(i.quote_ccy.clone())
            .push_bind(i.settle_ccy.clone())
            .push_bind(i.ct_val)
            .push_bind(i.lot_sz)
            .push_bind(i.min_sz)
            .push_bind(i.tick_sz)
            .push_bind(i.max_lever)
            .push_bind(i.ct_type.clone())
            .push_bind(i.trade_status.clone())
            .push_bind(i.listed_at)
            .push_bind(i.raw.clone());
    });

    qb.push(
        " ON CONFLICT (inst_id) DO UPDATE SET \
            inst_type = EXCLUDED.inst_type, ct_val = EXCLUDED.ct_val, lot_sz = EXCLUDED.lot_sz, \
            min_sz = EXCLUDED.min_sz, tick_sz = EXCLUDED.tick_sz, max_lever = EXCLUDED.max_lever, \
            trade_status = EXCLUDED.trade_status, listed_at = COALESCE(EXCLUDED.listed_at, instrument.listed_at), \
            raw = EXCLUDED.raw, synced_at = now()",
    );

    let res = qb.build().execute(pool).await?;
    debug!(rows = res.rows_affected(), "instruments upserted");
    Ok(res.rows_affected())
}

/// K 线批量 upsert。
///
/// 冲突时更新 OHLC 与 `is_closed`：一根 K 线在未收盘期间会被反复推送，
/// 收盘后同一个 `(inst_id, ts)` 会被最后一次覆盖为 `is_closed = true`。
pub async fn upsert_candles(pool: &PgPool, candles: &[Candle]) -> Result<u64> {
    if candles.is_empty() {
        return Ok(0);
    }

    let mut qb = QueryBuilder::new(
        "INSERT INTO market.candle_1m \
         (inst_id, ts, open, high, low, close, vol, vol_ccy, vol_quote, is_closed, source) ",
    );

    qb.push_values(candles, |mut b, c| {
        b.push_bind(c.inst_id.clone())
            .push_bind(c.ts)
            .push_bind(c.open)
            .push_bind(c.high)
            .push_bind(c.low)
            .push_bind(c.close)
            .push_bind(c.vol)
            .push_bind(c.vol_ccy)
            .push_bind(c.vol_quote)
            .push_bind(c.is_closed)
            .push_bind(c.source.as_str());
    });

    // A late live update must not erase the provenance or closed state of a downloaded minute.
    qb.push(
        " ON CONFLICT (inst_id, ts) DO UPDATE SET \
            open = EXCLUDED.open, high = EXCLUDED.high, low = EXCLUDED.low, close = EXCLUDED.close, \
            vol = EXCLUDED.vol, vol_ccy = EXCLUDED.vol_ccy, vol_quote = EXCLUDED.vol_quote, \
            is_closed = EXCLUDED.is_closed, source = EXCLUDED.source, ingested_at = now() \
         WHERE candle_1m.source <> 'download' OR EXCLUDED.source = 'download'",
    );

    let res = qb.build().execute(pool).await?;
    Ok(res.rows_affected())
}

/// 资金费率：按 (inst_id, funding_ts) 幂等写入。
pub async fn upsert_funding(pool: &PgPool, records: &[FundingRecord]) -> Result<u64> {
    store_funding(pool, records, None).await
}

/// 只有按实际结算时间排序且游标严格前进的完整分页才可以生成覆盖凭据。
pub async fn upsert_funding_page(
    pool: &PgPool,
    records: &[FundingRecord],
    end: DateTime<Utc>,
) -> Result<u64> {
    if records.last().is_some_and(|r| r.funding_ts >= end)
        || records.windows(2).any(|pair| {
            pair[0].inst_id != pair[1].inst_id || pair[0].funding_ts >= pair[1].funding_ts
        })
    {
        return Err(crate::error::AppError::Config(
            "资金费率分页重复或超出查询边界，未核验覆盖".into(),
        ));
    }
    store_funding(pool, records, Some(end)).await
}

async fn store_funding(
    pool: &PgPool,
    records: &[FundingRecord],
    end: Option<DateTime<Utc>>,
) -> Result<u64> {
    if records.is_empty() {
        return Ok(0);
    }
    let inst_ids: Vec<&str> = records.iter().map(|r| r.inst_id.as_str()).collect();
    let ts: Vec<DateTime<Utc>> = records.iter().map(|r| r.funding_ts).collect();
    let rate: Vec<Decimal> = records.iter().map(|r| r.funding_rate).collect();
    let realized: Vec<Option<Decimal>> = records.iter().map(|r| r.realized_rate).collect();
    let mut tx = pool.begin().await?;

    let res = sqlx::query(
        r#"
        INSERT INTO market.funding_rate (inst_id, funding_ts, funding_rate, realized_rate)
        SELECT * FROM UNNEST($1::text[], $2::timestamptz[], $3::numeric[], $4::numeric[])
        ON CONFLICT (inst_id, funding_ts) DO UPDATE
           SET funding_rate = EXCLUDED.funding_rate,
               realized_rate = EXCLUDED.realized_rate
        "#,
    )
    .bind(&inst_ids)
    .bind(&ts)
    .bind(&rate)
    .bind(&realized)
    .execute(&mut *tx)
    .await?;
    if let Some(end) = end {
        sqlx::query(
            "INSERT INTO market.funding_window(inst_id,funding_ts,checked_until)
            SELECT $1,t,lead(t,1,$3::timestamptz) OVER (ORDER BY t)
            FROM unnest($2::timestamptz[]) AS events(t)
            ON CONFLICT(inst_id,funding_ts) DO UPDATE SET checked_until=
            greatest(funding_window.checked_until,excluded.checked_until)",
        )
        .bind(&records[0].inst_id)
        .bind(&ts)
        .bind(end)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(res.rows_affected())
}

/// 写入持仓量快照（同一时刻重复写入即覆盖）。
pub async fn insert_open_interest(pool: &PgPool, rows: &[OpenInterestRow]) -> Result<u64> {
    if rows.is_empty() {
        return Ok(0);
    }
    let inst_ids: Vec<&str> = rows.iter().map(|r| r.inst_id.as_str()).collect();
    let ts: Vec<DateTime<Utc>> = rows.iter().map(|r| r.ts).collect();
    let oi: Vec<Decimal> = rows.iter().map(|r| r.oi).collect();
    let oi_ccy: Vec<Decimal> = rows.iter().map(|r| r.oi_ccy).collect();

    let res = sqlx::query(
        r#"
        INSERT INTO market.open_interest (inst_id, ts, oi, oi_ccy)
        SELECT * FROM UNNEST($1::text[], $2::timestamptz[], $3::numeric[], $4::numeric[])
        ON CONFLICT (inst_id, ts) DO UPDATE
           SET oi = EXCLUDED.oi, oi_ccy = EXCLUDED.oi_ccy
        "#,
    )
    .bind(&inst_ids)
    .bind(&ts)
    .bind(&oi)
    .bind(&oi_ccy)
    .execute(pool)
    .await?;

    Ok(res.rows_affected())
}

/// 保证金阶梯：只有内容变了才写一条新快照，避免每次启动都堆一份。
///
/// 返回 `true` 表示确实写了。
pub async fn sync_position_tiers(
    pool: &PgPool,
    inst_id: &str,
    tiers: &[PositionTierRow],
) -> Result<bool> {
    if tiers.is_empty() {
        return Ok(false);
    }

    let latest: Vec<(
        i32,
        Decimal,
        Option<Decimal>,
        Decimal,
        Decimal,
        Option<Decimal>,
    )> = sqlx::query_as(
        r#"
            SELECT tier, min_sz, max_sz, mmr, imr, max_lever
              FROM market.position_tier
             WHERE inst_id = $1
               AND synced_at = (SELECT max(synced_at) FROM market.position_tier WHERE inst_id = $1)
             ORDER BY tier
            "#,
    )
    .bind(inst_id)
    .fetch_all(pool)
    .await?;

    let same = latest.len() == tiers.len()
        && latest.iter().zip(tiers).all(|(a, b)| {
            a.0 == b.tier
                && a.1 == b.min_sz
                && a.2 == b.max_sz
                && a.3 == b.mmr
                && a.4 == b.imr
                && a.5 == b.max_lever
        });
    if same {
        debug!(%inst_id, "保证金阶梯无变化，跳过写入");
        return Ok(false);
    }

    let ids: Vec<&str> = tiers.iter().map(|_| inst_id).collect();
    let tier_nums: Vec<i32> = tiers.iter().map(|t| t.tier).collect();
    let min_sz: Vec<Decimal> = tiers.iter().map(|t| t.min_sz).collect();
    let max_sz: Vec<Option<Decimal>> = tiers.iter().map(|t| t.max_sz).collect();
    let mmr: Vec<Decimal> = tiers.iter().map(|t| t.mmr).collect();
    let imr: Vec<Decimal> = tiers.iter().map(|t| t.imr).collect();
    let max_lever: Vec<Option<Decimal>> = tiers.iter().map(|t| t.max_lever).collect();

    sqlx::query(
        r#"
        INSERT INTO market.position_tier
               (inst_id, tier, min_sz, max_sz, mmr, imr, max_lever, synced_at)
        SELECT *, now()
          FROM UNNEST($1::text[], $2::int[], $3::numeric[], $4::numeric[],
                      $5::numeric[], $6::numeric[], $7::numeric[])
        "#,
    )
    .bind(&ids)
    .bind(&tier_nums)
    .bind(&min_sz)
    .bind(&max_sz)
    .bind(&mmr)
    .bind(&imr)
    .bind(&max_lever)
    .execute(pool)
    .await?;

    Ok(true)
}

/// 登记一个缺口。同一个缺口重复检测到只保留一条。
#[allow(clippy::too_many_arguments)]
pub async fn record_gap(
    pool: &PgPool,
    inst_id: &str,
    timeframe: &str,
    gap_start: DateTime<Utc>,
    gap_end: DateTime<Utc>,
    missing_bars: i32,
    kind: &str,
) -> Result<()> {
    sqlx::query(
        r#"
        INSERT INTO market.data_gap
            (inst_id, timeframe, gap_start, gap_end, missing_bars, kind)
        VALUES ($1, $2, $3, $4, $5, $6)
        ON CONFLICT (inst_id, timeframe, gap_start, gap_end, kind) DO UPDATE
        SET missing_bars = EXCLUDED.missing_bars
        "#,
    )
    .bind(inst_id)
    .bind(timeframe)
    .bind(gap_start)
    .bind(gap_end)
    .bind(missing_bars)
    .bind(kind)
    .execute(pool)
    .await?;
    Ok(())
}

/// 近期缺口统计（启动时打印，回测前必须为 0 或已确认忽略）。
pub async fn gap_summary(pool: &PgPool, inst_id: &str) -> Result<Vec<(String, i64, i32)>> {
    let rows = sqlx::query_as::<_, (String, i64, i32)>(
        r#"
        SELECT kind, count(*)::bigint, coalesce(sum(missing_bars), 0)::int
        FROM market.data_gap
        WHERE inst_id = $1 AND repaired_at IS NULL
        GROUP BY kind
        "#,
    )
    .bind(inst_id)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}
