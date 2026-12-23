//! 临时标的（按需行情）。
//!
//! INSTRUMENTS 与本地采集偏好共同决定持续订阅的品种。
//! 其它品种按需展示临时行情，主动下载和停用前保存的分钟仍可单独用于回测。
//! 这一层负责把它们变成"能看"的：
//!   * 目录：缓存交易所全量产品列表，供搜索用（10 分钟过期）
//!   * 懒加载：第一次被点开时，按用户要的周期向交易所取现成 K 线
//!   * 实时：往 WS 连接里动态加一条 `candle1m` 订阅，于是最后一根会动
//!   * 元数据：把产品属性（面值/最小下单量/保证金阶梯）补进库，
//!     `/api/derivs` 的名义价值与回测口径才不至于全靠猜
//!
//! 为什么临时标的不走数据库：把一个从没采集过的标的的整套历史灌进
//! `candle_1m` 需要上百页翻页（几十分钟），而用户只是想"看一眼"。
//! 直接取交易所现成的 1H/4H/1D K 线是一次请求的事。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::PgPool;
use tokio::sync::{mpsc, Mutex, RwLock};
use tracing::{info, warn};

use server_core::error::AppError;
use server_core::okx::{OkxRest, Sub, SubUpdate, TickerRow};
use server_core::symbols::{self, SymbolEntry};
use server_core::types::{Candle, InstType, Instrument};
use server_core::{store, Result};

use crate::static_data;
use market_timeframe::Timeframe;

/// 交易所目录缓存时间。产品上下架不频繁，10 分钟足够新。
const CATALOG_TTL: Duration = Duration::from_secs(600);
/// 多久没人看就取消临时订阅，避免 WS 订阅集合无限膨胀。
const WATCH_TTL: Duration = Duration::from_secs(900);
/// 24h 行情缓存：UI 每 3 秒轮询一次，没必要每次都打交易所。
const TICKER_TTL: Duration = Duration::from_secs(5);

#[derive(Default)]
struct Catalog {
    fetched: Option<Instant>,
    attempted: Option<Instant>,
    entries: Vec<SymbolEntry>,
    instruments: HashMap<String, Instrument>,
}

/// 搜索结果。`tick_sz`/`ct_val` 来自同一份目录，顺手带上，
/// 避免前端再为"这个标的能不能下单、一张多大"发一次请求。
#[derive(Debug, Clone, Serialize)]
pub struct SearchHit {
    pub inst_id: String,
    pub inst_type: String,
    pub base_ccy: String,
    pub quote_ccy: String,
    pub state: String,
    pub tick_sz: Option<String>,
    pub ct_val: Option<String>,
    pub collected: bool,
}

#[derive(Default)]
struct SourceState {
    bars: Vec<Candle>,
    fetched: Option<Instant>,
    view_ready: bool,
    exhausted_before: Option<DateTime<Utc>>,
}

pub struct Hub {
    daily_cache: crate::candle_cache::DailyCache,
    pool: PgPool,
    pub(crate) rest: Arc<OkxRest>,
    downloaded: RwLock<std::collections::HashSet<String>>,
    /// 往 WS 连接里增删订阅
    subs: mpsc::UnboundedSender<SubUpdate>,
    /// 用户停采后仍保留历史读取资格。临时订阅永远不加入这张表。
    collected: std::sync::RwLock<std::collections::BTreeMap<String, bool>>,
    catalog: RwLock<Catalog>,
    catalog_refresh: Mutex<()>,
    /// 临时标的 → 最后一次被请求的时间
    watching: Mutex<HashMap<String, Instant>>,
    tickers: Mutex<HashMap<String, (Instant, TickerRow)>>,
    source_cache: Mutex<HashMap<(String, Timeframe), Arc<Mutex<SourceState>>>>,
}

