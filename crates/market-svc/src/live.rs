//! 实时写入：把 WS 事件聚合成批，定时落库。
//!
//! 为什么不"收到一条写一条"：1m K 线在未收盘期间被**每笔成交**更新，
//! BTC 主力合约一秒可能有几十次更新。逐条写库会把 Postgres 打满，且没有任何意义
//! （同一个 `(inst_id, ts)` 反复覆盖）。所以按 `FLUSH_INTERVAL_MS` 聚合，
//! 每个 `(inst_id, ts)` 只保留最新值。

use std::collections::HashMap;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use sqlx::PgPool;
use tokio::sync::{broadcast, mpsc};
use tracing::{info, warn};

use server_core::config::Config;
use server_core::error::Result;
use server_core::okx::WsEvent;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use crate::api::LinkStatus;
use server_core::store;
use server_core::types::Candle;

pub struct Writer {
    pool: PgPool,
    flush_interval: std::time::Duration,
    pending: HashMap<(String, DateTime<Utc>), Candle>,
    /// 每个产品最后一根"已收盘"的 K 线时间，用于实时缺口检测
    last_closed: HashMap<String, DateTime<Utc>>,
    /// 实时广播给桌面端 UI 和 Python 订阅者
    live: broadcast::Sender<Candle>,
    /// 供 /api/status 读取的链路状态
    link: Arc<LinkStatus>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn candle(inst: &str, minute: i64) -> Candle {
        Candle {
            inst_id: inst.into(),
            ts: Utc.timestamp_opt(1798761540 + minute * 60, 0).unwrap(),
            open: "1.123456789012345678".parse().unwrap(),
            high: 2.into(),
            low: 1.into(),
            close: "1.123456789012345678".parse().unwrap(),
            vol: 3.into(),
            vol_ccy: None,
            vol_quote: None,
            is_closed: true,
            source: server_core::types::CandleSource::Ws,
        }
    }

    fn writer(pool: PgPool, link: Arc<LinkStatus>) -> Writer {
        let (live, _) = broadcast::channel(8);
        Writer {
            pool,
            link,
            live,
            flush_interval: std::time::Duration::from_secs(60),
            pending: HashMap::new(),
            last_closed: HashMap::new(),
        }
    }

    #[tokio::test]
    #[ignore = "requires BTCQ_TEST_DATABASE_URL; creates a disposable database"]
    async fn database_integration_writer_drain_and_failure() {
        let database = server_core::db::test_support::TestDatabase::create().await;
        let pool = &database.pool;
        server_core::db::ensure_ready(pool).await.unwrap();
        sqlx::query("INSERT INTO market.instrument(inst_id,inst_type,base_ccy,quote_ccy,lot_sz,min_sz,tick_sz)
            VALUES ('TEST-USDT','SPOT','TEST','USDT',0.00000001,0.00000001,0.00000001)")
            .execute(pool).await.unwrap();
        let link = Arc::new(LinkStatus {
            history: crate::startup::History::new(&["TEST-USDT".into(), "UNKNOWN-USDT".into()]),
            ..Default::default()
        });
        let mut temporary = writer(pool.clone(), Arc::default());
        let mut watch = temporary.live.subscribe();
        temporary.on_candle(candle("TEST-USDT", 0)).await;
        assert_eq!(watch.try_recv().unwrap().inst_id, "TEST-USDT");
        assert!(temporary.pending.is_empty() && temporary.last_closed.is_empty());
        let mut buffered = writer(pool.clone(), link.clone());
        buffered.on_candle(candle("TEST-USDT", 0)).await;
        assert_eq!(link.bars_received.load(Ordering::Relaxed), 1);
        assert_eq!(link.bars_written.load(Ordering::Relaxed), 0);
        assert_eq!(link.last_write_at.load(Ordering::Relaxed), 0);
        assert_eq!(link.pending_bars.load(Ordering::Relaxed), 1);
        sqlx::query("ALTER TABLE market.candle_1m RENAME TO temporarily_unavailable")
            .execute(pool)
            .await
            .unwrap();
        assert!(buffered.flush().await.is_err());
        assert_eq!(link.last_write_at.load(Ordering::Relaxed), 0);
        assert_eq!(link.pending_bars.load(Ordering::Relaxed), 1);
        assert_eq!(link.write_failures.load(Ordering::Relaxed), 1);
        sqlx::query("ALTER TABLE market.temporarily_unavailable RENAME TO candle_1m")
            .execute(pool)
            .await
            .unwrap();
        buffered.flush().await.unwrap();
        assert_eq!(link.bars_written.load(Ordering::Relaxed), 1);
        assert!(link.last_write_at.load(Ordering::Relaxed) > 0);
        assert_eq!(link.pending_bars.load(Ordering::Relaxed), 0);
        let (tx, rx) = mpsc::channel(8);
        for n in 1..4 {
            tx.send(WsEvent::Candle(candle("TEST-USDT", n)))
                .await
                .unwrap();
        }
        drop(tx);
        buffered.run(rx).await.unwrap();
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM market.candle_1m")
            .fetch_one(pool)
            .await
            .unwrap();
        assert_eq!(count, 4);
        let link = Arc::new(LinkStatus {
            history: crate::startup::History::new(&["TEST-USDT".into(), "UNKNOWN-USDT".into()]),
            ..Default::default()
        });
        let (tx, rx) = mpsc::channel(1);
        tx.send(WsEvent::Candle(candle("UNKNOWN-USDT", 0)))
            .await
            .unwrap();
        drop(tx);
        assert!(writer(pool.clone(), link.clone()).run(rx).await.is_err());
        assert_eq!(link.bars_written.load(Ordering::Relaxed), 0);
        assert_eq!(link.last_write_at.load(Ordering::Relaxed), 0);
        assert_eq!(link.pending_bars.load(Ordering::Relaxed), 1);
        database.close().await;
    }
}

impl Writer {
    pub fn new(
        pool: PgPool,
        cfg: &Config,
        live: broadcast::Sender<Candle>,
        link: Arc<LinkStatus>,
    ) -> Self {
        Self {
            pool,
            flush_interval: std::time::Duration::from_millis(cfg.flush_interval_ms.max(200)),
            pending: HashMap::new(),
            last_closed: HashMap::new(),
            live,
            link,
        }
    }

