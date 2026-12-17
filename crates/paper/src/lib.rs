//! 本地盘口模拟。所有撮合以 Decimal 计价，时钟由运行器显式传入，便于重放验证。
use rust_decimal::prelude::Signed;
use rust_decimal::Decimal as D;
pub use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};

pub const MAX_CLOCK_SAMPLE_RTT_MS: u64 = 1000;
pub const MAX_CLOCK_UNCERTAINTY_MS: u64 = 500;

/// The complete certified UTC interval must satisfy the existing freshness
/// window. A less precise clock must not make an older quote or signal usable.
pub fn timestamp_is_fresh(timestamp: i64, now: i64, max_age_ms: u64, uncertainty_ms: u64) -> bool {
    if uncertainty_ms > MAX_CLOCK_UNCERTAINTY_MS {
        return false;
    }
    let age = now.saturating_sub(timestamp);
    let uncertainty = uncertainty_ms as i64;
    age.saturating_sub(uncertainty) >= -250
        && age.saturating_add(uncertainty) <= max_age_ms.min(i64::MAX as u64) as i64
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Config {
    #[serde(default = "local_execution")]
    pub execution: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_name: Option<String>,
    #[serde(default)]
    pub live_confirmed: bool,
    pub inst: String,
    pub capital: D,
    pub fee_bps: D,
    pub latency_ms: u64,
    pub max_age_ms: u64,
    #[serde(default)]
    pub strategy: Option<StrategySpec>,
    #[serde(default = "one")]
    pub leverage: D,
    #[serde(default = "yes")]
    pub include_funding: bool,
    #[serde(default = "yes")]
    pub allow_liquidation: bool,
    #[serde(default = "yes")]
    pub use_position_tiers: bool,
    #[serde(default = "mmr")]
    pub maintenance_margin_ratio: D,
}
fn local_execution() -> String {
    "local".into()
}
fn one() -> D {
    D::ONE
}
fn yes() -> bool {
    true
}
fn mmr() -> D {
    D::new(5, 3)
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StrategySpec {
    pub name: String,
    pub timeframe: String,
    pub event_mode: String,
    pub parameters: serde_json::Value,
    #[serde(default)]
    pub run_id: Option<String>,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            execution: local_execution(),
            profile_id: None,
            account_name: None,
            live_confirmed: false,
            inst: "BTC-USDT".into(),
            capital: D::from(10000),
            fee_bps: D::from(5),
            latency_ms: 50,
            max_age_ms: 1000,
            strategy: None,
            leverage: D::ONE,
            include_funding: true,
            allow_liquidation: true,
            use_position_tiers: true,
            maintenance_margin_ratio: mmr(),
        }
    }
}
impl Config {
    pub fn validate(&self) -> Result<(), String> {
        if !matches!(self.execution.as_str(), "local" | "okx_demo" | "okx_live") {
            return Err("执行环境只支持 local / okx_demo / okx_live".into());
        }
        if self.execution == "okx_live" && (!self.live_confirmed || self.profile_id.is_none()) {
            return Err("实盘运行须明确选择账户并确认使用真实资金".into());
        }
        if self.profile_id.as_ref().is_some_and(|id| {
            !matches!(id.len(), 16 | 32) || !id.bytes().all(|b| b.is_ascii_hexdigit())
        }) {
            return Err("账户标识无效".into());
        }
        if self.capital <= D::ZERO || self.capital > D::from(1_000_000_000u64) {
            return Err("初始资金须为 0–10 亿 USDT".into());
        }
        if self.fee_bps < D::ZERO || self.fee_bps > D::from(100) {
            return Err("手续费须为 0–100 bps".into());
        }
        if self.latency_ms > 1000 || !(200..=2000).contains(&self.max_age_ms) {
            return Err("执行延迟须 ≤1000ms，行情时限须为 200–2000ms".into());
        }
        if self.leverage < D::ONE
            || self.leverage > D::from(1000)
            || self.maintenance_margin_ratio < D::ZERO
            || self.maintenance_margin_ratio >= D::ONE
        {
            return Err("杠杆或维持保证金率不合法".into());
        }
        Ok(())
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Product {
    pub inst: String,
    pub swap: bool,
    pub maintenance_rate: D,
    #[serde(default = "max_cap")]
    pub max_position_usdt: D,
    #[serde(default = "one")]
    pub max_leverage: D,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Level {
    pub price: D,
    pub size: D,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Book {
    pub exchange_ms: i64,
    pub received_ms: i64,
    pub received_tick: u64,
    pub sequence: i64,
    pub bids: Vec<Level>,
    pub asks: Vec<Level>,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Buy,
    Sell,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OrderRequest {
    pub client_order_id: String,
    pub side: Side,
    pub size: D,
    pub limit: Option<D>,
    #[serde(default)]
    pub reduce_only: bool,
    #[serde(default)]
    pub signal_ms: Option<i64>,
    #[serde(default)]
    pub close_all: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Order {
    pub request: OrderRequest,
    pub submitted_ms: i64,
    pub submitted_tick: u64,
    pub due_tick: u64,
    pub status: String,
    pub filled: D,
    pub average: D,
    pub fee: D,
    pub reason: String,
    pub quote_age_ms: Option<i64>,
    pub execution_us: u64,
    pub completion_ms: Option<u64>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountState {
    pub cash: D,
    pub position_cost_usdt: D,
    pub position: D,
    pub average_entry: D,
    pub equity: D,
    pub mark_price: D,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Fill {
    #[serde(default)]
    pub sequence: u64,
    pub order_id: String,
    pub timestamp_ms: i64,
    pub side: Side,
    pub price: D,
    pub size: D,
    pub fee: D,
    pub quote_ms: i64,
    #[serde(default)]
    pub realized_pnl: Option<D>,
    #[serde(default)]
    pub account_after: Option<AccountState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_book: Option<Book>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Snapshot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive: Option<ArchiveStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub okx_push: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exchange: Option<serde_json::Value>,
    #[serde(default)]
    pub recovery_warning: Option<String>,
    #[serde(default)]
    pub legacy_units: bool,
    #[serde(default)]
    pub unit: String,
    #[serde(default)]
    pub position_cost_usdt: D,
    pub id: String,
    pub config: Config,
    pub product: Product,
    pub running: bool,
    pub connected: bool,
    pub tradable: bool,
    pub reason: String,
    pub now_ms: i64,
    pub book: Option<Book>,
    pub quote_age_ms: Option<i64>,
    pub transport_p50_ms: Option<i64>,
    pub transport_p95_ms: Option<i64>,
    pub engine_p95_us: Option<u64>,
    pub completion_p95_ms: Option<u64>,
    pub cash: D,
    pub equity: D,
    pub position: D,
    pub average_entry: D,
    pub unrealized: D,
    pub realized: D,
    pub fees: D,
    pub orders: Vec<Order>,
    pub fills: Vec<Fill>,
    pub revision: u64,
    #[serde(default)]
    pub fill_count: u64,
    #[serde(default)]
    pub clock_offset_ms: Option<i64>,
    #[serde(default)]
    pub clock_uncertainty_ms: Option<u64>,
    #[serde(default)]
    pub clock_rate: Option<f64>,
    pub settled_funding: D,
    pub mark_price: Option<D>,
    pub funding_pending: bool,
    #[serde(default)]
    pub fundings: Vec<FundingSettlement>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FundingSettlement {
    pub time_ms: i64,
    pub rate: D,
    pub payment: D,
    #[serde(default)]
    pub account_after: Option<AccountState>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ArchiveStatus {
    pub processed: u64,
    pub persisted: u64,
    pub error: Option<String>,
}

pub struct Engine {
    pub clock_rate: Option<f64>,
    pub clock_offset_ms: Option<i64>,
    pub clock_uncertainty_ms: Option<u64>,
    pub opened_ms: i64,
    pub id: String,
    pub config: Config,
    pub product: Product,
    pub running: bool,
    pub connected: bool,
    pub book: Option<Book>,
    pub cash: D,
    pub position: D,
    pub average_entry: D,
    pub realized: D,
    pub fees: D,
    pub orders: Vec<Order>,
    pub fills: Vec<Fill>,
    pub revision: u64,
    pub settled_funding: D,
    fundings: Vec<FundingSettlement>,
    pub blocked: Option<String>,
    delays: VecDeque<i64>,
    marks: VecDeque<(i64, D)>,
    funding_time: Option<i64>,
    pub pending_funding: Option<(i64, D, D)>,
    last_funding: i64,
    liquidating: bool,
    last_liquidation_sequence: i64,
    consumed_bids: HashMap<D, D>,
    consumed_asks: HashMap<D, D>,
}
fn percentile<T: Ord + Copy>(values: impl Iterator<Item = T>, percentile: usize) -> Option<T> {
    let mut v: Vec<T> = values.collect();
    v.sort();
    if v.is_empty() {
        None
    } else {
        Some(
            v[((v.len() * percentile).div_ceil(100))
                .saturating_sub(1)
                .min(v.len() - 1)],
        )
    }
}
impl Engine {
    pub fn new(id: String, config: Config, product: Product) -> Result<Self, String> {
        config.validate()?;
        if config.leverage > product.max_leverage || (!product.swap && config.leverage != D::ONE) {
            return Err("脚本杠杆超过当前产品支持范围".into());
        }
        if config.inst != product.inst
            || product.maintenance_rate < D::ZERO
            || product.maintenance_rate >= D::ONE
            || product.max_position_usdt <= D::ZERO
        {
            return Err("价格或 USDT 风险参数不合法".into());
        }
        let cash = config.capital;
        Ok(Self {
            opened_ms: 0,
            clock_offset_ms: None,
            clock_uncertainty_ms: None,
            clock_rate: None,
            id,
            config,
            product,
            running: true,
            connected: false,
            book: None,
            cash,
            position: D::ZERO,
            average_entry: D::ZERO,
            realized: D::ZERO,
            fees: D::ZERO,
            orders: vec![],
            fills: vec![],
            revision: 0,
            settled_funding: D::ZERO,
            fundings: vec![],
            blocked: None,
            delays: VecDeque::new(),
            marks: VecDeque::new(),
            funding_time: None,
            pending_funding: None,
            last_funding: 0,
            liquidating: false,
            last_liquidation_sequence: -1,
            consumed_bids: HashMap::new(),
            consumed_asks: HashMap::new(),
        })
    }
    pub fn disconnect(&mut self) {
        self.connected = false;
        for o in &mut self.orders {
            if o.status == "pending" {
                o.status = "rejected".into();
                o.reason = "行情连接中断".into();
            }
        }
        self.revision += 1;
    }
    pub fn on_book(&mut self, mut book: Book) {
        // 快照不依赖增量回放。相同序号不能补回已被本地成交消耗的流动性。
        if self.connected
            && self
                .book
                .as_ref()
                .is_some_and(|b| book.sequence <= b.sequence || book.exchange_ms < b.exchange_ms)
        {
            return;
        }
        if !valid_book(&book) {
            self.disconnect();
            return;
        }
        self.connected = true;
        self.delays.push_back(book.received_ms - book.exchange_ms);
        if self.delays.len() > 512 {
            self.delays.pop_front();
        }
        // 外部盘口看不到模拟成交：保守保留本账户已消耗量，直到该价位离开五档。
        for (levels, used) in [
            (&mut book.bids, &mut self.consumed_bids),
            (&mut book.asks, &mut self.consumed_asks),
        ] {
            used.retain(|price, _| levels.iter().any(|l| l.price == *price && l.size > D::ZERO));
            for level in levels {
                level.size =
                    (level.size - used.get(&level.price).copied().unwrap_or(D::ZERO)).max(D::ZERO);
            }
        }
        self.book = Some(book);
    }
    pub fn reason(&self, now: i64, tick: u64) -> Option<String> {
        if !self.running {
            return Some("模拟已停止".into());
        }
        if let Some(reason) = &self.blocked {
            return Some(reason.clone());
        }
        if self.liquidating {
            return Some("触发风险平仓，会话不再接受新订单".into());
        }
        let uncertainty = self.clock_uncertainty_ms.unwrap_or(0);
        if uncertainty > MAX_CLOCK_UNCERTAINTY_MS {
            return Some("校时误差超限，等待重新校准".into());
        }
        if self.product.swap {
            let Some((ts, _)) = self.marks.back() else {
                return Some("等待永续标记价格".into());
            };
            if !timestamp_is_fresh(*ts, now, 10000, uncertainty) {
                return Some("标记价格过期或时钟异常，暂停成交".into());
            }
            if self.config.include_funding && self.funding_time.is_none() {
                return Some("等待交易所资金费时间表".into());
            }
            if self.config.include_funding
                && (self.pending_funding.is_some()
                    || self.funding_time.is_some_and(|t| {
                        t <= now.saturating_add(uncertainty as i64) && t > self.last_funding
                    }))
            {
                return Some("资金费结算确认中，暂停成交".into());
            }
        }
        if !self.connected {
            return Some("等待盘口连接".into());
        }
        let Some(b) = &self.book else {
            return Some("等待新盘口".into());
        };
        let age = now.saturating_sub(b.exchange_ms);
        if age.saturating_sub(uncertainty as i64) < -250 || now < b.received_ms - 250 {
            return Some("盘口时间与校时误差范围不匹配，等待校准".into());
        }
        if !timestamp_is_fresh(b.exchange_ms, now, self.config.max_age_ms, uncertainty)
            || tick.saturating_sub(b.received_tick) > self.config.max_age_ms
        {
            return Some(format!(
                "盘口新鲜度不足，暂停成交（报价年龄 {age}ms，校时误差 ±{uncertainty}ms）"
            ));
        }
        None
    }
    pub fn submit(&mut self, req: OrderRequest, now: i64, tick: u64) -> Result<Order, String> {
        if req.client_order_id.is_empty()
            || req.client_order_id.len() > 64
            || !req
                .client_order_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err("client_order_id 须为 1–64 位字母、数字、横线或下划线".into());
        }
        if let Some(old) = self
            .orders
            .iter()
            .find(|o| o.request.client_order_id == req.client_order_id)
        {
            return if old.request == req {
                Ok(old.clone())
            } else {
                Err("订单幂等键已用于不同的请求".into())
            };
        }
        // 有界会话保证全部幂等键保留，不因裁剪历史而让重发变成重复成交。
        if self.orders.len() >= 10000 {
            return Err("本会话已达 10000 单，请结束并新建会话".into());
        }
        let reason = if req.close_all && !req.reduce_only {
            Some("全额平仓必须为只减仓订单".into())
        } else if req.size <= D::ZERO || req.size > D::from(1_000_000_000) {
            Some("USDT 下单金额须为正且不超过 10 亿".into())
        } else if req
            .limit
            .is_some_and(|p| p <= D::ZERO || p > D::from(1_000_000_000))
        {
            Some("限价不符合产品价格精度".into())
        } else if req.signal_ms.is_some_and(|ts| {
            !timestamp_is_fresh(
                ts,
                now,
                self.config.max_age_ms,
                self.clock_uncertainty_ms.unwrap_or(0),
            )
        }) {
            Some("策略信号过期或时钟异常".into())
        } else {
            self.reason(now, tick)
        };
        let order = Order {
            request: req,
            submitted_ms: now,
            submitted_tick: tick,
            due_tick: tick + self.config.latency_ms,
            status: if reason.is_some() {
                "rejected"
            } else {
                "pending"
            }
            .into(),
            filled: D::ZERO,
            average: D::ZERO,
            fee: D::ZERO,
            reason: reason.unwrap_or_default(),
            quote_age_ms: None,
            execution_us: 0,
            completion_ms: None,
        };
        self.orders.push(order.clone());
        self.revision += 1;
        Ok(order)
    }
    pub fn cancel(&mut self, id: &str) -> Result<(), String> {
        let o = self
            .orders
            .iter_mut()
            .find(|o| o.request.client_order_id == id)
            .ok_or("订单不存在")?;
        if o.status == "pending" {
            o.status = "canceled".into();
            o.reason = "用户撤单".into();
            self.revision += 1;
        }
        Ok(())
    }
    pub fn stop(&mut self) {
        self.running = false;
        for o in &mut self.orders {
            if o.status == "pending" {
                o.status = "canceled".into();
                o.reason = "会话停止".into();
            }
        }
        self.revision += 1;
    }
    pub fn due(&mut self, now: i64, tick: u64) -> bool {
        let mut settlement_changed = false;
        if self.product.swap {
            if let Some(time) = self
                .funding_time
                .filter(|t| self.config.include_funding && *t <= now && *t > self.last_funding)
            {
                if self.pending_funding.is_none() {
                    let price = self
                        .marks
                        .iter()
                        .rev()
                        .find(|(ts, _)| *ts <= time && time - *ts <= 10000)
                        .map(|(_, p)| *p);
                    if let Some(price) = price {
                        self.pending_funding = Some((time, self.exposure_at(price), price));
                        self.revision += 1;
                        settlement_changed = true;
                    }
                }
            }
            if self.config.allow_liquidation && self.position != D::ZERO {
                if let Some((ts, mark)) = self.marks.back().copied().filter(|(ts, _)| {
                    timestamp_is_fresh(*ts, now, 10000, self.clock_uncertainty_ms.unwrap_or(0))
                }) {
                    let _ = ts;
                    let equity = self.cash + self.unrealized_at(mark);
                    if equity
                        <= self.exposure_at(mark).abs()
                            * ((if self.config.use_position_tiers {
                                self.product.maintenance_rate
                            } else {
                                self.config.maintenance_margin_ratio
                            }) + self.config.fee_bps / D::from(10000))
                    {
                        self.liquidating = true;
                    }
                }
            }
            if self.liquidating
                && self.blocked.is_none()
                && self.connected
                && self.book.as_ref().is_some_and(|b| {
                    b.sequence != self.last_liquidation_sequence
                        && timestamp_is_fresh(
                            b.exchange_ms,
                            now,
                            self.config.max_age_ms,
                            self.clock_uncertainty_ms.unwrap_or(0),
                        )
                        && tick.saturating_sub(b.received_tick) <= self.config.max_age_ms
                })
            {
                self.last_liquidation_sequence = self.book.as_ref().unwrap().sequence;
                let req = OrderRequest {
                    client_order_id: format!("liquidation-{}", self.orders.len()),
                    side: if self.position > D::ZERO {
                        Side::Sell
                    } else {
                        Side::Buy
                    },
                    size: self.position.abs(),
                    limit: None,
                    reduce_only: true,
                    signal_ms: None,
                    close_all: true,
                };
                let mut order = Order {
                    request: req,
                    submitted_ms: now,
                    submitted_tick: tick,
                    due_tick: tick,
                    status: "pending".into(),
                    filled: D::ZERO,
                    average: D::ZERO,
                    fee: D::ZERO,
                    reason: String::new(),
                    quote_age_ms: None,
                    execution_us: 0,
                    completion_ms: Some(0),
                };
                self.execute(&mut order, now);
                order.reason = "标记价格触发风险平仓".into();
                self.orders.push(order);
                self.revision += 1;
                if self.position == D::ZERO {
                    self.stop();
                    self.blocked = Some("已风险平仓，会话结束".into());
                }
                settlement_changed = true;
            }
        }
        let ids: Vec<usize> = self
            .orders
            .iter()
            .enumerate()
            .filter(|(_, o)| o.status == "pending" && o.due_tick <= tick)
            .map(|(i, _)| i)
            .collect();
        let changed = !ids.is_empty() || settlement_changed;
        for i in ids {
            let start = std::time::Instant::now();
            let mut order = self.orders[i].clone();
            if tick.saturating_sub(order.due_tick) > self.config.max_age_ms {
                order.status = "rejected".into();
                order.reason = "执行队列延迟超限".into();
            } else if order.request.signal_ms.is_some_and(|ts| {
                !timestamp_is_fresh(
                    ts,
                    now,
                    self.config.max_age_ms,
                    self.clock_uncertainty_ms.unwrap_or(0),
                )
            }) {
                order.status = "rejected".into();
                order.reason = "策略信号在执行前已过期".into();
            } else if let Some(reason) = self.reason(now, tick) {
                order.status = "rejected".into();
                order.reason = reason;
            } else {
                self.execute(&mut order, now);
            }
            order.execution_us = start.elapsed().as_micros() as u64;
            order.completion_ms = Some(tick.saturating_sub(order.submitted_tick));
            self.orders[i] = order;
            self.revision += 1;
        }
        changed
    }
    /// 仓位账本保存建仓 USDT 成本；现值和盈亏只按价格比率计算。
    pub fn exposure_at(&self, price: D) -> D {
        if self.position == D::ZERO || self.average_entry == D::ZERO {
            D::ZERO
        } else {
            self.position * price / self.average_entry
        }
    }
    fn unrealized_at(&self, price: D) -> D {
        self.exposure_at(price) - self.position
    }
    fn execute(&mut self, o: &mut Order, now: i64) {
        let b = self.book.as_ref().unwrap();
        o.quote_age_ms = Some(now - b.exchange_ms);
        let quote_ms = b.exchange_ms;
        let mut levels = if o.request.side == Side::Buy {
            b.asks.clone()
        } else {
            b.bids.clone()
        };
        let sign = if o.request.side == Side::Buy {
            D::ONE
        } else {
            -D::ONE
        };
        let mut remaining = o.request.size;
        let mut equivalent = D::ZERO;
        for level in &mut levels {
            if o.request.limit.is_some_and(|p| {
                if sign > D::ZERO {
                    level.price > p
                } else {
                    level.price < p
                }
            }) {
                break;
            }
            let exposure = self.exposure_at(level.price);
            let old = self.position;
            let old_avg = self.average_entry;
            if o.request.close_all {
                remaining = exposure.abs();
            }
            let reducing = if old * sign < D::ZERO {
                exposure.abs()
            } else {
                D::ZERO
            };
            let mut amount = remaining.min(level.size);
            if o.request.reduce_only {
                if reducing == D::ZERO {
                    break;
                }
                amount = amount.min(reducing);
            }
            if !self.product.swap && sign < D::ZERO {
                amount = amount.min(exposure.max(D::ZERO));
            }
            let rate = self.config.fee_bps / D::from(10000);
            let capacity = if !self.product.swap && sign > D::ZERO {
                self.cash / (D::ONE + rate)
            } else if self.product.swap {
                let free = self.cash + self.unrealized_at(level.price)
                    - exposure.abs() / self.config.leverage;
                reducing + free.max(D::ZERO) / (D::ONE / self.config.leverage + rate)
            } else {
                amount
            };
            amount = amount
                .min(capacity.max(D::ZERO))
                .min(reducing + (self.product.max_position_usdt - exposure.abs()).max(D::ZERO));
            if amount <= D::ZERO {
                continue;
            }
            let closing = amount.min(reducing);
            let closed_cost = if closing == D::ZERO {
                D::ZERO
            } else if closing == reducing {
                old.abs()
            } else {
                closing * old_avg / level.price
            };
            let pnl = (closing - closed_cost) * old.signum();
            let retained = old.abs() - closed_cost;
            let opening = amount - closing;
            if closing > D::ZERO {
                self.position = old.signum() * retained;
            }
            if opening > D::ZERO {
                let retained = if closing > D::ZERO {
                    D::ZERO
                } else {
                    old.abs()
                };
                let denominator = if retained > D::ZERO {
                    retained / old_avg
                } else {
                    D::ZERO
                } + opening / level.price;
                self.average_entry = (retained + opening) / denominator;
                self.position = sign * (retained + opening);
            } else if self.position == D::ZERO {
                self.average_entry = D::ZERO;
            }
            let fee = amount * rate;
            if self.product.swap {
                self.cash += pnl - fee;
            } else {
                self.cash -= sign * amount + fee;
            }
            self.realized += pnl;
            self.fees += fee;
            let used = if sign > D::ZERO {
                &mut self.consumed_asks
            } else {
                &mut self.consumed_bids
            };
            *used.entry(level.price).or_insert(D::ZERO) += amount;
            o.filled += amount;
            o.fee += fee;
            equivalent += amount / level.price;
            remaining -= amount;
            level.size -= amount;
            let valuation = if self.product.swap {
                self.marks.back().map(|(_, p)| *p).unwrap_or(level.price)
            } else {
                self.book
                    .as_ref()
                    .map(|b| b.bids[0].price)
                    .unwrap_or(level.price)
            };
            let account_after = Some(self.account_state(valuation));
            self.fills.push(Fill {
                sequence: self.fills.len() as u64 + 1,
                order_id: o.request.client_order_id.clone(),
                timestamp_ms: now,
                side: o.request.side,
                price: level.price,
                size: amount,
                fee,
                quote_ms,
                realized_pnl: Some(pnl),
                account_after,
                execution_book: self.book.clone(),
            });
            if o.request.close_all && self.position == D::ZERO {
                remaining = D::ZERO;
                break;
            }
            if !o.request.close_all && remaining <= D::ZERO {
                break;
            }
        }
        if o.request.side == Side::Buy {
            self.book.as_mut().unwrap().asks = levels;
        } else {
            self.book.as_mut().unwrap().bids = levels;
        }
        o.average = if o.filled > D::ZERO {
            o.filled / equivalent
        } else {
            D::ZERO
        };
        o.status = if remaining == D::ZERO {
            "filled"
        } else if o.filled > D::ZERO {
            "partially_filled_canceled"
        } else {
            "canceled"
        }
        .into();
        if remaining > D::ZERO {
            o.reason = "IOC 余款撤销：可见 USDT 深度、可用资金或持仓不足".into();
        }
    }
    pub fn funding(&mut self, rate: D, price: D) {
        let payment = self.exposure_at(price) * rate;
        self.cash -= payment;
        self.settled_funding += payment;
        self.revision += 1;
    }
    pub fn on_mark(&mut self, ts: i64, price: D) {
        if price <= D::ZERO
            || price > D::from(1_000_000_000)
            || self.marks.back().is_some_and(|(old, _)| ts <= *old)
        {
            return;
        }
        self.marks.push_back((ts, price));
        if self.marks.len() > 1024 {
            self.marks.pop_front();
        }
    }
    pub fn on_funding_time(&mut self, time: i64) {
        if self.funding_time.is_none() && time <= self.opened_ms {
            self.last_funding = time;
        }
        // 未结算的旧周期不能被新推送覆盖。
        if self.funding_time.is_none() || self.funding_time.is_some_and(|t| t <= self.last_funding)
        {
            self.funding_time = Some(time);
        }
    }
    pub fn settle_funding(&mut self, time: i64, rate: D) -> bool {
        let Some((pending, position, price)) = self.pending_funding else {
            return false;
        };
        if pending != time || rate.abs() > D::ONE {
            return false;
        }
        let payment = position * rate;
        self.cash -= payment;
        self.settled_funding += payment;
        self.last_funding = time;
        self.fundings.push(FundingSettlement {
            time_ms: time,
            rate,
            payment,
            account_after: Some(self.account_state(price)),
        });
        self.pending_funding = None;
        self.revision += 1;
        true
    }
    fn account_state(&self, price: D) -> AccountState {
        AccountState {
            cash: self.cash,
            position_cost_usdt: self.position,
            position: self.exposure_at(price),
            average_entry: self.average_entry,
            equity: self.cash
                + if self.product.swap {
                    self.unrealized_at(price)
                } else {
                    self.exposure_at(price)
                },
            mark_price: price,
        }
    }

    pub fn funding_history(&self) -> &[FundingSettlement] {
        &self.fundings
    }

    pub fn archive_snapshot(&self, now: i64, tick: u64) -> Snapshot {
        let mut snapshot = self.snapshot(now, tick);
        // API 的窗口用于实时传输；磁盘交易账本保留整个会话。
        snapshot.book = None;
        snapshot.orders = self.orders.iter().rev().cloned().collect();
        snapshot.fills = self.fills.iter().rev().cloned().collect();
        snapshot.fundings = self.fundings.iter().rev().cloned().collect();
        snapshot
    }

    pub fn snapshot(&self, now: i64, tick: u64) -> Snapshot {
        let price = self
            .book
            .as_ref()
            .map(|b| {
                if self.position >= D::ZERO {
                    b.bids[0].price
                } else {
                    b.asks[0].price
                }
            })
            .unwrap_or(self.average_entry);
        let valuation = if self.product.swap {
            self.marks.back().map(|(_, p)| *p).unwrap_or(price)
        } else {
            price
        };
        let unrealized = self.unrealized_at(valuation);
        let equity = if self.product.swap {
            self.cash + unrealized
        } else {
            self.cash + self.exposure_at(price)
        };
        let reason = self.reason(now, tick);
        Snapshot {
            archive: None,
            okx_push: None,
            exchange: None,
            recovery_warning: None,
            legacy_units: false,
            unit: "USDT".into(),
            position_cost_usdt: self.position,
            id: self.id.clone(),
            config: self.config.clone(),
            product: self.product.clone(),
            running: self.running,
            connected: self.connected,
            tradable: reason.is_none(),
            reason: reason.unwrap_or_else(|| "盘口正常".into()),
            now_ms: now,
            book: self.book.clone(),
            quote_age_ms: self.book.as_ref().map(|b| now - b.exchange_ms),
            transport_p50_ms: percentile(self.delays.iter().copied(), 50),
            transport_p95_ms: percentile(self.delays.iter().copied(), 95),
            engine_p95_us: percentile(
                self.orders
                    .iter()
                    .rev()
                    .take(512)
                    .filter(|o| o.completion_ms.is_some())
                    .map(|o| o.execution_us),
                95,
            ),
            completion_p95_ms: percentile(
                self.orders
                    .iter()
                    .rev()
                    .take(512)
                    .filter_map(|o| o.completion_ms),
                95,
            ),
            cash: self.cash,
            equity,
            position: self.exposure_at(valuation),
            average_entry: self.average_entry,
            unrealized,
            realized: self.realized,
            fees: self.fees,
            orders: self.orders.iter().rev().take(200).cloned().collect(),
            fills: self.fills.iter().rev().take(200).cloned().collect(),
            revision: self.revision,
            fill_count: self.fills.len() as u64,
            clock_offset_ms: self.clock_offset_ms,
            clock_uncertainty_ms: self.clock_uncertainty_ms,
            clock_rate: self.clock_rate,
            settled_funding: self.settled_funding,
            fundings: self.fundings.iter().rev().take(100).cloned().collect(),
            mark_price: self.marks.back().map(|(_, p)| *p),
            funding_pending: self.pending_funding.is_some(),
        }
    }
}
fn valid_book(b: &Book) -> bool {
    !b.bids.is_empty()
        && !b.asks.is_empty()
        && b.bids[0].price < b.asks[0].price
        && b.bids.iter().chain(&b.asks).all(|l| {
            l.price > D::ZERO
                && l.price <= D::from(1_000_000_000)
                && l.size >= D::ZERO
                && l.size <= D::from(1_000_000_000)
        })
        && b.bids.windows(2).all(|w| w[0].price > w[1].price)
        && b.asks.windows(2).all(|w| w[0].price < w[1].price)
}

fn max_cap() -> D {
    D::from(1_000_000_000)
}
/// 只在读取旧归档的边界转换一次，新的引擎和账本不保存合约张数。
pub fn parse_snapshot(mut value: serde_json::Value) -> Result<Snapshot, serde_json::Error> {
    if value["unit"] != "USDT" {
        value["legacy_units"] = true.into();
        fn number(v: &serde_json::Value) -> D {
            v.as_str().and_then(|v| v.parse().ok()).unwrap_or(D::ZERO)
        }
        let multiplier = number(&value["product"]["multiplier"]).max(D::new(1, 12));
        let pos = number(&value["position"]);
        let avg = number(&value["average_entry"]);
        let price = number(&value["mark_price"]);
        let price = if price > D::ZERO {
            price
        } else {
            number(&value["book"][if pos >= D::ZERO { "bids" } else { "asks" }][0]["price"])
        };
        value["position_cost_usdt"] = (pos * multiplier * avg).to_string().into();
        value["position"] = (pos * multiplier * price).to_string().into();
        if let Some(fills) = value["fills"].as_array_mut() {
            for f in fills {
                f["size"] = (number(&f["size"]) * number(&f["price"]) * multiplier)
                    .to_string()
                    .into();
            }
        }
        if let Some(orders) = value["orders"].as_array_mut() {
            for o in orders {
                let px = number(&o["average"]);
                let px = if px > D::ZERO { px } else { price };
                o["filled"] = (number(&o["filled"]) * multiplier * px).to_string().into();
                o["request"]["size"] = (number(&o["request"]["size"]) * multiplier * px)
                    .to_string()
                    .into();
            }
        }
        for side in ["bids", "asks"] {
            if let Some(levels) = value["book"][side].as_array_mut() {
                for l in levels {
                    l["size"] = (number(&l["size"]) * number(&l["price"]) * multiplier)
                        .to_string()
                        .into();
                }
            }
        }
        value["unit"] = "USDT".into();
    }
    serde_json::from_value(value)
}

#[cfg(test)]
mod tests;