impl Hub {
    pub fn new(
        pool: PgPool,
        rest: Arc<OkxRest>,
        subs: mpsc::UnboundedSender<SubUpdate>,
        collected: Vec<String>,
    ) -> Self {
        Self {
            downloaded: Default::default(),
            daily_cache: crate::candle_cache::DailyCache::new(pool.clone()),
            pool,
            rest,
            subs,
            collected: std::sync::RwLock::new(collected.into_iter().map(|id| (id, true)).collect()),
            catalog: RwLock::new(Catalog::default()),
            catalog_refresh: Mutex::new(()),
            watching: Mutex::new(HashMap::new()),
            tickers: Mutex::new(HashMap::new()),
            source_cache: Mutex::new(HashMap::new()),
        }
    }

    /// 这个标的的行情是不是由本服务持续采集（数据库里有完整历史）。
    pub fn is_collected(&self, inst_id: &str) -> bool {
        self.collected.read().unwrap().get(inst_id) == Some(&true)
    }

    pub fn has_collected(&self, inst: &str) -> bool {
        self.collected.read().unwrap().contains_key(inst)
    }

    pub fn collection_ids(&self, include_stopped: bool) -> Vec<String> {
        self.collected
            .read()
            .unwrap()
            .iter()
            .filter(|(_, enabled)| include_stopped || **enabled)
            .map(|(id, _)| id.clone())
            .collect()
    }

    pub fn restore_stopped(&self, ids: Vec<String>) {
        self.collected
            .write()
            .unwrap()
            .extend(ids.into_iter().map(|i| (i, false)));
    }

    pub async fn change_collection(&self, inst: &str, enabled: bool) {
        let mut watching = self.watching.lock().await;
        self.collected
            .write()
            .unwrap()
            .insert(inst.to_owned(), enabled);
        // 临时和持续订阅共用同一频道。提升时移交所有权，避免过期清理误退订。
        watching.remove(inst);
        if !enabled {
            let _ = self.subs.send(SubUpdate::Remove(Sub::candle_1m(inst)));
        }
        self.source_cache
            .lock()
            .await
            .retain(|(id, _), _| id != inst);
        self.invalidate_history(inst).await;
    }

    pub fn subscribe_collection(&self, inst: &str) -> anyhow::Result<()> {
        self.subs.send(SubUpdate::Add(Sub::candle_1m(inst)))?;
        Ok(())
    }

    // 历史下载只对用户主动请求的分钟开放回测，不把临时 WS 缓存当作历史。
    pub async fn restore_downloads(&self) -> Result<()> {
        let rows: Vec<String> = sqlx::query_scalar(
            "SELECT inst_id FROM market.instrument i WHERE NOT (inst_id=ANY($1))
             AND EXISTS (SELECT 1 FROM market.candle_1m c WHERE c.inst_id=i.inst_id
                         AND source='download' AND is_closed)",
        )
        .bind(self.collection_ids(true))
        .fetch_all(&self.pool)
        .await?;
        self.downloaded.write().await.extend(rows);
        Ok(())
    }

    pub async fn downloaded(&self, inst: &str) -> bool {
        self.downloaded.read().await.contains(inst)
    }

    pub async fn record_download(&self, inst: &str) {
        self.downloaded.write().await.insert(inst.to_owned());
    }

    pub async fn invalidate_history(&self, inst: &str) {
        self.daily_cache.invalidate(inst).await;
    }

    pub async fn long_candles(
        &self,
        inst: &str,
        period: Timeframe,
        limit: i64,
        end: Option<DateTime<Utc>>,
    ) -> std::result::Result<Vec<Candle>, sqlx::Error> {
        self.daily_cache.candles(inst, period, limit, end).await
    }

    pub async fn tick_size(&self, inst_id: &str) -> Option<String> {
        self.instrument(inst_id)
            .await
            .map(|i| i.tick_sz.to_string())
    }

    pub async fn counterpart_available(&self, inst_id: &str) -> Option<bool> {
        let other = inst_id
            .strip_suffix("-SWAP")
            .map(str::to_string)
            .unwrap_or_else(|| format!("{inst_id}-SWAP"));
        if self.is_collected(&other) {
            return Some(true);
        }
        let c = self.catalog.read().await;
        c.fetched.map(|_| c.instruments.contains_key(&other))
    }

