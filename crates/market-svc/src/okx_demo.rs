//! OKX executes orders. Local snapshots are a cache, never a second matching engine.
use super::*;
use paper_trading::{Decimal as D, Fill, Order, Side};
use serde_json::Value;
use server_core::okx::demo::DemoClient;
use server_core::types::parse_instrument;

fn number(v: &Value, key: &str) -> Result<D, String> {
    v[key]
        .as_str()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| format!("OKX 缺少有效数值 {key}"))
}
fn optional(v: &Value, key: &str) -> Result<D, String> {
    if v[key].as_str().unwrap_or("").is_empty() {
        Ok(D::ZERO)
    } else {
        number(v, key)
    }
}
fn text(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or("").into()
}
fn pending(o: &Order) -> bool {
    matches!(
        o.status.as_str(),
        "pending" | "unknown" | "partially_filled"
    )
}
#[derive(Clone)]
pub(super) struct ConnectedAccount {
    pub credentials: server_core::okx::demo::Credentials,
    pub profile_id: Option<String>,
    pub name: Option<String>,
}
#[derive(serde::Deserialize)]
pub(super) struct ConnectRequest {
    #[serde(flatten)]
    credentials: server_core::okx::demo::Credentials,
    #[serde(default)]
    profile_id: Option<String>,
    #[serde(default)]
    stop_existing_pushes: bool,
    #[serde(default)]
    profile_name: Option<String>,
}
pub(super) async fn connect_demo(
    State(st): State<crate::api::AppState>,
    Json(request): Json<ConnectRequest>,
) -> Result<Json<Value>, Failure> {
    if request.credentials.environment != server_core::okx::demo::Environment::Demo {
        return Err(failure("模拟盘连接入口不接受实盘凭据，请更新桌面账户管理"));
    }
    connect(State(st), Json(request)).await
}
pub(super) async fn status(State(st): State<crate::api::AppState>) -> Result<Json<Value>, Failure> {
    check_client(st.paper.demo_client().await.map_err(failure)?).await
}
pub(super) async fn connect(
    State(st): State<crate::api::AppState>,
    Json(request): Json<ConnectRequest>,
) -> Result<Json<Value>, Failure> {
    // Only the local service keeps an in-memory copy. Secrets are never archived.
    let _control = st.paper.push_control.lock().await;
    if request.profile_id.as_ref().is_some_and(|id| {
        !matches!(id.len(), 16 | 32) || !id.bytes().all(|c| c.is_ascii_hexdigit())
    }) {
        return Err(failure("账户标识无效"));
    }
    request.credentials.validate().map_err(failure)?;
    let sessions: Vec<_> = st
        .paper
        .sessions
        .lock()
        .await
        .values()
        .filter_map(|s| {
            let snapshot = s.snapshots.borrow();
            (snapshot.running
                && (matches!(snapshot.config.execution.as_str(), "okx_demo" | "okx_live")
                    || snapshot.okx_push.is_some()))
            .then(|| {
                (
                    snapshot.config.execution.clone(),
                    s.commands.clone(),
                    s.snapshots.clone(),
                )
            })
        })
        .collect();
    let active = sessions.iter().any(|(execution, _, snapshot)| {
        matches!(execution.as_str(), "okx_demo" | "okx_live")
            || snapshot
                .borrow()
                .okx_push
                .as_ref()
                .is_some_and(|p| p["enabled"] == true)
    });
    if active && !request.stop_existing_pushes {
        return Err(failure("当前账户正在推送，请确认停止推送后切换"));
    }
    if !sessions.is_empty() {
        tokio::time::timeout(Duration::from_secs(30), stop_for_account_switch(sessions))
            .await
            .map_err(|_| failure("停止原账户推送尚未确认，账户未切换，请刷新后重试"))?
            .map_err(failure)?;
    }
    if st.paper.sessions.lock().await.values().any(|s| {
        let s = s.snapshots.borrow();
        s.running && matches!(s.config.execution.as_str(), "okx_demo" | "okx_live")
    }) {
        return Err(failure("请先关闭正在运行的 OKX 推送，再更换连接"));
    }
    let client = DemoClient::new(request.credentials.clone())
        .map_err(failure)?
        .with_time_source(st.paper.clock.source());
    let Json(mut result) = check_client(client).await?;
    result["profile_id"] = json!(request.profile_id);
    *st.paper.demo_credentials.lock().await = Some(ConnectedAccount {
        credentials: request.credentials,
        profile_id: request.profile_id,
        name: request.profile_name,
    });
    Ok(Json(result))
}
fn validate_binding(config: &Config, connected: Option<&ConnectedAccount>) -> Result<(), String> {
    config.validate()?;
    if let Some(expected) = &config.profile_id {
        if connected.and_then(|a| a.profile_id.as_ref()) != Some(expected) {
            return Err("账户连接已变化，任务未启动，请重新选择账户".into());
        }
    }
    if config.execution == "okx_live" && connected.is_none() {
        return Err("实盘任务必须使用桌面明确连接的账户".into());
    }
    if let Some(account) = connected {
        if account.credentials.environment.execution() != config.execution {
            return Err("账户类型与执行环境不一致，任务未启动".into());
        }
    }
    Ok(())
}
type SwitchingSession = (String, mpsc::Sender<Command>, watch::Receiver<Snapshot>);
async fn stop_for_account_switch(sessions: Vec<SwitchingSession>) -> Result<(), String> {
    // Disable local bridges first. Their gates also block queued, unsent writes.
    for (execution, commands, _) in &sessions {
        if execution == "local" {
            let (send, receive) = oneshot::channel();
            commands
                .send(Command::Push(None, send))
                .await
                .map_err(|_| "本地推送无法停止，账户未切换")?;
            receive
                .await
                .map_err(|_| "关闭推送尚未确认，账户未切换")??;
        }
    }
    for (execution, commands, _) in &sessions {
        if matches!(execution.as_str(), "okx_demo" | "okx_live") {
            let (send, receive) = oneshot::channel();
            commands
                .send(Command::Stop(send))
                .await
                .map_err(|_| "原账户任务不可用，账户未切换")?;
            receive
                .await
                .map_err(|_| "原账户停止尚未确认，账户未切换")??;
        }
    }
    if sessions.iter().any(|(execution, _, snapshot)| {
        matches!(execution.as_str(), "okx_demo" | "okx_live") && snapshot.borrow().running
    }) {
        return Err("原账户仍在运行，账户未切换".into());
    }
    Ok(())
}
pub(super) async fn check_client(mut client: DemoClient) -> Result<Json<Value>, Failure> {
    client.calibrate().await.map_err(failure)?;
    let rows = client
        .get("/api/v5/account/balance", &[("ccy", "USDT".into())])
        .await
        .map_err(|e| failure(e.to_string()))?;
    let mut result = connection_balance(&rows).map_err(failure)?;
    result["environment"] = json!(client.environment().execution());
    Ok(Json(result))
}
fn connection_balance(rows: &[Value]) -> Result<Value, String> {
    let details = rows
        .first()
        .and_then(|v| v["details"].as_array())
        .ok_or("OKX 账户余额响应不完整")?;
    // OKX omits currencies when both cash balance and equity are zero.
    // Authentication succeeded even when the account has not been funded yet.
    let (equity, available) = match details.iter().find(|v| v["ccy"] == "USDT") {
        Some(balance) => (number(balance, "eq")?, optional(balance, "availBal")?),
        None => (D::ZERO, D::ZERO),
    };
    Ok(json!({"environment":"okx_demo","equity":equity.to_string(),
        "available":available.to_string(),"funding_required":equity<=D::ZERO}))
}
fn save(folder: &std::path::Path, snapshot: &Snapshot) -> Result<(), String> {
    std::fs::create_dir_all(folder).map_err(|_| "无法创建 OKX 模拟归档")?;
    let bytes = serde_json::to_vec(snapshot).map_err(|e| e.to_string())?;
    // A complete intent is durable before the first network write.
    use std::io::Write;
    let tmp = folder.join("snapshot.tmp");
    let mut file = std::fs::File::create(&tmp).map_err(|_| "无法保存 OKX 模拟账本")?;
    file.write_all(&bytes)
        .and_then(|_| file.sync_all())
        .map_err(|_| "无法落盘 OKX 模拟账本")?;
    drop(file);
    std::fs::rename(tmp, folder.join("snapshot.json")).map_err(|_| "无法替换 OKX 模拟账本".into())
}

