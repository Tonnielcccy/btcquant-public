//! 本地服务、按品种的历史同步和实时订阅各自就绪。
use crate::{api::LinkStatus, backfill, hub::Hub, mark_history, static_data};
use serde::Serialize;
use server_core::{
    config::Config,
    db,
    okx::{OkxRest, Sub, SubUpdate},
    store,
    types::InstType,
};
use sqlx::PgPool;
use std::{
    collections::{BTreeMap, HashSet},
    sync::{Arc, RwLock},
    time::Duration,
};
use tokio::sync::mpsc;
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

async fn subscribe_known(
    pool: &PgPool,
    instruments: &[String],
    subscribed: &mut HashSet<String>,
    tx: &mpsc::UnboundedSender<SubUpdate>,
) -> anyhow::Result<()> {
    let stored: Vec<String> =
        sqlx::query_scalar("SELECT inst_id FROM market.instrument WHERE inst_id = ANY($1)")
            .bind(instruments)
            .fetch_all(pool)
            .await?;
    for inst in stored {
        if subscribed.insert(inst.clone()) {
            tx.send(SubUpdate::Add(Sub::candle_1m(inst)))?;
        }
    }
    Ok(())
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

pub async fn synchronize(
    cfg: Config,
    pool: PgPool,
    rest: Arc<OkxRest>,
    hub: Arc<Hub>,
    link: Arc<LinkStatus>,
    tx: mpsc::UnboundedSender<SubUpdate>,
) {
    let mut subscribed = HashSet::new();
    // 已有产品不等交易所目录刷新。新产品必须先建好外键引用。
    if let Err(error) = subscribe_known(&pool, &cfg.instruments, &mut subscribed, &tx).await {
        warn!(%error, "读取本地产品失败，将在目录同步后重试");
    }
    let mut initialized = HashSet::new();
    let mut jobs = tokio::task::JoinSet::new();
    let mut catalog_complete = false;
    loop {
        if !catalog_complete {
            let mut catalog = Vec::new();
            catalog_complete = true;
            for kind in [InstType::Spot, InstType::Swap] {
                match rest.instruments(kind).await {
                    Ok(list) => {
                        let wanted: Vec<_> = list
                            .iter()
                            .filter(|p| cfg.instruments.contains(&p.inst_id))
                            .cloned()
                            .collect();
                        if let Err(error) = store::upsert_instruments(&pool, &wanted).await {
                            warn!(%error, ?kind, "产品写入失败");
                            catalog_complete = false;
                        }
                        catalog.extend(list);
                    }
                    Err(error) => {
                        warn!(%error, ?kind, "产品目录同步失败");
                        catalog_complete = false;
                    }
                }
            }
            if catalog_complete {
                hub.seed_catalog(catalog).await;
            }
            if let Err(error) = subscribe_known(&pool, &cfg.instruments, &mut subscribed, &tx).await
            {
                warn!(%error, "启动订阅失败");
                catalog_complete = false;
            }
        }
        for inst in &cfg.instruments {
            if initialized.contains(inst) {
                continue;
            }
            if !subscribed.contains(inst) {
                link.history.set(inst, Phase::Degraded);
                catalog_complete = false;
                continue;
            }
            let (rest, pool, cfg, hub, link, inst) = (
                rest.clone(),
                pool.clone(),
                cfg.clone(),
                hub.clone(),
                link.clone(),
                inst.clone(),
            );
            jobs.spawn(async move {
                let result = prepare(&rest, &pool, &cfg, &inst).await;
                hub.invalidate_history(&inst).await;
                match result {
                    Ok(()) => {
                        link.history.set(&inst, Phase::Ready);
                        if let Err(error) = hub
                            .long_candles(&inst, market_timeframe::Timeframe::D1, 1, None)
                            .await
                        {
                            warn!(%inst, %error, "预热长周期行情失败");
                        }
                        Some(inst)
                    }
                    Err(error) => {
                        warn!(%inst, %error, "启动同步未完成，稍后重试");
                        link.history.set(&inst, Phase::Degraded);
                        None
                    }
                }
            });
        }
        while let Some(result) = jobs.join_next().await {
            match result {
                Ok(Some(inst)) => {
                    initialized.insert(inst);
                }
                Ok(None) => {}
                Err(error) => warn!(%error, "启动同步任务中断，将重试"),
            }
        }
        if catalog_complete && cfg.instruments.iter().all(|i| initialized.contains(i)) {
            break;
        }
        tokio::time::sleep(Duration::from_secs(30)).await;
    }
    if let Err(error) = backfill::print_gap_summary(&pool, &cfg.instruments).await {
        warn!(%error, "查询历史缺口失败");
    }
}

pub async fn maintain(
    inst: String,
    rest: Arc<OkxRest>,
    pool: PgPool,
    hub: Arc<Hub>,
    link: Arc<LinkStatus>,
) {
    while link.history.unavailable(&inst).is_some() {
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    loop {
        if let Err(error) = mark_history::repair(rest.clone(), &pool, &inst, true).await {
            warn!(%inst, %error, "标记价格自动回补失败，下次继续");
        }
        match backfill::repair_gaps(&rest, &pool, &inst, true).await {
            Ok(stats) if stats.rows_written > 0 => hub.invalidate_history(&inst).await,
            Err(error) => warn!(%inst, %error, "历史缺口自动修复失败，下次继续"),
            _ => {}
        }
        tokio::time::sleep(Duration::from_secs(300)).await;
    }
}