    /// 把目录里的产品属性补进库。失败只告警：它只影响回测口径的精度，
    /// 不该让"看个 K 线"失败。
    async fn upsert_instrument(&self, inst_id: &str) {
        let Some(inst) = self.instrument(inst_id).await else {
            return;
        };
        if let Err(e) = store::upsert_instruments(&self.pool, std::slice::from_ref(&inst)).await {
            warn!(%inst_id, err = %e, "临时标的产品属性写入失败");
        }
    }

    pub async fn instrument(&self, inst_id: &str) -> Option<Instrument> {
        let c = self.catalog.read().await;
        c.instruments.get(inst_id).cloned()
    }

    async fn catalog_ready(&self) -> bool {
        let c = self.catalog.read().await;
        !c.entries.is_empty() && c.fetched.is_some()
    }

    /// 保证目录可用。返回 `false` 表示拿不到（网络/代理问题）。
    pub(crate) async fn ensure_catalog(&self) -> bool {
        if self.catalog_fresh().await {
            return true;
        }
        // 冷启动和快速输入只能共用一次目录刷新；失败后短暂退避。
        let _refresh = self.catalog_refresh.lock().await;
        if self.catalog_fresh().await {
            return true;
        }
        {
            let c = self.catalog.read().await;
            if c.attempted
                .is_some_and(|at| at.elapsed() < Duration::from_secs(30))
            {
                return !c.entries.is_empty();
            }
        }
        self.catalog.write().await.attempted = Some(Instant::now());
        match self.fetch_catalog().await {
            Ok(()) => true,
            Err(e) => {
                // 拿不到就用旧目录：总比让搜索框整个不可用强
                let usable = self.catalog_ready().await;
                warn!(err = %e, 使用旧目录 = usable, "刷新交易目录失败");
                usable
            }
        }
    }

    async fn catalog_fresh(&self) -> bool {
        let c = self.catalog.read().await;
        !c.entries.is_empty() && c.fetched.is_some_and(|at| at.elapsed() < CATALOG_TTL)
    }

    async fn fetch_catalog(&self) -> Result<()> {
        let mut instruments = Vec::new();
        for ty in [InstType::Spot, InstType::Swap] {
            instruments.extend(self.rest.instruments(ty).await?);
        }
        self.seed_catalog(instruments).await;
        Ok(())
    }

    /// 复用启动时已下载的目录，首次切换临时标的无需再次下载整份产品表。
    pub async fn seed_catalog(&self, list: Vec<Instrument>) {
        let mut entries = Vec::new();
        let mut instruments = HashMap::new();
        for inst in list {
            let (base, quote) = split_id(&inst.inst_id);
            entries.push(SymbolEntry {
                inst_id: inst.inst_id.clone(),
                inst_type: inst.inst_type.as_okx().to_string(),
                base_ccy: if inst.base_ccy.is_empty() {
                    base
                } else {
                    inst.base_ccy.clone()
                },
                quote_ccy: if inst.quote_ccy.is_empty() {
                    quote
                } else {
                    inst.quote_ccy.clone()
                },
                state: inst.trade_status.clone(),
            });
            instruments.insert(inst.inst_id.clone(), inst);
        }
        let mut catalog = self.catalog.write().await;
        catalog.fetched = Some(Instant::now());
        catalog.entries = entries;
        catalog.instruments = instruments;
    }

    /// 搜索标的。空查询返回热门列表。
    pub async fn search(
        &self,
        query: &str,
        limit: usize,
    ) -> std::result::Result<Vec<SearchHit>, String> {
        if !self.ensure_catalog().await {
            return Err("拿不到交易所产品列表，检查网络或代理设置".into());
        }
        let c = self.catalog.read().await;
        Ok(symbols::search(&c.entries, query, limit)
            .into_iter()
            .map(|entry| {
                let inst = c.instruments.get(&entry.inst_id);
                SearchHit {
                    collected: self.is_collected(&entry.inst_id),
                    inst_id: entry.inst_id,
                    inst_type: entry.inst_type,
                    base_ccy: entry.base_ccy,
                    quote_ccy: entry.quote_ccy,
                    state: entry.state,
                    tick_sz: inst.map(|i| i.tick_sz.to_string()),
                    ct_val: inst.and_then(|i| i.ct_val).map(|d| d.to_string()),
                }
            })
            .collect())
    }