pub(super) async fn create(
    service: Arc<PaperService>,
    mut config: Config,
    require_flat: bool,
) -> Result<Json<Snapshot>, Failure> {
    if !config.inst.ends_with("-USDT-SWAP") {
        return Err(failure("OKX 账户目前支持 USDT 本位永续"));
    }
    let stopped = service.stopped_runs.lock().await;
    if config
        .strategy
        .as_ref()
        .and_then(|s| s.run_id.as_ref())
        .is_some_and(|id| stopped.contains(id))
    {
        return Err(failure("策略已停止，取消 OKX 账户连接"));
    }
    let mut sessions = service.sessions.lock().await;
    if service.closing.load(std::sync::atomic::Ordering::Acquire) {
        return Err(failure("服务正在退出"));
    }
    if sessions.len() >= 32
        || sessions
            .values()
            .filter(|s| s.snapshots.borrow().running)
            .count()
            >= 4
    {
        return Err(failure(
            "最多保留 32 个会话、同时运行 4 个；请先停止任务，必要时重启服务以读取归档",
        ));
    }
    if sessions.values().any(|s| {
        let s = s.snapshots.borrow();
        s.running && matches!(s.config.execution.as_str(), "okx_demo" | "okx_live")
    }) {
        return Err(failure(
            "同一 OKX 账户只允许同时运行一个策略，请先停止现有任务",
        ));
    }
    let connected = service.demo_credentials.lock().await.clone();
    validate_binding(&config, connected.as_ref()).map_err(failure)?;
    let mut client = service.demo_client().await.map_err(failure)?;
    if client.environment().execution() != config.execution {
        return Err(failure("所选账户类型与执行环境不一致，请重新连接所选账户"));
    }
    config.profile_id = connected.as_ref().and_then(|a| a.profile_id.clone());
    config.account_name = connected.as_ref().and_then(|a| a.name.clone());
    client.calibrate().await.map_err(failure)?;
    let rows = client
        .get("/api/v5/account/config", &[])
        .await
        .map_err(|e| failure(e.to_string()))?;
    let account = rows.first().ok_or_else(|| failure("OKX 账户配置为空"))?;
    if account["posMode"] != "net_mode" || account["acctLv"] != "2" {
        return Err(failure(
            "请先在 OKX 交易设置「合约模式（Futures mode）」「买卖模式/单向持仓」，再连接",
        ));
    }
    let rows = client
        .get(
            "/api/v5/account/instruments",
            &[("instType", "SWAP".into()), ("instId", config.inst.clone())],
        )
        .await
        .map_err(|e| failure(e.to_string()))?;
    let instrument = rows.first().ok_or_else(|| failure("OKX 没有此合约"))?;
    let p = parse_instrument(instrument)
        .map_err(|e| failure(e.to_string()))?
        .ok_or_else(|| failure("不支持的 OKX 合约"))?;
    if !supported_product(&p) {
        return Err(failure("OKX 合约不可交易或不是 USDT 本位"));
    }
    let ct = p
        .ct_val
        .filter(|v| *v > D::ZERO)
        .ok_or_else(|| failure("OKX 合约面值缺失"))?;
    if p.lot_sz <= D::ZERO || p.min_sz <= D::ZERO || p.tick_sz <= D::ZERO {
        return Err(failure("OKX 合约精度无效"));
    }
    let positions = client
        .get("/api/v5/account/positions", &[])
        .await
        .map_err(|e| failure(e.to_string()))?;
    if require_flat
        && positions
            .iter()
            .any(|v| optional(v, "pos").unwrap_or(D::ONE) != D::ZERO)
    {
        return Err(failure("OKX 账户还有持仓，请平仓后开启新一轮推送"));
    }
    if positions
        .iter()
        .any(|v| optional(v, "pos").unwrap_or(D::ONE) != D::ZERO && v["instId"] != config.inst)
    {
        return Err(failure("此账户持有其他品种，请使用专用策略账户"));
    }
    let outstanding = client
        .get("/api/v5/trade/orders-pending", &[])
        .await
        .map_err(|e| failure(e.to_string()))?;
    if !outstanding.is_empty() {
        return Err(failure("OKX 账户仍有未完成委托，请在 OKX 核对并处理后启动"));
    }
    let product = Product {
        inst: config.inst.clone(),
        swap: true,
        maintenance_rate: D::ZERO,
        max_position_usdt: D::from(1_000_000_000u64),
        max_leverage: p.max_lever.unwrap_or(D::ONE),
    };
    config.latency_ms = 0;
    let id = format!(
        "paper-{}-okx-{}",
        client.now_ms(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    );
    let snapshot = Engine::new(id.clone(), config, product)
        .map_err(failure)?
        .snapshot(client.now_ms(), 0);
    let mut actor = DemoAccount {
        client,
        clock: Some(service.clock.clone()),
        snapshot,
        ct,
        step: p.lot_sz,
        minimum: p.min_sz,
        tick: p.tick_sz,
        contracts: D::ZERO,
        seen: HashSet::new(),
        started: 0,
        last_sync: None,
        folder: service.archive.join(&id),
        next_poll: Instant::now(),
        credential_uid: text(account, "uid"),
        market: None,
        account_epoch: 0,
    };
    actor.started = actor.client.now_ms();
    actor.snapshot.exchange = Some(
        json!({"source":actor.client.environment().execution(), "account_uid":actor.credential_uid,
        "orders":{}, "ct_val":ct.to_string(),"lot_sz":p.lot_sz.to_string(),"min_sz":p.min_sz.to_string(),
        "position_mode":"net_mode", "margin_mode":"cross", "sync_interval_ms":1000}),
    );
    actor.snapshot.exchange.as_mut().unwrap()["profile_id"] = json!(service
        .demo_credentials
        .lock()
        .await
        .as_ref()
        .and_then(|a| a.profile_id.clone()));
    actor.sync().await.map_err(failure)?;
    actor.snapshot.config.capital = actor.snapshot.equity;
    if actor.snapshot.equity <= D::ZERO {
        return Err(failure("所选 OKX 账户没有可用 USDT 权益"));
    }
    // Set leverage only after all read-only checks have passed.
    let rows = actor.client.post("/api/v5/account/set-leverage", json!({"instId":actor.snapshot.config.inst,"lever":actor.snapshot.config.leverage.to_string(),"mgnMode":"cross"})).await.map_err(|e| failure(e.to_string()))?;
    if rows.is_empty() {
        return Err(failure("OKX 未确认杠杆设置"));
    }
    actor.snapshot.fills.clear();
    actor.snapshot.fill_count = 0;
    actor.snapshot.fees = D::ZERO;
    actor.snapshot.realized = D::ZERO;
    actor.persist().await.map_err(failure)?;
    let initial = actor.snapshot.clone();
    let (snap_tx, snap_rx) = watch::channel(initial.clone());
    let (cmd_tx, cmd_rx) = mpsc::channel(64);
    sessions.insert(
        id,
        Session {
            commands: cmd_tx,
            snapshots: snap_rx,
        },
    );
    drop(sessions);
    drop(stopped);
    let proxy = service.proxy.clone();
    tokio::spawn(actor.run(cmd_rx, snap_tx, proxy));
    Ok(Json(initial))
}

struct DemoAccount {
    client: DemoClient,
    clock: Option<crate::exchange_clock::ExchangeClock>,
    snapshot: Snapshot,
    ct: D,
    step: D,
    minimum: D,
    tick: D,
    contracts: D,
    seen: HashSet<String>,
    started: i64,
    last_sync: Option<Instant>,
    folder: std::path::PathBuf,
    next_poll: Instant,
    credential_uid: String,
    market: Option<watch::Receiver<Option<(paper_trading::Book, Instant)>>>,
    account_epoch: u64,
}
struct SyncBatch {
    client: DemoClient,
    balances: Vec<Value>,
    positions: Vec<Value>,
    fills: Vec<Value>,
    orders: Vec<(String, Value)>,
    started: Instant,
}
// Drain the socket even when the actor is waiting for REST or durable storage.
// A watch channel retains only the latest book and never grows a stale backlog.
async fn pump_market(
    mut input: mpsc::Receiver<WsEvent>,
    output: watch::Sender<Option<(paper_trading::Book, Instant)>>,
) {
    while let Some(event) = input.recv().await {
        match event {
            WsEvent::Book(_, b, received) => {
                let valid = !b.bids.is_empty()
                    && !b.asks.is_empty()
                    && b.bids[0].price < b.asks[0].price
                    && b.bids
                        .iter()
                        .chain(&b.asks)
                        .all(|l| l.price > D::ZERO && l.size >= D::ZERO);
                output.send_replace(valid.then_some((b, received)));
            }
            WsEvent::Disconnected(_) => {
                output.send_replace(None);
            }
            _ => {}
        }
    }
    output.send_replace(None);
}
impl DemoAccount {
    fn data_ready(&self) -> bool {
        self.snapshot.running
            && self.client.clock_ready()
            && self.snapshot.connected
            && self
                .last_sync
                .is_some_and(|t| t.elapsed() < Duration::from_secs(5))
            && self
                .snapshot
                .clock_uncertainty_ms
                .is_some_and(|uncertainty| {
                    self.snapshot.book.as_ref().is_some_and(|book| {
                        paper_trading::timestamp_is_fresh(
                            book.exchange_ms,
                            self.snapshot.now_ms,
                            self.snapshot.config.max_age_ms,
                            uncertainty,
                        )
                    })
                })
    }
    async fn persist(&self) -> Result<(), String> {
        let folder = self.folder.clone();
        let state = self.snapshot.clone();
        tokio::task::spawn_blocking(move || save(&folder, &state))
            .await
            .map_err(|e| e.to_string())?
    }
    fn update_state(&mut self) {
        if let Some(market) = &self.market {
            let latest = market.borrow();
            self.snapshot.connected = latest.is_some();
            if let Some((book, received)) = latest.as_ref() {
                if let Some(clock) = &self.clock {
                    clock.observe_timestamp(book.exchange_ms, *received);
                }
                let mut book = book.clone();
                book.received_ms = self.client.now_ms() - received.elapsed().as_millis() as i64;
                for level in book.bids.iter_mut().chain(&mut book.asks) {
                    level.size *= level.price * self.ct;
                }
                self.snapshot.book = Some(book);
            }
        }
        let reading = self.client.time_reading();
        self.snapshot.now_ms = reading.now_ms;
        self.snapshot.clock_uncertainty_ms = reading.uncertainty_ms;
        self.snapshot.clock_offset_ms = reading
            .uncertainty_ms
            .map(|_| reading.now_ms - Utc::now().timestamp_millis());
        self.snapshot.clock_rate = reading.uncertainty_ms.map(|_| reading.rate);
        let account_fresh = self
            .last_sync
            .is_some_and(|t| t.elapsed() < Duration::from_secs(5));
        let age = self
            .snapshot
            .book
            .as_ref()
            .map(|b| self.snapshot.now_ms - b.exchange_ms);
        self.snapshot.quote_age_ms = age;
        self.snapshot.tradable =
            self.data_ready() && !self.snapshot.orders.iter().any(|o| o.status == "unknown");
        if self.snapshot.tradable {
            self.snapshot.reason = format!(
                "OKX {} · 账户已同步",
                if self.client.environment() == server_core::okx::demo::Environment::Live {
                    "实盘"
                } else {
                    "模拟盘"
                }
            );
        } else if !self.snapshot.running { /* preserve stop and recovery information */
        } else if !account_fresh {
            if !self.snapshot.reason.contains("暂停") {
                self.snapshot.reason = "OKX 账户同步过期，暂停交易".into();
            }
        } else if !self.client.clock_ready() {
            self.snapshot.reason = "OKX 时间校准过期，暂停交易".into();
        } else if self.snapshot.orders.iter().any(|o| o.status == "unknown") {
            self.snapshot.reason = "OKX 委托状态未知，等待查单".into();
        } else {
            self.snapshot.reason = "OKX 盘口未就绪或已过期".into();
        }
    }
    async fn sync(&mut self) -> Result<(), String> {
        let batch = self.poll().await?;
        self.apply_sync(batch)
    }
    fn poll(
        &self,
    ) -> impl std::future::Future<Output = Result<SyncBatch, String>> + Send + 'static {
        let mut client = self.client.clone();
        let inst = self.snapshot.config.inst.clone();
        let started = self.started;
        let seen = self.seen.clone();
        let orders: Vec<_> = self
            .snapshot
            .orders
            .iter()
            .filter(|o| pending(o))
            .map(|o| {
                (
                    o.request.client_order_id.clone(),
                    text(
                        &self.snapshot.exchange.as_ref().unwrap()["orders"]
                            [&o.request.client_order_id],
                        "clOrdId",
                    ),
                )
            })
            .collect();
        async move {
            if !client.clock_ready() {
                client.calibrate().await?;
            }
            let sampled = Instant::now();
            let balance_query = [("ccy", "USDT".into())];
            let (balances, positions, fills) = tokio::join!(
                client.get("/api/v5/account/balance", &balance_query),
                client.get("/api/v5/account/positions", &[]),
                Self::fetch_fills(&client, &inst, started, &seen)
            );
            let balances = balances.map_err(|e| e.to_string())?;
            let positions = positions.map_err(|e| e.to_string())?;
            let fills = fills?;
            let mut checked = Vec::new();
            for (id, cl) in orders {
                let rows = match client
                    .get(
                        "/api/v5/trade/order",
                        &[("instId", inst.clone()), ("clOrdId", cl)],
                    )
                    .await
                {
                    Ok(rows) => rows,
                    Err(e) if e.message.ends_with("51603") => continue,
                    Err(e) => return Err(e.to_string()),
                };
                checked.push((id, rows.into_iter().next().ok_or("OKX 查单结果为空")?));
            }
            Ok(SyncBatch {
                client,
                balances,
                positions,
                fills,
                orders: checked,
                started: sampled,
            })
        }
    }
    fn apply_sync(&mut self, batch: SyncBatch) -> Result<(), String> {
        let SyncBatch {
            client,
            balances,
            positions,
            fills,
            orders,
            started,
        } = batch;
        let balance = balances
            .first()
            .and_then(|v| v["details"].as_array())
            .and_then(|v| v.iter().find(|v| v["ccy"] == "USDT"))
            .ok_or("OKX 未返回 USDT 余额")?;
        let equity = number(balance, "eq")?;
        let cash = number(balance, "cashBal")?;
        let available = optional(balance, "availBal")?;
        // Independent REST endpoints can observe different market instants.
        // Take cash and equity from one authoritative balance response instead
        // of manufacturing cash by subtracting a later position valuation.
        for (_, raw) in &orders {
            optional(raw, "avgPx")?;
            optional(raw, "accFillSz")?;
            optional(raw, "fee")?;
        }
        if positions.iter().any(|v| {
            optional(v, "pos").unwrap_or(D::ONE) != D::ZERO
                && v["instId"] != self.snapshot.config.inst
        }) {
            return Err("检测到其他品种持仓，暂停策略，请核对账户".into());
        }
        let pos = positions.iter().find(|v| {
            v["instId"] == self.snapshot.config.inst
                && optional(v, "pos").unwrap_or(D::ZERO) != D::ZERO
        });
        let (contracts, average, mark, upl) = if let Some(p) = pos {
            if p["posSide"] != "net" || p["mgnMode"] != "cross" {
                return Err("持仓模式发生变化，暂停策略".into());
            }
            (
                number(p, "pos")?,
                number(p, "avgPx")?,
                number(p, "markPx")?,
                number(p, "upl")?,
            )
        } else {
            (
                D::ZERO,
                D::ZERO,
                self.snapshot.mark_price.unwrap_or(D::ZERO),
                D::ZERO,
            )
        };
        // Parse the complete batch before committing sequence numbers or deduplication markers.
        let mut parsed = Vec::new();
        for raw in &fills {
            let id = text(raw, "billId");
            if id.is_empty() {
                return Err("OKX 成交缺少 billId，暂停同步".into());
            }
            if self.seen.contains(&id) {
                continue;
            }
            let timestamp_ms = text(raw, "ts")
                .parse::<i64>()
                .map_err(|_| "OKX 成交时间无效")?;
            if timestamp_ms < self.started {
                continue;
            }
            if raw["feeCcy"] != "USDT" {
                return Err("OKX 成交手续费币种不是 USDT".into());
            }
            let price = number(raw, "fillPx")?;
            let size = number(raw, "fillSz")? * self.ct * price;
            if price <= D::ZERO || size <= D::ZERO {
                return Err("OKX 成交金额无效".into());
            }
            let cl = text(raw, "clOrdId");
            let order_id = self
                .snapshot
                .exchange
                .as_ref()
                .and_then(|v| v["orders"].as_object())
                .and_then(|v| v.iter().find(|(_, v)| v["clOrdId"] == cl))
                .map(|(k, _)| k.clone())
                .unwrap_or_else(|| format!("okx-{}", text(raw, "ordId")));
            let side = match raw["side"].as_str() {
                Some("buy") => Side::Buy,
                Some("sell") => Side::Sell,
                _ => return Err("OKX 成交方向无效".into()),
            };
            parsed.push((
                id,
                Fill {
                    sequence: 0,
                    order_id,
                    timestamp_ms,
                    side,
                    price,
                    size,
                    fee: -number(raw, "fee")?,
                    quote_ms: timestamp_ms,
                    realized_pnl: Some(optional(raw, "fillPnl")?),
                    account_after: None,
                    execution_book: None,
                },
            ));
        }
        parsed.sort_by(|a, b| {
            a.1.timestamp_ms
                .cmp(&b.1.timestamp_ms)
                .then_with(|| a.0.len().cmp(&b.0.len()))
                .then_with(|| a.0.cmp(&b.0))
        });
        for (id, mut fill) in parsed {
            if !self.seen.insert(id) {
                continue;
            }
            self.snapshot.fill_count += 1;
            fill.sequence = self.snapshot.fill_count;
            self.snapshot.fees += fill.fee;
            self.snapshot.realized += fill.realized_pnl.unwrap_or(D::ZERO);
            self.snapshot.fills.insert(0, fill);
        }
        self.contracts = contracts;
        self.snapshot.cash = cash;
        self.snapshot.equity = equity;
        self.snapshot.position_cost_usdt = contracts * self.ct * average;
        self.snapshot.position = contracts * self.ct * mark;
        self.snapshot.average_entry = average;
        self.snapshot.unrealized = equity - cash;
        if mark > D::ZERO {
            self.snapshot.mark_price = Some(mark);
        }
        let exchange = self.snapshot.exchange.as_mut().unwrap();
        exchange["available_balance"] = json!(available.to_string());
        exchange["cash_balance"] = json!(cash.to_string());
        exchange["position_upl"] = json!(upl.to_string());
        exchange["contracts"] = json!(contracts.to_string());
        exchange["synced_ms"] = json!(client.now_ms() - started.elapsed().as_millis() as i64);
        self.last_sync = Some(started);
        self.client = client;
        for (id, raw) in orders {
            self.apply_order(&id, &raw)?;
        }
        self.snapshot.revision += 1;
        self.update_state();
        Ok(())
    }
    fn apply_polled(&mut self, epoch: u64, batch: SyncBatch) -> Result<bool, String> {
        if epoch != self.account_epoch {
            return Ok(false);
        }
        self.apply_sync(batch)?;
        Ok(true)
    }
    async fn fetch_fills(
        client: &DemoClient,
        inst: &str,
        started: i64,
        seen: &HashSet<String>,
    ) -> Result<Vec<Value>, String> {
        let mut result = Vec::new();
        let mut after = String::new();
        for _ in 0..100 {
            let mut query = vec![
                ("instType", "SWAP".into()),
                ("instId", inst.to_string()),
                ("begin", started.to_string()),
                ("limit", "100".into()),
            ];
            if !after.is_empty() {
                query.push(("after", after.clone()));
            }
            let rows = client
                .get("/api/v5/trade/fills-history", &query)
                .await
                .map_err(|e| e.to_string())?;
            let done = rows.len() < 100 || rows.iter().any(|r| seen.contains(&text(r, "billId")));
            if let Some(last) = rows.last() {
                let next = text(last, "billId");
                if next.is_empty() || next == after {
                    return Err("OKX 成交翻页游标无效".into());
                }
                after = next;
            }
            result.extend(rows);
            if done {
                return Ok(result);
            }
        }
        Err("OKX 成交补查超过 100 页，暂停策略核对".into())
    }
    async fn refresh_order(&mut self, id: &str) -> Result<(), String> {
        let meta = &self.snapshot.exchange.as_ref().unwrap()["orders"][id];
        let cl = text(meta, "clOrdId");
        if cl.is_empty() {
            return Err("缺少交易所订单映射".into());
        }
        let rows = match self
            .client
            .get(
                "/api/v5/trade/order",
                &[
                    ("instId", self.snapshot.config.inst.clone()),
                    ("clOrdId", cl),
                ],
            )
            .await
        {
            Ok(v) => v,
            Err(e) if e.message.ends_with("51603") => return Ok(()), // Not found is not proof a timed-out submission failed.
            Err(e) => return Err(e.to_string()),
        };
        let raw = rows.first().ok_or("OKX 查单结果为空")?;
        self.apply_order(id, raw)
    }
    fn apply_order(&mut self, id: &str, raw: &Value) -> Result<(), String> {
        let order = self
            .snapshot
            .orders
            .iter_mut()
            .find(|o| o.request.client_order_id == id)
            .ok_or("本地订单不存在")?;
        order.status = match raw["state"].as_str() {
            Some("filled") => "filled",
            Some("canceled" | "mmp_canceled") => "canceled",
            Some("live" | "partially_filled") => "pending",
            _ => "unknown",
        }
        .into();
        order.average = optional(raw, "avgPx")?;
        order.filled = optional(raw, "accFillSz")? * self.ct * order.average;
        order.fee = -optional(raw, "fee")?;
        order.reason = if order.status == "unknown" {
            "OKX 委托状态未知"
        } else {
            "OKX 已确认"
        }
        .into();
        self.snapshot.exchange.as_mut().unwrap()["orders"][id]["ordId"] = raw["ordId"].clone();
        Ok(())
    }
    async fn submit(&mut self, req: OrderRequest) -> Result<Order, String> {
        self.submit_with_gate(req, None).await
    }
    async fn submit_with_gate(
        &mut self,
        req: OrderRequest,
        gate: Option<Arc<std::sync::atomic::AtomicBool>>,
    ) -> Result<Order, String> {
        if gate
            .as_ref()
            .is_some_and(|g| !g.load(std::sync::atomic::Ordering::SeqCst))
        {
            return Err("推送已关闭，该信号未发送".into());
        }
        if let Some(old) = self
            .snapshot
            .orders
            .iter()
            .find(|o| o.request.client_order_id == req.client_order_id)
        {
            if old.request != req {
                return Err("委托标识已用于不同请求".into());
            }
            return Ok(old.clone());
        }
        self.update_state();
        if !self.data_ready() || (!self.snapshot.tradable && !req.reduce_only && !req.close_all) {
            return Err(format!("OKX 暂停交易：{}", self.snapshot.reason));
        }
        if !req.reduce_only && !req.close_all && self.snapshot.orders.iter().any(pending) {
            return Err("存在待确认委托，等待 OKX 完成前一笔委托后再开仓".into());
        }
        let now = self.client.now_ms();
        // A trusted, full reduce-only close remains an exit intent while the
        // connection recovers. Entries and direct API orders still expire.
        let durable_close = gate.is_some() && req.reduce_only && req.close_all;
        if durable_close && self.snapshot.orders.iter().any(pending) {
            return Err("等待前一笔 OKX 委托确认后再平仓".into());
        }
        if !durable_close
            && !req.signal_ms.is_some_and(|t| {
                paper_trading::timestamp_is_fresh(
                    t,
                    now,
                    self.snapshot.config.max_age_ms,
                    self.snapshot.clock_uncertainty_ms.unwrap_or(u64::MAX),
                )
            })
        {
            return Err("策略信号已过期".into());
        }
        if req.size <= D::ZERO || req.client_order_id.is_empty() || req.client_order_id.len() > 64 {
            return Err("委托金额或标识无效".into());
        }
        let book = self.snapshot.book.as_ref().ok_or("OKX 盘口未就绪")?;
        let price = req.limit.unwrap_or(if req.side == Side::Buy {
            book.asks[0].price
        } else {
            book.bids[0].price
        });
        if price <= D::ZERO || req.limit.is_some_and(|p| p % self.tick != D::ZERO) {
            return Err("委托价格不满足 OKX 精度".into());
        }
        let mut size = contracts_for_amount(req.size, price, self.ct, self.step)?;
        if durable_close && self.contracts == D::ZERO && !self.snapshot.orders.iter().any(pending) {
            return Ok(Order {
                request: req,
                submitted_ms: now,
                submitted_tick: 0,
                due_tick: 0,
                status: "canceled".into(),
                filled: D::ZERO,
                average: D::ZERO,
                fee: D::ZERO,
                reason: "OKX 已空仓，无需平仓".into(),
                quote_age_ms: self.snapshot.quote_age_ms,
                execution_us: 0,
                completion_ms: None,
            });
        }
        if req.reduce_only || req.close_all {
            if self.contracts == D::ZERO || (self.contracts > D::ZERO) == (req.side == Side::Buy) {
                return Err("只减仓指令方向与 OKX 持仓不匹配".into());
            }
            size = if req.close_all {
                self.contracts.abs()
            } else {
                size.min(self.contracts.abs())
            };
        }
        if size < self.minimum || size % self.step != D::ZERO {
            return Err("委托金额低于 OKX 最小数量或不满足数量步长".into());
        }
        let cl = order_key(&self.snapshot.id, &req.client_order_id);
        let order = Order {
            request: req.clone(),
            submitted_ms: now,
            submitted_tick: 0,
            due_tick: 0,
            status: "unknown".into(),
            filled: D::ZERO,
            average: D::ZERO,
            fee: D::ZERO,
            reason: "提交结果待 OKX 确认".into(),
            quote_age_ms: self.snapshot.quote_age_ms,
            execution_us: 0,
            completion_ms: None,
        };
        self.snapshot.orders.insert(0, order);
        self.snapshot.exchange.as_mut().unwrap()["orders"][&req.client_order_id] =
            json!({"clOrdId":cl,"size_contracts":size.to_string()});
        self.snapshot.revision += 1;
        self.persist().await?;
        let mut body = json!({"instId":self.snapshot.config.inst,"tdMode":"cross","posSide":"net",
            "side":if req.side==Side::Buy{"buy"}else{"sell"},"ordType":if req.limit.is_some(){"ioc"}else{"market"},
            "sz":size.normalize().to_string(),"clOrdId":cl,"reduceOnly":req.reduce_only||req.close_all});
        if let Some(limit) = req.limit {
            body["px"] = json!(limit.normalize().to_string());
        }
        self.update_state();
        let send_ms = self.client.now_ms();
        // Freshness is checked at admission and again after journal I/O. The
        // transport gets its own bounded budget instead of the signal's scraps.
        let expired = !self.data_ready()
            || (!durable_close
                && req.signal_ms.map_or(true, |t| {
                    !paper_trading::timestamp_is_fresh(
                        t,
                        send_ms,
                        self.snapshot.config.max_age_ms,
                        self.snapshot.clock_uncertainty_ms.unwrap_or(u64::MAX),
                    )
                }));
        if gate
            .as_ref()
            .is_some_and(|g| !g.load(std::sync::atomic::Ordering::SeqCst))
            || expired
        {
            self.snapshot.orders[0].status = "canceled".into();
            self.snapshot.orders[0].reason = if expired {
                "发送前数据已过期，该信号未发送"
            } else {
                "推送已关闭，该信号未发送"
            }
            .into();
            self.persist().await?;
            return Ok(self.snapshot.orders[0].clone());
        }
        let deadline = send_ms + self.snapshot.config.max_age_ms as i64
            - self.snapshot.clock_uncertainty_ms.unwrap_or(0) as i64;
        self.snapshot.exchange.as_mut().unwrap()["orders"][&req.client_order_id]["send_ms"] =
            json!(send_ms);
        self.snapshot.exchange.as_mut().unwrap()["orders"][&req.client_order_id]["deadline_ms"] =
            json!(deadline);
        self.account_epoch += 1;
        self.last_sync = None;
        let response = self.client.place_order(body, deadline).await;
        let order = &mut self.snapshot.orders[0];
        match response {
            Ok(rows) => {
                if let Some(row) = rows.first() {
                    if row["sCode"] == "0" {
                        order.status = "pending".into();
                        order.reason = "OKX 已接收，等待成交".into();
                    } else if row["sCode"]
                        .as_str()
                        .is_some_and(|s| !server_core::okx::demo::order_result_unknown(s))
                    {
                        order.status = "rejected".into();
                        order.reason = format!("OKX 拒单 code {}", text(row, "sCode"));
                    } else {
                        order.reason = "OKX 委托结果未知，等待按原标识查单".into();
                    }
                    self.snapshot.exchange.as_mut().unwrap()["orders"][&req.client_order_id]
                        ["ordId"] = row["ordId"].clone();
                    self.snapshot.exchange.as_mut().unwrap()["orders"][&req.client_order_id]
                        ["timing"] = row["_timing"].clone();
                }
            }
            Err(error) => {
                if !error.uncertain {
                    order.status = "rejected".into();
                }
                order.reason = error.to_string();
            }
        }
        self.snapshot.revision += 1;
        self.persist()
            .await
            .map_err(|e| format!("订单状态未知：{e}；请按原委托标识核对"))?;
        Ok(self.snapshot.orders[0].clone())
    }
    async fn cancel(&mut self, id: &str) -> Result<(), String> {
        let cl = text(
            &self.snapshot.exchange.as_ref().unwrap()["orders"][id],
            "clOrdId",
        );
        if cl.is_empty() {
            return Err("只能撤销本策略提交的订单".into());
        }
        self.account_epoch += 1;
        self.last_sync = None;
        let rows = self
            .client
            .post(
                "/api/v5/trade/cancel-order",
                json!({"instId":self.snapshot.config.inst,"clOrdId":cl}),
            )
            .await
            .map_err(|e| e.to_string())?;
        if !rows.first().is_some_and(|v| v["sCode"] == "0") {
            return Err("OKX 未确认撤单，请查单".into());
        }
        self.refresh_order(id).await?;
        self.last_sync = None;
        self.snapshot.revision += 1;
        self.persist().await
    }
    async fn mirror(
        &mut self,
        req: OrderRequest,
        enabled: Arc<std::sync::atomic::AtomicBool>,
        retry: bool,
    ) -> Option<(OrderRequest, Arc<std::sync::atomic::AtomicBool>)> {
        let id = req.client_order_id.clone();
        let result = self
            .submit_with_gate(req.clone(), Some(enabled.clone()))
            .await;
        let deferred = result.is_err()
            && req.reduce_only
            && req.close_all
            && enabled.load(std::sync::atomic::Ordering::SeqCst)
            && !self
                .snapshot
                .orders
                .iter()
                .any(|o| o.request.client_order_id == id);
        let exchange = self.snapshot.exchange.as_mut().unwrap();
        exchange["last_signal_ms"] = json!(self.client.now_ms());
        exchange["last_signal_id"] = json!(id);
        match result {
            Ok(order)
                if order.status != "rejected"
                    && (order.status != "canceled" || order.reason == "OKX 已空仓，无需平仓") =>
            {
                if order.reason == "OKX 已空仓，无需平仓" {
                    exchange["skipped_flat_closes"] =
                        json!(exchange["skipped_flat_closes"].as_u64().unwrap_or(0) + 1);
                } else {
                    exchange["sent_signals"] =
                        json!(exchange["sent_signals"].as_u64().unwrap_or(0) + 1);
                }
                exchange["last_signal_error"] = Value::Null;
                exchange["deferred_close"] = Value::Null;
            }
            other => {
                let reason = match other {
                    Ok(o) => o.reason,
                    Err(e) => e,
                };
                if !retry {
                    exchange["failed_signals"] =
                        json!(exchange["failed_signals"].as_u64().unwrap_or(0) + 1);
                }
                exchange["last_signal_error"] = json!(reason);
                exchange["deferred_close"] = if deferred { json!(req) } else { Value::Null };
            }
        }
        self.snapshot.revision += 1;
        if let Err(e) = self.persist().await {
            self.last_sync = None;
            self.snapshot.reason = e;
        }
        deferred.then_some((req, enabled))
    }
    async fn run(
        mut self,
        mut cmds: mpsc::Receiver<Command>,
        output: watch::Sender<Snapshot>,
        proxy: Option<String>,
    ) {
        let (tx, rx) = mpsc::channel(32);
        let (market_tx, market_rx) = watch::channel(None);
        self.market = Some(market_rx);
        let pump = tokio::spawn(pump_market(rx, market_tx));
        let feed = tokio::spawn(server_core::okx::ws::run(
            self.client.ws_public.clone(),
            proxy,
            vec![Sub::books5(self.snapshot.config.inst.clone())],
            tx,
        ));
        let mut tick = tokio::time::interval(Duration::from_millis(100));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut poll: Option<tokio::task::JoinHandle<Result<SyncBatch, String>>> = None;
        let mut poll_epoch = 0;
        let mut deferred_close: Option<(OrderRequest, Arc<std::sync::atomic::AtomicBool>)> = None;
        loop {
            tokio::select! {
                _=tick.tick(),if self.snapshot.running=>{
                    if poll.is_none() && Instant::now() >= self.next_poll {
                        poll_epoch = self.account_epoch;
                        poll = Some(tokio::spawn(self.poll()));
                    }
                },
                result=async { poll.as_mut().unwrap().await },if poll.is_some()=>{
                    poll = None;
                    self.next_poll = Instant::now()+Duration::from_secs(1);
                    // A read begun before an order cannot overwrite post-order state.
                    if poll_epoch == self.account_epoch {
                        let result = result.map_err(|e| e.to_string()).and_then(|b| b).and_then(|b| self.apply_polled(poll_epoch,b));
                        if let Err(e)=result {self.last_sync=None;self.snapshot.reason=format!("OKX 账户同步暂停：{e}");}
                        self.update_state();
                        if self.data_ready() {
                            if let Some((req,enabled)) = deferred_close.take() {
                                deferred_close = self.mirror(req,enabled,true).await;
                            }
                        }
                        if let Err(e)=self.persist().await {self.last_sync=None;self.snapshot.reason=e;}
                    } else {
                        self.next_poll = Instant::now();
                    }
                },
                command=cmds.recv()=>match command {
                    Some(Command::Mirror(req,enabled))=>{
                        let closing = req.reduce_only && req.close_all;
                        let retry = self.mirror(req,enabled,false).await;
                        if closing { deferred_close = retry; }
                        self.next_poll = Instant::now();
                    },
                    Some(Command::Push(_,reply))=>{let _=reply.send(Err("推送只能从本地模拟任务开启".into()));},
                    Some(Command::Order(req,reply))=>{let result=self.submit(req).await;let _=reply.send(result);},
                    Some(Command::Cancel(id,reply))=>{let result=self.cancel(&id).await;let _=reply.send(result);},
                    Some(Command::Query(id,reply))=>{
                        let _=self.refresh_order(&id).await;
                        self.last_sync=None;self.snapshot.revision+=1;
                        let _=self.persist().await;
                        let _=reply.send(self.snapshot.orders.iter().find(|o|o.request.client_order_id==id).cloned());
                    },
                    Some(Command::Ledger(reply))=>{self.update_state();let _=reply.send(self.snapshot.clone());},
                    Some(Command::Stop(reply))=>{
                        if !self.snapshot.running {let _=reply.send(self.persist().await);continue;}
                        if let Some(task) = poll.take() { task.abort(); }
                        deferred_close = None;
                        self.snapshot.running=false;
                        let ids:Vec<_>=self.snapshot.orders.iter().filter(|o|pending(o)).map(|o|o.request.client_order_id.clone()).collect();
                        for id in ids { let _=self.cancel(&id).await; }
                        let _=self.sync().await;
                        self.snapshot.tradable=false;
                        self.snapshot.connected=false;feed.abort();pump.abort();self.market=None;
                        self.snapshot.reason="OKX 策略已停止；请在 OKX 核对保留持仓和未确认委托".into();
                        self.snapshot.revision+=1;
                        let saved=self.persist().await;
                        output.send_replace(self.snapshot.clone());
                        let _=reply.send(saved);
                    },
                    None=>break,
                }
            }
            self.update_state();
            output.send_replace(self.snapshot.clone());
        }
        feed.abort();
        pump.abort();
        if let Some(task) = poll {
            task.abort();
        }
    }
}
fn order_key(session: &str, id: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(session.as_bytes());
    hash.update([0]);
    hash.update(id.as_bytes());
    hash.finalize()[..16]
        .iter()
        .map(|v| format!("{v:02x}"))
        .collect()
}
fn contracts_for_amount(amount: D, price: D, face: D, step: D) -> Result<D, String> {
    if amount <= D::ZERO || price <= D::ZERO || face <= D::ZERO || step <= D::ZERO {
        return Err("金额、价格或合约面值无效".into());
    }
    amount
        .checked_div(price)
        .and_then(|v| v.checked_div(face))
        .and_then(|v| v.checked_div(step))
        .and_then(|v| v.floor().checked_mul(step))
        .ok_or_else(|| "委托金额超出可表示范围".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn live_launch_requires_confirmation_matching_environment_and_profile() {
        let live: server_core::okx::demo::Credentials = serde_json::from_value(json!({
            "key":"binding-test-key","secret":"binding-test-secret","passphrase":"binding-test-pass","environment":"live"
        })).unwrap();
        let account = ConnectedAccount {
            credentials: live,
            profile_id: Some("11111111111111111111111111111111".into()),
            name: Some("offline live".into()),
        };
        let mut config = Config {
            execution: "okx_live".into(),
            profile_id: account.profile_id.clone(),
            ..Default::default()
        };
        assert!(validate_binding(&config, Some(&account)).is_err());
        config.live_confirmed = true;
        assert!(validate_binding(&config, Some(&account)).is_ok());
        assert!(validate_binding(&config, None).is_err());
        config.profile_id = Some("22222222222222222222222222222222".into());
        assert!(validate_binding(&config, Some(&account)).is_err());
        config.profile_id = account.profile_id.clone();
        config.execution = "okx_demo".into();
        assert!(validate_binding(&config, Some(&account)).is_err());
    }
    #[tokio::test]
    async fn live_orders_and_reconciliation_use_only_live_headers_on_loopback() {
        let server = MockExchange::start(false);
        let mut actor = fixture(&server).await;
        server.requests.lock().unwrap().clear();
        let folder = actor.folder.clone();
        actor.client = DemoClient::for_test_environment(
            server.base.clone(),
            server_core::okx::demo::Environment::Live,
        );
        actor.snapshot.config.execution = "okx_live".into();
        actor.snapshot.config.profile_id = Some("11111111111111111111111111111111".into());
        actor.snapshot.config.live_confirmed = true;
        actor.snapshot.exchange.as_mut().unwrap()["source"] = json!("okx_live");
        actor
            .submit(OrderRequest {
                client_order_id: "offline-live-order".into(),
                side: Side::Buy,
                size: D::from(10),
                limit: None,
                reduce_only: false,
                signal_ms: Some(actor.client.now_ms()),
                close_all: false,
            })
            .await
            .unwrap();
        actor.sync().await.unwrap();
        assert!(actor.snapshot.fill_count > 0);
        assert!(actor.snapshot.equity > D::ZERO);
        let requests = server.requests.lock().unwrap();
        assert!(requests
            .iter()
            .any(|r| r.starts_with("POST /api/v5/trade/order ")));
        assert!(requests
            .iter()
            .any(|r| r.starts_with("GET /api/v5/account/balance")));
        assert!(requests
            .iter()
            .all(|r| r.to_ascii_lowercase().contains("x-simulated-trading: 0")));
        std::fs::remove_dir_all(folder).unwrap();
    }
    #[tokio::test]
    async fn account_switch_stops_forwarding_but_preserves_local_run_and_remote_position() {
        let snapshot = || {
            Engine::new(
                "switch-test".into(),
                Config::default(),
                Product {
                    inst: "BTC-USDT".into(),
                    swap: false,
                    maintenance_rate: D::ZERO,
                    max_position_usdt: 1_000_000.into(),
                    max_leverage: D::ONE,
                },
            )
            .unwrap()
            .snapshot(1000, 0)
        };
        let local = snapshot();
        let mut remote = snapshot();
        remote.config.execution = "okx_demo".into();
        remote.position = D::from(123);
        let (_local_out, local_state) = watch::channel(local);
        let (remote_out, remote_state) = watch::channel(remote.clone());
        let (local_tx, mut local_rx) = mpsc::channel(2);
        let (remote_tx, mut remote_rx) = mpsc::channel(2);
        let disabled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = disabled.clone();
        let local_task = tokio::spawn(async move {
            match local_rx.recv().await.unwrap() {
                Command::Push(None, reply) => {
                    flag.store(true, std::sync::atomic::Ordering::SeqCst);
                    let _ = reply.send(Ok(()));
                }
                _ => panic!("Switch must only disable the local bridge"),
            }
        });
        let remote_task = tokio::spawn(async move {
            match remote_rx.recv().await.unwrap() {
                Command::Stop(reply) => {
                    assert!(disabled.load(std::sync::atomic::Ordering::SeqCst));
                    remote.running = false;
                    remote_out.send_replace(remote);
                    let _ = reply.send(Ok(()));
                }
                _ => panic!("Old remote must be stopped before switching"),
            }
        });
        stop_for_account_switch(vec![
            ("local".into(), local_tx, local_state.clone()),
            ("okx_demo".into(), remote_tx, remote_state.clone()),
        ])
        .await
        .unwrap();
        local_task.await.unwrap();
        remote_task.await.unwrap();
        assert!(local_state.borrow().running);
        assert!(!remote_state.borrow().running);
        assert_eq!(remote_state.borrow().position, D::from(123));
    }
    #[tokio::test]
    async fn failed_bridge_shutdown_does_not_continue_to_switch() {
        let s = Engine::new(
            "switch-failure".into(),
            Config::default(),
            Product {
                inst: "BTC-USDT".into(),
                swap: false,
                maintenance_rate: D::ZERO,
                max_position_usdt: 1_000_000.into(),
                max_leverage: D::ONE,
            },
        )
        .unwrap()
        .snapshot(1000, 0);
        let (_out, state) = watch::channel(s);
        let (tx, rx) = mpsc::channel(1);
        drop(rx);
        assert!(stop_for_account_switch(vec![("local".into(), tx, state)])
            .await
            .is_err());
    }
    #[tokio::test]
    async fn demo_quote_admission_uses_shared_time_and_full_uncertainty() {
        let server = MockExchange::start(false);
        let mut actor = fixture(&server).await;
        let now = actor.client.now_ms() + 30_000;
        actor.client =
            actor
                .client
                .with_time_source(Arc::new(move || server_core::okx::demo::TimeReading {
                    now_ms: now,
                    uncertainty_ms: Some(200),
                    rate: 1.09,
                }));
        actor.snapshot.book.as_mut().unwrap().exchange_ms = now - 100;
        actor.update_state();
        assert_eq!(actor.snapshot.now_ms, now);
        assert_eq!(actor.snapshot.clock_uncertainty_ms, Some(200));
        assert!(actor.data_ready());
        actor.snapshot.book.as_mut().unwrap().exchange_ms =
            now - actor.snapshot.config.max_age_ms as i64 + 100;
        actor.update_state();
        assert!(!actor.data_ready());
        assert_eq!(server.writes.load(std::sync::atomic::Ordering::SeqCst), 0);
    }
    #[test]
    fn unfunded_demo_authentication_is_not_reported_as_a_connection_failure() {
        let value = connection_balance(&[json!({"totalEq":"0","details":[]})]).unwrap();
        assert_eq!(value["equity"], "0");
        assert_eq!(value["available"], "0");
        assert_eq!(value["funding_required"], true);
        let funded = connection_balance(&[json!({"details":[
            {"ccy":"USDT","eq":"10000","availBal":"9000"}
        ]})])
        .unwrap();
        assert_eq!(funded["equity"], "10000");
        assert_eq!(funded["funding_required"], false);
        assert!(connection_balance(&[]).is_err());
        assert!(connection_balance(&[json!({"details":null})]).is_err());
        assert!(connection_balance(&[json!({"details":[{"ccy":"USDT","eq":"bad"}]})]).is_err());
    }
    #[test]
    fn order_identity_preserves_case_and_session_and_has_valid_alphabet() {
        let id = order_key("session-1", "strategy-000001");
        assert_eq!(id.len(), 32);
        assert!(id.chars().all(|c| c.is_ascii_alphanumeric()));
        assert_ne!(id, order_key("session-1", "STRATEGY-000001"));
        assert_ne!(id, order_key("session-2", "strategy-000001"));
    }
    #[test]
    fn usdt_amount_rounds_down_to_exchange_contract_step() {
        let d = |v: &str| v.parse::<D>().unwrap();
        assert_eq!(
            contracts_for_amount(d("1000"), d("67321.7"), d("0.01"), d("0.01")).unwrap(),
            d("1.48")
        );
        assert_eq!(
            contracts_for_amount(d("1"), d("67321.7"), d("0.01"), d("0.01")).unwrap(),
            D::ZERO
        );
        assert!(contracts_for_amount(D::ONE, D::ZERO, D::ONE, D::ONE).is_err());
    }

    struct MockExchange {
        base: String,
        writes: Arc<std::sync::atomic::AtomicUsize>,
        requests: Arc<std::sync::Mutex<Vec<String>>>,
        stop: Arc<std::sync::atomic::AtomicBool>,
        thread: Option<std::thread::JoinHandle<()>>,
    }
    impl MockExchange {
        fn start(unknown_ack: bool) -> Self {
            Self::with_mode(if unknown_ack { 1 } else { 0 }, 0)
        }
        fn with_mode(mode: u8, delay_ms: u64) -> Self {
            use std::io::{Read, Write};
            use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let writes = Arc::new(AtomicUsize::new(0));
            let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
            let stop = Arc::new(AtomicBool::new(false));
            let (w, r, s) = (writes.clone(), requests.clone(), stop.clone());
            let thread = std::thread::spawn(move || {
                let mut cl = String::new();
                for socket in listener.incoming() {
                    if s.load(Ordering::SeqCst) {
                        break;
                    }
                    let mut socket = socket.unwrap();
                    socket
                        .set_read_timeout(Some(Duration::from_secs(2)))
                        .unwrap();
                    let mut bytes = Vec::new();
                    let mut buf = [0u8; 4096];
                    let end = loop {
                        let n = socket.read(&mut buf).unwrap();
                        if n == 0 {
                            return;
                        }
                        bytes.extend_from_slice(&buf[..n]);
                        if let Some(p) = bytes.windows(4).position(|v| v == b"\r\n\r\n") {
                            break p + 4;
                        }
                    };
                    let headers = String::from_utf8(bytes[..end].to_vec()).unwrap();
                    let length = headers
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .and_then(|v| v.trim().parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    while bytes.len() < end + length {
                        let n = socket.read(&mut buf).unwrap();
                        if n == 0 {
                            return;
                        }
                        bytes.extend_from_slice(&buf[..n]);
                    }
                    let request = String::from_utf8(bytes).unwrap();
                    r.lock().unwrap().push(request.clone());
                    let path = headers
                        .lines()
                        .next()
                        .unwrap()
                        .split_whitespace()
                        .nth(1)
                        .unwrap();
                    let sent = w.load(Ordering::SeqCst) > 0;
                    let mut malformed = false;
                    let data = if headers.starts_with("POST /api/v5/trade/order ") {
                        w.fetch_add(1, Ordering::SeqCst);
                        let body: Value = serde_json::from_str(&request[end..]).unwrap();
                        cl = text(&body, "clOrdId");
                        assert_eq!(body["tdMode"], "cross");
                        assert_eq!(body["posSide"], "net");
                        assert_eq!(body["sz"], if sent { "7" } else { "10" });
                        malformed = mode == 1;
                        json!([{"sCode":match mode {2=>"50004",3=>"51008",4=>"51149",5=>"50071",6=>"51054",_=>"0"},"ordId":"exchange-1","clOrdId":cl}])
                    } else if path.starts_with("/api/v5/account/balance") {
                        json!([{"details":[{"ccy":"USDT","eq":if sent{"12345"}else{"10000"},"cashBal":"10000","availBal":"9000"}]}])
                    } else if path.starts_with("/api/v5/account/positions") {
                        if sent {
                            json!([{"instId":"BTC-USDT-SWAP","pos":"7","avgPx":"100","markPx":"110","upl":"0.7","posSide":"net","mgnMode":"cross"}])
                        } else {
                            json!([])
                        }
                    } else if path.starts_with("/api/v5/trade/fills-history") {
                        if sent {
                            let now = Utc::now().timestamp_millis().to_string();
                            json!([
                                {"billId":"12","ordId":"manual","clOrdId":"","ts":now,"side":"sell","fillPx":"110","fillSz":"3","fee":"-0.0033","feeCcy":"USDT","fillPnl":"0.3"},
                                {"billId":"11","ordId":"exchange-1","clOrdId":cl,"ts":now,"side":"buy","fillPx":"100","fillSz":"10","fee":"-0.01","feeCcy":"USDT","fillPnl":"0"}
                            ])
                        } else {
                            json!([])
                        }
                    } else if path.starts_with("/api/v5/trade/order?") {
                        json!([{"ordId":"exchange-1","clOrdId":cl,"state":"filled","avgPx":"100","accFillSz":"10","fee":"-0.01"}])
                    } else {
                        panic!("Unexpected mock endpoint {path}")
                    };
                    let body = if malformed {
                        "invalid acknowledgement".into()
                    } else if mode == 7 && headers.starts_with("POST /api/v5/trade/order ") {
                        json!({"code":"1","data":[]}).to_string()
                    } else {
                        json!({"code":if mode >= 2 && headers.starts_with("POST /api/v5/trade/order ") {"1"} else {"0"},"data":data}).to_string()
                    };
                    std::thread::sleep(Duration::from_millis(delay_ms));
                    let status = if mode == 8 && headers.starts_with("POST /api/v5/trade/order ") {
                        "408 Request Timeout"
                    } else {
                        "200 OK"
                    };
                    let response=format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body);
                    socket.write_all(response.as_bytes()).unwrap();
                }
            });
            Self {
                base,
                writes,
                requests,
                stop,
                thread: Some(thread),
            }
        }
    }
    impl Drop for MockExchange {
        fn drop(&mut self) {
            self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
            let _ = std::net::TcpStream::connect(self.base.trim_start_matches("http://"));
            let _ = self.thread.take().unwrap().join();
        }
    }
    async fn fixture(server: &MockExchange) -> DemoAccount {
        let config = Config {
            inst: "BTC-USDT-SWAP".into(),
            execution: "okx_demo".into(),
            ..Config::default()
        };
        let product = Product {
            inst: config.inst.clone(),
            swap: true,
            maintenance_rate: D::ZERO,
            max_position_usdt: D::from(1_000_000),
            max_leverage: D::ONE,
        };
        let now = Utc::now().timestamp_millis();
        let mut snapshot = Engine::new("test-okx".into(), config, product)
            .unwrap()
            .snapshot(now, 0);
        snapshot.exchange = Some(json!({"source":"okx_demo","orders":{}}));
        snapshot.connected = true;
        snapshot.book = Some(paper_trading::Book {
            exchange_ms: now,
            received_ms: now,
            received_tick: 0,
            sequence: 1,
            bids: vec![paper_trading::Level {
                price: D::from(99),
                size: D::from(1000),
            }],
            asks: vec![paper_trading::Level {
                price: D::from(100),
                size: D::from(1000),
            }],
        });
        // Windows 上并行创建的测试账户可能读到相同的系统时间。
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let folder = std::env::temp_dir().join(format!(
            "btcq-okx-test-{}-{}-{}",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let mut actor = DemoAccount {
            client: DemoClient::for_test(server.base.clone()),
            clock: None,
            snapshot,
            ct: D::new(1, 2),
            step: D::new(1, 2),
            minimum: D::new(1, 2),
            tick: D::new(1, 1),
            contracts: D::ZERO,
            seen: HashSet::new(),
            started: now - 1,
            last_sync: None,
            folder: folder.clone(),
            next_poll: Instant::now(),
            credential_uid: "test".into(),
            market: None,
            account_epoch: 0,
        };
        actor.sync().await.unwrap();
        std::fs::create_dir_all(&actor.folder).unwrap();
        actor
    }
    async fn roundtrip(unknown: bool) {
        let server = MockExchange::start(unknown);
        let mut actor = fixture(&server).await;
        let now = actor.client.now_ms();
        let folder = actor.folder.clone();
        let disabled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ignored = OrderRequest {
            client_order_id: "disabled-signal".into(),
            side: Side::Buy,
            size: D::from(10),
            limit: None,
            reduce_only: false,
            signal_ms: Some(now),
            close_all: false,
        };
        assert!(actor
            .submit_with_gate(ignored, Some(disabled))
            .await
            .is_err());
        assert_eq!(server.writes.load(std::sync::atomic::Ordering::SeqCst), 0);
        let request = OrderRequest {
            client_order_id: "strategy-1".into(),
            side: Side::Buy,
            size: D::from(10),
            limit: None,
            reduce_only: false,
            signal_ms: Some(now),
            close_all: false,
        };
        let order = actor.submit(request.clone()).await.unwrap();
        assert_eq!(order.status, if unknown { "unknown" } else { "pending" });
        // Repeating an identical intent only returns the recorded result.
        actor.submit(request).await.unwrap();
        assert_eq!(server.writes.load(std::sync::atomic::Ordering::SeqCst), 1);
        let journal: Snapshot =
            serde_json::from_slice(&std::fs::read(folder.join("snapshot.json")).unwrap()).unwrap();
        assert_eq!(journal.orders.len(), 1);
        assert!(journal.exchange.unwrap()["orders"]["strategy-1"]["clOrdId"].is_string());
        actor.sync().await.unwrap();
        assert_eq!(actor.snapshot.orders[0].status, "filled");
        assert_eq!(actor.snapshot.fill_count, 2);
        assert_eq!(actor.snapshot.fills[1].order_id, "strategy-1");
        assert_eq!(actor.snapshot.fills[0].order_id, "okx-manual");
        assert_eq!(actor.snapshot.position, D::new(77, 1));
        assert_eq!(actor.snapshot.equity, D::from(12345));
        // The mock intentionally returns a different position-snapshot UPL.
        // Balance.cashBal is authoritative even when parallel endpoints differ.
        assert_eq!(actor.snapshot.cash, D::from(10000));
        assert_eq!(actor.snapshot.unrealized, D::from(2345));
        assert_eq!(
            actor.snapshot.exchange.as_ref().unwrap()["position_upl"],
            "0.7"
        );
        assert_eq!(
            actor.snapshot.exchange.as_ref().unwrap()["available_balance"],
            "9000"
        );
        actor.sync().await.unwrap();
        assert_eq!(actor.snapshot.fill_count, 2);
        actor
            .submit(OrderRequest {
                client_order_id: "close-all".into(),
                side: Side::Sell,
                size: D::new(1, 8),
                limit: None,
                reduce_only: true,
                signal_ms: Some(actor.client.now_ms()),
                close_all: true,
            })
            .await
            .unwrap();
        assert_eq!(server.writes.load(std::sync::atomic::Ordering::SeqCst), 2);
        let requests = server.requests.lock().unwrap();
        for request in requests.iter() {
            assert!(request
                .to_ascii_lowercase()
                .contains("x-simulated-trading: 1"));
            assert!(request.to_ascii_lowercase().contains("ok-access-sign:"));
        }
        assert!(requests
            .iter()
            .find(|r| r.starts_with("POST"))
            .unwrap()
            .to_ascii_lowercase()
            .contains("exptime:"));
        std::fs::remove_dir_all(folder).unwrap();
    }
    #[tokio::test]
    async fn exchange_execution_and_manual_fills_update_authoritative_account() {
        roundtrip(false).await;
    }
    #[tokio::test]
    async fn lost_ack_is_queried_without_resending_order() {
        roundtrip(true).await;
    }
    fn intent(actor: &DemoAccount, id: &str) -> OrderRequest {
        OrderRequest {
            client_order_id: id.into(),
            side: Side::Buy,
            size: 10.into(),
            limit: None,
            reduce_only: false,
            signal_ms: Some(actor.client.now_ms()),
            close_all: false,
        }
    }
    #[tokio::test]
    async fn pre_order_poll_cannot_overwrite_post_order_state() {
        let server = MockExchange::start(false);
        let mut actor = fixture(&server).await;
        let epoch = actor.account_epoch;
        let old_batch = actor.poll().await.unwrap();
        actor.submit(intent(&actor, "new-entry")).await.unwrap();
        assert!(!actor.apply_polled(epoch, old_batch).unwrap());
        assert!(actor.last_sync.is_none());
        assert!(!actor.data_ready());
        actor.sync().await.unwrap();
        assert_eq!(actor.contracts, D::from(7));
        std::fs::remove_dir_all(actor.folder).unwrap();
    }
    #[tokio::test]
    async fn nested_timeout_remains_unknown_and_is_only_queried() {
        for mode in [2, 4, 5, 6, 7, 8] {
            let server = MockExchange::with_mode(mode, 0);
            let mut actor = fixture(&server).await;
            let req = intent(&actor, "timeout");
            assert_eq!(actor.submit(req.clone()).await.unwrap().status, "unknown");
            actor.submit(req).await.unwrap();
            actor.sync().await.unwrap();
            assert_eq!(actor.snapshot.orders[0].status, "filled");
            assert_eq!(server.writes.load(std::sync::atomic::Ordering::SeqCst), 1);
            std::fs::remove_dir_all(actor.folder).unwrap();
        }
    }
    #[tokio::test]
    async fn nested_rejection_preserves_specific_code() {
        let server = MockExchange::with_mode(3, 0);
        let mut actor = fixture(&server).await;
        let order = actor.submit(intent(&actor, "rejected")).await.unwrap();
        assert_eq!(order.status, "rejected");
        assert_eq!(order.reason, "OKX 拒单 code 51008");
        std::fs::remove_dir_all(actor.folder).unwrap();
    }
    #[tokio::test]
    async fn near_expiry_signal_still_gets_a_full_transport_budget() {
        let server = MockExchange::start(false);
        let mut actor = fixture(&server).await;
        let mut req = intent(&actor, "late");
        req.signal_ms = Some(actor.client.now_ms() - 800);
        assert_eq!(actor.submit(req.clone()).await.unwrap().status, "pending");
        let meta = &actor.snapshot.exchange.as_ref().unwrap()["orders"]["late"];
        let deadline = meta["deadline_ms"].as_i64().unwrap();
        let send = meta["send_ms"].as_i64().unwrap();
        assert_eq!(deadline - send, actor.snapshot.config.max_age_ms as i64);
        assert!(deadline > req.signal_ms.unwrap() + 1700);
        let requests = server.requests.lock().unwrap();
        assert!(requests.iter().any(|r| r
            .to_ascii_lowercase()
            .contains(&format!("exptime: {deadline}"))));
        std::fs::remove_dir_all(actor.folder).unwrap();
    }
    #[tokio::test]
    async fn slow_rest_poll_does_not_backlog_books_and_disconnect_invalidates_cache() {
        let server = MockExchange::with_mode(0, 30);
        let mut actor = fixture(&server).await;
        let (input, rx) = mpsc::channel(2);
        let (output, mut market) = watch::channel(None);
        actor.market = Some(market.clone());
        let pump = tokio::spawn(pump_market(rx, output));
        let poll = tokio::spawn(actor.poll());
        for sequence in 1..=100 {
            let mut book = actor.snapshot.book.clone().unwrap();
            book.sequence = sequence;
            input
                .send(WsEvent::Book("BTC-USDT-SWAP".into(), book, Instant::now()))
                .await
                .unwrap();
        }
        while market.borrow().as_ref().map(|(b, _)| b.sequence) != Some(100) {
            market.changed().await.unwrap();
        }
        assert!(!poll.is_finished(), "fixture must overlap a slow REST read");
        actor.apply_sync(poll.await.unwrap().unwrap()).unwrap();
        assert_eq!(actor.snapshot.book.as_ref().unwrap().sequence, 100);
        input
            .send(WsEvent::Disconnected("test".into()))
            .await
            .unwrap();
        while market.borrow().is_some() {
            market.changed().await.unwrap();
        }
        actor.update_state();
        assert!(!actor.snapshot.tradable);
        assert!(!actor.snapshot.connected);
        pump.abort();
        std::fs::remove_dir_all(actor.folder).unwrap();
    }
    #[tokio::test]
    async fn disconnected_full_close_is_retained_and_delivered_once_after_recovery() {
        let server = MockExchange::start(false);
        let mut actor = fixture(&server).await;
        actor.submit(intent(&actor, "entry")).await.unwrap();
        actor.sync().await.unwrap();
        actor.snapshot.connected = false;
        let mut close = intent(&actor, "exit");
        close.side = Side::Sell;
        close.reduce_only = true;
        close.close_all = true;
        close.signal_ms = Some(actor.client.now_ms() - 60_000);
        let enabled = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let (req, gate) = actor.mirror(close.clone(), enabled, false).await.unwrap();
        assert_eq!(
            actor.snapshot.exchange.as_ref().unwrap()["deferred_close"]["client_order_id"],
            "exit"
        );
        assert_eq!(server.writes.load(std::sync::atomic::Ordering::SeqCst), 1);
        actor.snapshot.connected = true;
        actor.snapshot.book.as_mut().unwrap().exchange_ms = actor.client.now_ms();
        actor.sync().await.unwrap();
        assert!(actor
            .mirror(req.clone(), gate.clone(), true)
            .await
            .is_none());
        actor.mirror(req, gate, true).await;
        assert_eq!(server.writes.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert!(actor.snapshot.exchange.as_ref().unwrap()["deferred_close"].is_null());
        assert!(actor.snapshot.exchange.as_ref().unwrap()["last_signal_error"].is_null());
        std::fs::remove_dir_all(actor.folder).unwrap();
    }
}
