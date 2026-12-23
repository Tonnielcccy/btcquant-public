//! 长周期复用日线基础：首次读取全量历史，之后只更新最近两天的分钟数据。
use chrono::{DateTime, Utc};
use market_timeframe::Timeframe;
use rust_decimal::Decimal;
use server_core::types::{Candle, CandleSource};
use sqlx::PgPool;
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

#[derive(Default)]
struct DailyState {
    bars: Vec<Candle>,
    refreshed: Option<Instant>,
}

pub struct DailyCache {
    pool: PgPool,
    entries: Mutex<HashMap<String, Arc<Mutex<DailyState>>>>,
}

impl DailyCache {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            entries: Mutex::new(HashMap::new()),
        }
    }

    pub async fn invalidate(&self, inst: &str) {
        self.entries.lock().await.remove(inst);
    }

    pub async fn candles(
        &self,
        inst: &str,
        period: Timeframe,
        limit: i64,
        end: Option<DateTime<Utc>>,
    ) -> Result<Vec<Candle>, sqlx::Error> {
        // 非零点 end 可能截断某一天，直接按分钟聚合以严格遵守 ts < end。
        if end.is_some_and(|t| t.timestamp().rem_euclid(86400) != 0) {
            return query_period(&self.pool, inst, period, limit, end, None, false).await;
        }
        let entry = self
            .entries
            .lock()
            .await
            .entry(inst.to_string())
            .or_default()
            .clone();
        let mut state = entry.lock().await;
        if state
            .refreshed
            .map_or(true, |at| at.elapsed() >= Duration::from_secs(2))
        {
            let start = state.bars.last().map(|b| b.ts - chrono::Duration::days(1));
            let updated =
                query_period(&self.pool, inst, Timeframe::D1, 36_500, None, start, false).await?;
            merge(&mut state.bars, updated);
            state.refreshed = Some(Instant::now());
        }
        let stop = end.map_or(state.bars.len(), |end| {
            state.bars.partition_point(|b| b.ts < end)
        });
        let mut result = crate::api::aggregate_period(&state.bars[..stop], period, Timeframe::D1);
        let excess = result.len().saturating_sub(limit as usize);
        result.drain(..excess);
        Ok(result)
    }
}

fn merge(bars: &mut Vec<Candle>, updated: Vec<Candle>) {
    for bar in updated {
        match bars.binary_search_by_key(&bar.ts, |b| b.ts) {
            Ok(i) => bars[i] = bar,
            Err(i) => bars.insert(i, bar),
        }
    }
}

pub(crate) async fn query_period(
    pool: &PgPool,
    inst: &str,
    period: Timeframe,
    limit: i64,
    end: Option<DateTime<Utc>>,
    start: Option<DateTime<Utc>>,
    downloaded_only: bool,
) -> Result<Vec<Candle>, sqlx::Error> {
    let download_filter = if downloaded_only {
        "AND source='download' AND is_closed"
    } else {
        ""
    };
    let (bucket, interval) = bucket_sql(period);
    let start_filter = if start.is_some() { "AND ts >= $4" } else { "" };
    let sql = format!("WITH grouped AS (
        SELECT {bucket} AS bucket, min(ts) AS first_ts,
               (array_agg(open ORDER BY ts))[1] AS first_open,
               max(high) AS high, min(low) AS low,
               (array_agg(close ORDER BY ts DESC))[1] AS last_close,
               sum(vol) AS vol, count(*) AS n, bool_and(is_closed) AS closed
          FROM market.saved_candle_1m
         WHERE inst_id = $1 AND ts < COALESCE($2::timestamptz, 'infinity'::timestamptz)
           {start_filter} {download_filter}
         GROUP BY bucket ORDER BY bucket DESC LIMIT $3
    )
    SELECT g.bucket, g.first_open, g.high, g.low, g.last_close, g.vol,
           g.closed AND g.first_ts = g.bucket
           AND g.n * 60 = extract(epoch FROM (
               ((g.bucket AT TIME ZONE 'UTC') + interval '{interval}') AT TIME ZONE 'UTC') - g.bucket)
      FROM grouped g ORDER BY g.bucket");
    let query = sqlx::query_as(&sql).bind(inst).bind(end).bind(limit);
    let rows: Vec<(
        DateTime<Utc>,
        Decimal,
        Decimal,
        Decimal,
        Decimal,
        Decimal,
        bool,
    )> = if let Some(start) = start {
        query.bind(start).fetch_all(pool).await?
    } else {
        query.fetch_all(pool).await?
    };
    Ok(rows
        .into_iter()
        .map(|(ts, open, high, low, close, vol, is_closed)| Candle {
            inst_id: inst.into(),
            ts,
            open,
            high,
            low,
            close,
            vol,
            vol_ccy: None,
            vol_quote: None,
            is_closed,
            source: CandleSource::Ws,
        })
        .collect())
}

pub(crate) fn bucket_sql(period: Timeframe) -> (String, String) {
    match period {
        Timeframe::Minutes(1440) => (
            "date_trunc('day', ts AT TIME ZONE 'UTC') AT TIME ZONE 'UTC'".into(),
            "1 day".into(),
        ),
        Timeframe::Week => (
            "date_trunc('week', ts AT TIME ZONE 'UTC') AT TIME ZONE 'UTC'".into(),
            "1 week".into(),
        ),
        Timeframe::Month => (
            "date_trunc('month', ts AT TIME ZONE 'UTC') AT TIME ZONE 'UTC'".into(),
            "1 month".into(),
        ),
        Timeframe::Year => (
            "date_trunc('year', ts AT TIME ZONE 'UTC') AT TIME ZONE 'UTC'".into(),
            "1 year".into(),
        ),
        Timeframe::Minutes(n) => (
            format!(
                "to_timestamp(floor(extract(epoch FROM ts) / {}) * {})",
                i64::from(n) * 60,
                i64::from(n) * 60
            ),
            format!("{n} minutes"),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[tokio::test]
    async fn warm_calendar_pages_and_tail_reuse_the_same_daily_snapshot_without_sql() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(10))
            .connect_lazy("postgres://test@127.0.0.1:1/test")
            .unwrap();
        let cache = DailyCache::new(pool);
        let start = Utc.with_ymd_and_hms(2024, 1, 1, 0, 0, 0).unwrap();
        let bars = (0..366)
            .map(|i| Candle {
                inst_id: "BTC-USDT".into(),
                ts: start + chrono::Duration::days(i),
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
            .collect();
        cache.entries.lock().await.insert(
            "BTC-USDT".into(),
            Arc::new(Mutex::new(DailyState {
                bars,
                refreshed: Some(Instant::now()),
            })),
        );
        let year = cache
            .candles("BTC-USDT", Timeframe::Year, 300, None)
            .await
            .unwrap();
        assert_eq!(year[0].vol, Decimal::from(366));
        assert!(year[0].is_closed);
        let tail = cache
            .candles("BTC-USDT", Timeframe::Month, 2, None)
            .await
            .unwrap();
        assert_eq!(tail.len(), 2);
        let previous = cache
            .candles("BTC-USDT", Timeframe::Month, 2, Some(tail[0].ts))
            .await
            .unwrap();
        assert!(previous.iter().all(|b| b.ts < tail[0].ts));
    }
}