    /// 24h 行情快照（交易所口径），带 5 秒缓存。
    pub async fn ticker(&self, inst_id: &str) -> Option<TickerRow> {
        // 返回行情页时，闲置订阅可能已经释放；24h 轮询会重新订阅并续租。
        if let Err(error) = self.watch(inst_id).await {
            warn!(%inst_id, %error, "临时行情续订失败");
            return None;
        }
        {
            let mut cache = self.tickers.lock().await;
            cache.retain(|_, (at, _)| at.elapsed() < Duration::from_secs(120));
            if let Some((at, row)) = cache.get(inst_id) {
                if at.elapsed() < TICKER_TTL {
                    return Some(row.clone());
                }
            }
        }
        match self.rest.ticker(inst_id).await {
            Ok(Some(row)) => {
                self.tickers
                    .lock()
                    .await
                    .insert(inst_id.to_string(), (Instant::now(), row.clone()));
                Some(row)
            }
            Ok(None) => None,
            Err(e) => {
                warn!(%inst_id, err = %e, "获取 24h 行情失败");
                None
            }
        }
    }

    /// 标记"有人在看这个标的"，第一次会：补产品属性、加实时订阅、
    /// （永续）后台同步资金费率与保证金阶梯。
    pub async fn watch(&self, inst_id: &str) -> std::result::Result<(), String> {
        if self.is_collected(inst_id) {
            return Ok(());
        }
        if inst_id.trim().is_empty() {
            return Err("标的不能为空".into());
        }
        if let Some(at) = self.watching.lock().await.get_mut(inst_id) {
            *at = Instant::now();
            return Ok(());
        }

        // 先完成目录校验，再让其它请求复用这条订阅。
        if self.ensure_catalog().await && self.instrument(inst_id).await.is_none() {
            return Err(format!("OKX 没有标的 {inst_id}"));
        }

        let first = {
            let mut watching = self.watching.lock().await;
            if self.is_collected(inst_id) {
                return Ok(());
            }
            let now = Instant::now();
            let first = !watching.contains_key(inst_id);
            watching.insert(inst_id.to_string(), now);
            if first
                && self
                    .subs
                    .send(SubUpdate::Add(Sub::candle_1m(inst_id)))
                    .is_err()
            {
                warn!(%inst_id, "实时订阅通道已关闭，临时标的只有历史数据");
            }
            first
        };
        if !first {
            return Ok(());
        }

        self.upsert_instrument(inst_id).await;
        info!(%inst_id, "已加入临时订阅");

        // 永续的衍生数据：一次拉够最近 7 天，够界面显示"费率环境"了
        if inst_id.ends_with("-SWAP") {
            let rest = Arc::clone(&self.rest);
            let pool = self.pool.clone();
            let id = inst_id.to_string();
            tokio::spawn(async move {
                if let Err(e) = static_data::sync_funding(&rest, &pool, &id, 7).await {
                    warn!(%id, err = %e, "临时标的资金费率同步失败");
                }
                if let Err(e) = static_data::sync_tiers(&rest, &pool, &id).await {
                    warn!(%id, err = %e, "临时标的保证金阶梯同步失败");
                }
                if let Err(e) = static_data::sync_open_interest(&rest, &pool, &id).await {
                    warn!(%id, err = %e, "临时标的市场持仓采集失败");
                }
            });
        }

        Ok(())
    }

    /// 临时标的的 K 线：优先用交易所的原生周期（一次请求），
    /// OKX 没有的周期（7m、90m…）才取 1m 自己聚合。
    pub async fn candles(
        &self,
        inst_id: &str,
        period: Timeframe,
        limit: i64,
        end: Option<DateTime<Utc>>,
    ) -> std::result::Result<Vec<Candle>, String> {
        self.watch(inst_id).await?;
        let limit = limit.clamp(1, 300) as usize;
        let (base, ratio) = if period.okx_bar().is_some() {
            (period, 1)
        } else {
            period.aggregation_base()
        };
        let need = if base == period {
            limit as i64
        } else {
            (limit as i64 + 1) * ratio
        };
        let all = self
            .source_candles(inst_id, base, need, end, limit > 2)
            .await?;
        Ok(visible_aggregates(&all, period, base, limit))
    }

