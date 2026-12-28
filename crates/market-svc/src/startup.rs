//! 本地服务、按品种的历史同步和实时订阅各自就绪。
use crate::{api::LinkStatus, backfill, hub::Hub, mark_history, static_data};
use serde::Serialize;
use server_core::{
    config::Config,
    db,
    okx::{OkxRest, Sub, SubUpdate},
    store,
};
use sqlx::PgPool;
use std::{
    collections::BTreeMap,
    sync::{Arc, RwLock},
    time::Duration,
};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use tracing::{info, warn};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Preparing,
    Ready,
    Degraded,
}

pub type Phases = BTreeMap<String, Phase>;

#[derive(Default)]
pub struct History(RwLock<Phases>);

impl History {
    pub fn new(insts: &[String]) -> Self {
        Self(RwLock::new(
            insts
                .iter()
                .map(|i| (i.clone(), Phase::Preparing))
                .collect(),
        ))
    }
    pub fn contains(&self, inst: &str) -> bool {
        self.0.read().unwrap().contains_key(inst)
    }
    fn remove(&self, inst: &str) {
        self.0.write().unwrap().remove(inst);
    }
    pub fn snapshot(&self) -> Phases {
        self.0.read().unwrap().clone()
    }
    fn set(&self, inst: &str, state: Phase) {
        self.0.write().unwrap().insert(inst.to_owned(), state);
    }
    pub fn unavailable(&self, inst: &str) -> Option<String> {
        match self.0.read().unwrap().get(inst) {
            Some(Phase::Preparing) => Some(format!("{inst} 历史数据准备中，请稍后重试回测")),
            Some(Phase::Degraded) => {
                Some(format!("{inst} 历史数据同步失败，正在重试，请稍后再回测"))
            }
            _ => None,
        }
    }
}

async fn prepare(rest: &OkxRest, pool: &PgPool, cfg: &Config, inst: &str) -> anyhow::Result<()> {
    // 资金费率和保证金接口异常时，仍然更新可供看图的分钟数据。
    let derivatives = async {
        if inst.ends_with("-SWAP") {
            let (funding, tiers) = tokio::join!(
                static_data::sync_funding(rest, pool, inst, cfg.funding_days),
                static_data::sync_tiers(rest, pool, inst),
            );
            funding?;
            tiers?;
        }
        Ok::<_, anyhow::Error>(())
    };
    let candles = async {
        backfill::run(rest, pool, inst, cfg.backfill_days).await?;
        backfill::repair_recent(rest, pool, inst, 120).await?;
        db::candle_count(pool, inst).await
    };
    let (rows, metadata) = tokio::join!(candles, derivatives);
    let rows = rows?;
    anyhow::ensure!(rows > 0, "{inst} 尚无分钟数据");
    metadata?;
    info!(%inst, rows, "启动同步完成");
    Ok(())
}

// 未在界面中更改过的品种仍按 INSTRUMENTS 配置启动。
pub async fn restore(pool: &PgPool, instruments: &mut Vec<String>) -> anyhow::Result<Vec<String>> {
    let preferences: Vec<(String, bool)> = sqlx::query_as(
        "SELECT inst_id, enabled FROM market.collection_preference ORDER BY inst_id",
    )
    .fetch_all(pool)
    .await?;
    let mut stopped = Vec::new();
    for (inst, enabled) in preferences {
        instruments.retain(|id| id != &inst);
        if enabled {
            instruments.push(inst);
        } else {
            stopped.push(inst);
        }
    }
    instruments.sort();
    instruments.dedup();
    Ok(stopped)
}

/// 保留实例配置快照，供只读的 Python 直连客户端判断数据来源。
pub async fn save_config(pool: &PgPool, active: &[String]) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM market.configured_instrument")
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO market.configured_instrument SELECT DISTINCT unnest($1::text[])")
        .bind(active)
        .execute(&mut *tx)
        .await?;
    tx.commit().await
}

pub struct Change {
    pub inst: String,
    pub enabled: bool,
    pub reply: oneshot::Sender<Result<Phases, String>>,
}

struct Collector {
    cfg: Config,
    pool: PgPool,
    hub: Arc<Hub>,
    link: Arc<LinkStatus>,
    bbo: Option<mpsc::UnboundedSender<SubUpdate>>,
    workers: BTreeMap<String, JoinSet<()>>,
    maintenance_slots: Arc<tokio::sync::Semaphore>,
}