    pub async fn run(mut self, mut rx: mpsc::Receiver<WsEvent>) -> Result<()> {
        let mut ticker = tokio::time::interval(self.flush_interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        info!(interval_ms = self.flush_interval.as_millis(), "写入器启动");

        loop {
            tokio::select! {
                _ = ticker.tick() => {
                    if let Err(e) = self.flush().await {
                        warn!(err = %e, "落库失败，保留缓冲下次重试");
                    }
                }
                ev = rx.recv() => {
                    match ev {
                        None => {
                            info!("事件通道关闭，写入器退出前做最后一次 flush");
                            // 临时数据库故障可重试，最终失败必须传回主进程。
                            for attempt in 1..=3 {
                                match self.flush().await {
                                    Ok(()) => return Ok(()),
                                    Err(error) if attempt == 3 => return Err(error),
                                    Err(error) => {
                                        warn!(attempt, %error, "退出落库失败，500ms 后重试");
                                        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                                    }
                                }
                            }
                            unreachable!();
                        }
                        Some(WsEvent::Candle(c)) => self.on_candle(c).await,
                        Some(WsEvent::Bbo(_)) => { /* 第一版不落盘 BBO；接 tick 表时再加 */ }
                        Some(WsEvent::Book(_, _, _)) => { /* 模拟盘口由独立低延迟通道处理 */ }
                        Some(WsEvent::Mark(_, _, _) | WsEvent::FundingTime(_, _))=>{}
                        Some(WsEvent::Connected) => {
                            info!("行情已连接");
                            self.link.okx_ws.store(true, Ordering::Relaxed);
                        }
                        Some(WsEvent::Disconnected(reason)) => {
                            warn!(%reason, "行情断开");
                            self.link.okx_ws.store(false, Ordering::Relaxed);
                        }
                    }
                }
            }
        }
    }

    async fn on_candle(&mut self, c: Candle) {
        // 收到数据就刷新时间戳：界面上"多久没行情"比"连接是否断开"更能反映真实状况
        let now = chrono::Utc::now().timestamp();
        self.link.last_tick_at.store(now, Ordering::Relaxed);
        self.link.bars_received.fetch_add(1, Ordering::Relaxed);
        // 浏览临时行情只更新图表，不写入历史库或登记缺口。
        if !self.link.history.contains(&c.inst_id) {
            self.last_closed.remove(&c.inst_id);
            let _ = self.live.send(c);
            return;
        }
        // 实时缺口检测：只对"已收盘"的 K 线判定，未收盘会反复推送，不能当游标
        if c.is_closed {
            if let Some(prev) = self.last_closed.get(&c.inst_id).copied() {
                let delta = (c.ts - prev).num_seconds();
                if delta > 60 {
                    let missing = ((delta / 60) - 1) as i32;
                    let gap_start = prev + ChronoDuration::seconds(60);
                    if let Err(e) = store::record_gap(
                        &self.pool, &c.inst_id, "1m", gap_start, c.ts, missing, "missing",
                    )
                    .await
                    {
                        warn!(err = %e, "缺口登记失败");
                    } else {
                        warn!(inst = %c.inst_id, from = %gap_start, to = %c.ts, missing, "实时检测到缺口");
                    }
                }
            }
            if self
                .last_closed
                .get(&c.inst_id)
                .map(|p| c.ts > *p)
                .unwrap_or(true)
            {
                self.last_closed.insert(c.inst_id.clone(), c.ts);
            }
        }

        // 同一个 (inst, ts) 只保留最新的那条；已收盘优先覆盖未收盘
        let key = (c.inst_id.clone(), c.ts);
        match self.pending.get(&key) {
            Some(existing) if existing.is_closed && !c.is_closed => {}
            _ => {
                self.pending.insert(key, c.clone());
            }
        }
        self.link
            .pending_bars
            .store(self.pending.len() as u64, Ordering::Relaxed);

        // 广播出去：UI 要看见正在形成的那根 K 线在跳动。
        // 没有订阅者时 send 会返回 Err，这是正常情况，不用管。
        let _ = self.live.send(c);
    }

    async fn flush(&mut self) -> Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }

        let batch: Vec<Candle> = self.pending.drain().map(|(_, v)| v).collect();
        let n = batch.len();

        // 已收盘的数据用 rest_repair 之外的来源标记保持不变，保证可追溯
        match store::upsert_candles(&self.pool, &batch).await {
            Ok(affected) => {
                self.link
                    .bars_written
                    .fetch_add(affected, Ordering::Relaxed);
                self.link
                    .last_write_at
                    .store(Utc::now().timestamp(), Ordering::Relaxed);
                self.link.pending_bars.store(0, Ordering::Relaxed);
                tracing::debug!(rows = n, affected, "flush ok");
                Ok(())
            }
            Err(e) => {
                self.link.write_failures.fetch_add(1, Ordering::Relaxed);
                // 失败时放回缓冲（保留未收盘的最新值优先）
                for c in batch {
                    let key = (c.inst_id.clone(), c.ts);
                    self.pending.entry(key).or_insert(c);
                }
                Err(e)
            }
        }
    }
}