    async fn source_candles(
        &self,
        inst: &str,
        base: Timeframe,
        need: i64,
        end: Option<DateTime<Utc>>,
        viewing_history: bool,
    ) -> std::result::Result<Vec<Candle>, String> {
        let key = (inst.to_string(), base);
        let entry = self
            .source_cache
            .lock()
            .await
            .entry(key)
            .or_default()
            .clone();
        let mut cache = entry.lock().await;
        let desired = need.clamp(1, 300) as usize;
        let available: Vec<_> = cache
            .bars
            .iter()
            .filter(|b| end.map_or(true, |e| b.ts < e))
            .cloned()
            .collect();
        if let Some(end) = end {
            if available.len() >= desired
                || cache.exhausted_before.is_some_and(|before| end <= before)
            {
                return Ok(available);
            }
        } else {
            let ttl = Duration::from_secs(if viewing_history { 30 } else { 2 });
            if cache.fetched.is_some_and(|at| at.elapsed() < ttl)
                && (available.len() >= desired || cache.view_ready)
            {
                return Ok(available);
            }
        }
        let bar = base.okx_bar().ok_or("无法获取该周期的基础行情")?;
        // 一次只取一页基础周期，向左浏览时再延迟加载，避免切一次周期连续下载几十页。
        let incoming = if let Some(end) = end {
            self.rest
                .history_candles(
                    inst,
                    bar,
                    Some(end.timestamp_millis()),
                    desired.min(100) as u32,
                )
                .await
        } else {
            self.rest.candles(inst, bar, desired as u32).await
        }
        .map_err(|e| explain(e, inst))?;
        if let Some(end) = end {
            if incoming.is_empty() {
                cache.exhausted_before = Some(end);
            }
        } else {
            cache.fetched = Some(Instant::now());
            cache.view_ready |= desired == 300;
        }
        for candle in incoming {
            match cache.bars.binary_search_by_key(&candle.ts, |b| b.ts) {
                Ok(i) => cache.bars[i] = candle,
                Err(i) => cache.bars.insert(i, candle),
            }
        }
        let excess = cache.bars.len().saturating_sub(6000);
        cache.bars.drain(..excess);
        Ok(cache
            .bars
            .iter()
            .filter(|b| end.map_or(true, |e| b.ts < e))
            .cloned()
            .collect())
    }

    /// 周期清理无人观看的临时订阅；删除与重新加入在同一把锁下排序。
    pub async fn prune_watches(&self) {
        let mut watching = self.watching.lock().await;
        let mut cache = self.source_cache.lock().await;
        watching.retain(|id, at| {
            if at.elapsed() < WATCH_TTL {
                return true;
            }
            let _ = self.subs.send(SubUpdate::Remove(Sub::candle_1m(id)));
            cache.retain(|(inst, _), _| inst != id);
            info!(inst_id = %id, "已释放闲置临时订阅");
            false
        });
    }

    /// 当前正在被观看的永续标的（给持仓量轮询用）。
    pub async fn watched_perps(&self) -> Vec<String> {
        let watching = self.watching.lock().await;
        let now = Instant::now();
        watching
            .iter()
            .filter(|(id, at)| id.ends_with("-SWAP") && now.duration_since(**at) < WATCH_TTL)
            .map(|(id, _)| id.clone())
            .collect()
    }
}

fn visible_aggregates(
    all: &[Candle],
    period: Timeframe,
    base: Timeframe,
    limit: usize,
) -> Vec<Candle> {
    let first = all.first().map(|c| c.ts.timestamp());
    let latest_bucket = all
        .last()
        .and_then(|c| period.bucket_start(c.ts.timestamp()));
    let mut bars: Vec<_> = crate::api::aggregate_period(all, period, base)
        .into_iter()
        // 去掉历史窗口左端被截断的桶；刚上市品种仍显示正在形成的最后一根。
        .filter(|c| {
            first.is_some_and(|ts| c.ts.timestamp() >= ts)
                || latest_bucket == Some(c.ts.timestamp())
        })
        .collect();
    let excess = bars.len().saturating_sub(limit);
    bars.drain(..excess);
    bars
}