impl Collector {
    fn launch(&mut self, inst: String) {
        let (pool, hub, link, cfg) = (
            self.pool.clone(),
            self.hub.clone(),
            self.link.clone(),
            self.cfg.clone(),
        );
        if let Some(tx) = &self.bbo {
            let _ = tx.send(SubUpdate::Add(Sub::bbo(inst.clone())));
        }
        let maintenance_slots = self.maintenance_slots.clone();
        self.workers
            .entry(inst.clone())
            .or_default()
            .spawn(async move {
                let rest = hub.rest.clone();
                let mut subscribed = false;
                loop {
                    let result = async {
                        if !subscribed {
                            // 已有产品不等交易所目录刷新，新产品先写外键引用。
                            let known: bool = sqlx::query_scalar(
                                "SELECT EXISTS(SELECT 1 FROM market.instrument WHERE inst_id=$1)",
                            )
                            .bind(&inst)
                            .fetch_one(&pool)
                            .await?;
                            if known {
                                hub.subscribe_collection(&inst)?;
                                subscribed = true;
                            }
                            if hub.ensure_catalog().await {
                                if let Some(item) = hub.instrument(&inst).await {
                                    store::upsert_instruments(&pool, &[item]).await?;
                                    if !subscribed {
                                        hub.subscribe_collection(&inst)?;
                                        subscribed = true;
                                    }
                                }
                            }
                            anyhow::ensure!(subscribed, "尚未获取产品资料");
                        }
                        prepare(&rest, &pool, &cfg, &inst).await
                    }
                    .await;
                    hub.invalidate_history(&inst).await;
                    match result {
                        Ok(()) => {
                            link.history.set(&inst, Phase::Ready);
                            if let Err(error) = crate::backfill::print_gap_summary(
                                &pool,
                                std::slice::from_ref(&inst),
                            )
                            .await
                            {
                                warn!(%inst,%error,"读取缺口统计失败");
                            }
                            if let Err(error) = hub
                                .long_candles(&inst, market_timeframe::Timeframe::D1, 1, None)
                                .await
                            {
                                warn!(%inst,%error,"预热长周期行情失败");
                            }
                            break;
                        }
                        Err(error) => {
                            link.history.set(&inst, Phase::Degraded);
                            warn!(%inst,%error,"启动同步未完成，稍后重试");
                            tokio::time::sleep(Duration::from_secs(30)).await;
                        }
                    }
                }
                maintain(
                    inst,
                    rest,
                    pool,
                    hub,
                    maintenance_slots,
                    cfg.funding_days > 0,
                )
                .await;
            });
    }

    async fn change(&mut self, inst: &str, enabled: bool) -> Result<Phases, String> {
        if self.hub.is_collected(inst) == enabled {
            return Ok(self.link.history.snapshot());
        }
        let link = self.link.clone();
        let _lock = link.data_changes.lock().await;
        if link.downloads.involves(inst) {
            return Err("该品种正在下载或补齐，请在任务结束后更改采集".into());
        }
        // 首次开启的旧版临时品种只接纳自开启以来的实时数据。停用再开启保留原界线。
        sqlx::query(
            "INSERT INTO market.collection_preference(inst_id,enabled,ws_since)
                     VALUES ($1,$2,CASE WHEN $2 THEN now() END)
                     ON CONFLICT (inst_id) DO UPDATE SET enabled=excluded.enabled",
        )
        .bind(inst)
        .bind(enabled)
        .execute(&self.pool)
        .await
        .map_err(|error| {
            warn!(%error,%inst,"保存采集配置失败");
            "无法保存采集清单".to_string()
        })?;
        if enabled {
            link.history.set(inst, Phase::Preparing);
            self.hub.change_collection(inst, true).await;
            self.launch(inst.to_owned());
        } else {
            if let Some(mut worker) = self.workers.remove(inst) {
                worker.shutdown().await;
            }
            link.history.remove(inst);
            self.hub.change_collection(inst, false).await;
            if let Some(tx) = &self.bbo {
                let _ = tx.send(SubUpdate::Remove(Sub::bbo(inst.to_owned())));
            }
        }
        Ok(link.history.snapshot())
    }
}

pub async fn manage(
    cfg: Config,
    pool: PgPool,
    hub: Arc<Hub>,
    link: Arc<LinkStatus>,
    mut commands: mpsc::Receiver<Change>,
    bbo: Option<mpsc::UnboundedSender<SubUpdate>>,
) {
    let mut collector = Collector {
        cfg,
        pool,
        hub,
        link,
        bbo,
        workers: BTreeMap::new(),
        maintenance_slots: Arc::new(tokio::sync::Semaphore::new(3)),
    };
    for inst in collector.hub.collection_ids(false) {
        collector.launch(inst);
    }
    while let Some(change) = commands.recv().await {
        let result = collector.change(&change.inst, change.enabled).await;
        let _ = change.reply.send(result);
    }
}

async fn maintain(
    inst: String,
    rest: Arc<OkxRest>,
    pool: PgPool,
    hub: Arc<Hub>,
    slots: Arc<tokio::sync::Semaphore>,
    funding_enabled: bool,
) {
    let mut refresh_funding = false;
    loop {
        // 维护事务占用一条连接，写入和校验还需要额外连接，避免多品种同时占满池。
        let Ok(permit) = slots.acquire().await else {
            return;
        };
        if refresh_funding && inst.ends_with("-SWAP") {
            if let Err(error) = static_data::sync_funding(&rest, &pool, &inst, 1).await {
                warn!(%inst,%error,"增量核验资金费率失败，下次继续");
            }
        }
        refresh_funding = funding_enabled;
        if let Err(error) = mark_history::repair(rest.clone(), &pool, &inst, true).await {
            warn!(%inst, %error, "标记价格自动回补失败，下次继续");
        }
        match backfill::repair_gaps(&rest, &pool, &inst, true).await {
            Ok(stats) if stats.rows_written > 0 => hub.invalidate_history(&inst).await,
            Err(error) => warn!(%inst, %error, "历史缺口自动修复失败，下次继续"),
            _ => {}
        }
        drop(permit);
        tokio::time::sleep(Duration::from_secs(300)).await;
    }
}