/// `BTC-USDT-SWAP` → (`BTC`, `USDT`)。OKX 的 instId 永远是 `基础-计价[-SWAP]`。
fn split_id(inst_id: &str) -> (String, String) {
    let mut parts = inst_id.split('-');
    let base = parts.next().unwrap_or_default().to_string();
    let quote = parts.next().unwrap_or_default().to_string();
    (base, quote)
}

/// 把交易所/网络错误翻成用户看得懂的一句话。
fn explain(error: AppError, inst_id: &str) -> String {
    match &error {
        AppError::Okx { code, msg } => {
            // 51001 = 产品不存在；51000 = 参数错误（比如现货查了永续的 instId）
            if code == "51001" || msg.contains("does not exist") {
                format!("OKX 没有标的 {inst_id}")
            } else {
                format!("OKX 返回 {code}：{msg}")
            }
        }
        _ => format!("获取 {inst_id} 行情失败：{error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newly_listed_product_keeps_a_partial_current_year_visible() {
        use chrono::TimeZone;
        let bars: Vec<_> = (8..=10)
            .map(|month| Candle {
                inst_id: "NEW-USDT".into(),
                ts: Utc.with_ymd_and_hms(2026, month, 1, 0, 0, 0).unwrap(),
                open: rust_decimal::Decimal::from(100),
                high: rust_decimal::Decimal::from(101),
                low: rust_decimal::Decimal::from(99),
                close: rust_decimal::Decimal::from(100),
                vol: rust_decimal::Decimal::ONE,
                vol_ccy: None,
                vol_quote: None,
                is_closed: true,
                source: server_core::types::CandleSource::Rest,
            })
            .collect();
        let year = visible_aggregates(&bars, Timeframe::Year, Timeframe::Month, 300);
        assert_eq!(year.len(), 1);
        assert!(!year[0].is_closed, "年线不足一年时只能作为未完成 K 线展示");
        assert_eq!(year[0].vol, rust_decimal::Decimal::from(3));
    }

    fn test_hub(base: &str) -> (Hub, mpsc::UnboundedReceiver<SubUpdate>) {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(20))
            .connect_lazy("postgres://test@127.0.0.1:1/test")
            .unwrap();
        let (tx, rx) = mpsc::unbounded_channel();
        (
            Hub::new(pool, Arc::new(OkxRest::new(base).unwrap()), tx, vec![]),
            rx,
        )
    }

    #[tokio::test]
    async fn promoting_a_quote_transfers_its_subscription_until_stopped() {
        let (hub, mut updates) = test_hub("http://127.0.0.1:1");
        let id = "ETH-USDT";
        hub.watching
            .lock()
            .await
            .insert(id.into(), Instant::now() - WATCH_TTL);
        hub.change_collection(id, true).await;
        hub.subscribe_collection(id).unwrap();
        assert_eq!(
            updates.try_recv().unwrap(),
            SubUpdate::Add(Sub::candle_1m(id))
        );
        hub.prune_watches().await;
        assert!(hub.is_collected(id));
        assert!(updates.try_recv().is_err());
        hub.change_collection(id, false).await;
        assert_eq!(
            updates.try_recv().unwrap(),
            SubUpdate::Remove(Sub::candle_1m(id))
        );
        assert!(!hub.is_collected(id));
        assert!(hub.has_collected(id));
    }

    #[tokio::test]
    async fn idle_watches_unsubscribe_and_active_watches_are_renewed() {
        let (hub, mut rx) = test_hub("http://127.0.0.1:1");
        hub.watching.lock().await.extend([
            (
                "ETH-USDT".into(),
                Instant::now() - WATCH_TTL - Duration::from_secs(1),
            ),
            (
                "SOL-USDT".into(),
                Instant::now() - WATCH_TTL - Duration::from_secs(1),
            ),
        ]);
        hub.source_cache
            .lock()
            .await
            .insert(("ETH-USDT".into(), Timeframe::M1), Arc::default());
        hub.watch("SOL-USDT").await.unwrap();
        hub.prune_watches().await;
        assert_eq!(
            rx.try_recv().unwrap(),
            SubUpdate::Remove(Sub::candle_1m("ETH-USDT"))
        );
        assert!(rx.try_recv().is_err());
        assert!(!hub
            .source_cache
            .lock()
            .await
            .contains_key(&("ETH-USDT".into(), Timeframe::M1)));
        assert!(hub.watching.lock().await.contains_key("SOL-USDT"));
    }

    #[tokio::test]
    async fn custom_period_refresh_reuses_history_and_omits_a_partial_prefix() {
        use axum::{extract::Query, routing::get, Json, Router};
        use std::sync::atomic::{AtomicUsize, Ordering};
        let history_calls = Arc::new(AtomicUsize::new(0));
        let rows: Arc<Vec<serde_json::Value>> = Arc::new(
            (0..1400)
                .map(|i| {
                    serde_json::json!([
                        ((4200_i64 + i * 60) * 1000).to_string(),
                        "100",
                        "101",
                        "99",
                        "100",
                        "1",
                        "1",
                        "100",
                        "1"
                    ])
                })
                .collect(),
        );
        let recent = Arc::clone(&rows);
        let history = Arc::clone(&rows);
        let calls = Arc::clone(&history_calls);
        let router = Router::new()
            .route("/api/v5/market/candles", get(move |Query(q): Query<HashMap<String,String>>| {
                let rows = Arc::clone(&recent);
                async move {
                    let n: usize = q["limit"].parse().unwrap();
                    Json(serde_json::json!({"code":"0", "data": rows.iter().rev().take(n).collect::<Vec<_>>()}))
                }
            }))
            .route("/api/v5/market/history-candles", get(move |Query(q): Query<HashMap<String,String>>| {
                let rows = Arc::clone(&history);
                let calls = Arc::clone(&calls);
                async move {
                    calls.fetch_add(1, Ordering::Relaxed);
                    let end: i64 = q["after"].parse().unwrap();
                    let n: usize = q["limit"].parse().unwrap();
                    let page: Vec<_> = rows.iter().rev().filter(|row| row[0].as_str().unwrap().parse::<i64>().unwrap() < end).take(n).collect();
                    Json(serde_json::json!({"code":"0", "data":page}))
                }
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let (hub, _rx) = test_hub(&base);
        hub.watching
            .lock()
            .await
            .insert("ETH-USDT".into(), Instant::now());
        let first = hub
            .candles("ETH-USDT", Timeframe::Minutes(7), 300, None)
            .await
            .unwrap();
        assert!(first.len() > 30);
        assert!(first
            .iter()
            .all(|bar| bar.is_closed && bar.vol == rust_decimal::Decimal::from(7)));
        let before = history_calls.load(Ordering::Relaxed);
        assert_eq!(before, 0, "首次切换只取一页基础行情");
        let tail = hub
            .candles("ETH-USDT", Timeframe::Minutes(7), 2, None)
            .await
            .unwrap();
        assert_eq!(first.last().unwrap().ts, tail.last().unwrap().ts);
        assert_eq!(
            history_calls.load(Ordering::Relaxed),
            before,
            "末尾刷新不应重复下载历史"
        );
        server.abort();
    }

    #[test]
    fn unknown_product_is_reported_as_missing_not_as_a_network_error() {
        let msg = explain(
            AppError::Okx {
                code: "51001".into(),
                msg: "Instrument ID does not exist".into(),
            },
            "FOO-USDT",
        );
        assert_eq!(msg, "OKX 没有标的 FOO-USDT");
    }

    #[test]
    fn instid_is_split_into_base_and_quote() {
        assert_eq!(split_id("BTC-USDT"), ("BTC".into(), "USDT".into()));
        assert_eq!(
            split_id("XAU-USDT-SWAP"),
            ("XAU".into(), "USDT".into()),
            "多段 instId 只看前两段"
        );
    }

    #[test]
    fn other_exchange_errors_keep_the_code_and_message() {
        let msg = explain(
            AppError::Okx {
                code: "50011".into(),
                msg: "Too many requests".into(),
            },
            "BTC-USDT",
        );
        assert!(
            msg.contains("50011") && msg.contains("Too many requests"),
            "{msg}"
        );
    }
}
