//! 模拟账户 actor。撮合不等待数据库、文件或桌面端；盘口有界队列保留接收时刻。
use axum::{
    extract::{ws::Message, Path, State, WebSocketUpgrade},
    http::StatusCode,
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use chrono::Utc;
use paper_trading::{Config, Engine, OrderRequest, Product, Snapshot};
use serde_json::json;
use server_core::okx::{Sub, WsEvent};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, oneshot, watch, Mutex};
#[path = "paper_archive.rs"]
mod archive;
#[path = "okx_demo.rs"]
mod okx_demo;
#[path = "okx_push.rs"]
mod okx_push;

type Failure = (StatusCode, Json<serde_json::Value>);
fn failure(reason: impl Into<String>) -> Failure {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({"error":reason.into()})),
    )
}
struct Session {
    commands: mpsc::Sender<Command>,
    snapshots: watch::Receiver<Snapshot>,
}
enum Command {
    Push(
        Option<okx_push::Bridge>,
        oneshot::Sender<Result<(), String>>,
    ),
    Mirror(OrderRequest, Arc<std::sync::atomic::AtomicBool>),
    Ledger(oneshot::Sender<Snapshot>),
    Order(
        OrderRequest,
        oneshot::Sender<Result<paper_trading::Order, String>>,
    ),
    Cancel(String, oneshot::Sender<Result<(), String>>),
    Stop(oneshot::Sender<Result<(), String>>),
    Query(String, oneshot::Sender<Option<paper_trading::Order>>),
}
pub struct PaperService {
    demo_credentials: Mutex<Option<okx_demo::ConnectedAccount>>,
    push_control: Mutex<()>,
    sessions: Mutex<HashMap<String, Session>>,
    closing: std::sync::atomic::AtomicBool,
    history: Vec<Snapshot>,
    stopped_runs: Mutex<HashSet<String>>,
    url: String,
    proxy: Option<String>,
    archive: std::path::PathBuf,
    rest: Arc<server_core::okx::OkxRest>,
    clock: crate::exchange_clock::ExchangeClock,
}
impl PaperService {
    pub fn new(
        url: String,
        proxy: Option<String>,
        rest: Arc<server_core::okx::OkxRest>,
    ) -> Arc<Self> {
        let program = std::env::current_dir().unwrap_or_default();
        let archive = std::env::var_os("BTCQ_DATA_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| program.parent().unwrap_or(&program).join("BTCqdata"))
            .join("paper");
        let history = read_history(&archive);
        let clock = crate::exchange_clock::ExchangeClock::start(Arc::clone(&rest));
        Arc::new(Self {
            demo_credentials: Mutex::new(None),
            push_control: Mutex::new(()),
            sessions: Mutex::new(HashMap::new()),
            closing: false.into(),
            stopped_runs: Mutex::new(HashSet::new()),
            url,
            proxy,
            rest,
            archive,
            history,
            clock,
        })
    }
    pub async fn shutdown_local(&self) -> anyhow::Result<()> {
        self.closing
            .store(true, std::sync::atomic::Ordering::Release);
        let sessions: Vec<_> = self
            .sessions
            .lock()
            .await
            .values()
            .filter(|s| {
                let state = s.snapshots.borrow();
                state.archive.as_ref().is_some_and(|a| {
                    state.running || a.persisted < a.processed || a.error.is_some()
                })
            })
            .map(|s| s.commands.clone())
            .collect();
        let mut replies = vec![];
        for tx in sessions {
            let (send, recv) = oneshot::channel();
            tx.send(Command::Stop(send))
                .await
                .map_err(|_| anyhow::anyhow!("本地模拟会话不可用"))?;
            replies.push(recv);
        }
        for reply in replies {
            reply.await?.map_err(anyhow::Error::msg)?;
        }
        Ok(())
    }

    async fn demo_client(&self) -> Result<server_core::okx::demo::DemoClient, String> {
        let client = match self.demo_credentials.lock().await.clone() {
            Some(account) => server_core::okx::demo::DemoClient::new(account.credentials),
            None => server_core::okx::demo::DemoClient::load(),
        }?;
        Ok(client.with_time_source(self.clock.source()))
    }
}
pub fn routes() -> Router<crate::api::AppState> {
    Router::new()
        .route("/api/paper/okx-demo/status", get(okx_demo::status))
        .route("/api/paper/okx-demo/connect", post(okx_demo::connect_demo))
        .route("/api/paper/okx/connect", post(okx_demo::connect))
        .route("/api/paper/okx/status", get(okx_demo::status))
        .route("/api/paper/sessions/{id}/okx-push", post(okx_push::toggle))
        .route("/api/paper/sessions", get(list).post(create))
        .route("/api/paper/sessions/{id}", get(snapshot))
        .route("/api/paper/sessions/{id}/ledger", get(ledger))
        .route("/api/paper/sessions/{id}/orders", post(order))
        .route("/api/paper/sessions/{id}/orders/{order}", get(query_order))
        .route(
            "/api/paper/sessions/{id}/orders/{order}/cancel",
            post(cancel),
        )
        .route("/api/paper/sessions/{id}/stop", post(stop))
        .route("/api/paper/sessions/{id}/stream", get(stream))
        .route("/api/paper/runs/{id}/stop", post(stop_run))
}

/// Read-only connection check, also usable before the local database is started.
pub async fn check_okx_demo() -> Result<serde_json::Value, String> {
    okx_demo::check_client(server_core::okx::demo::DemoClient::load()?)
        .await
        .map(|Json(value)| value)
        .map_err(|(_, Json(value))| {
            value["error"]
                .as_str()
                .unwrap_or("OKX 连接检查失败")
                .to_string()
        })
}

fn supported_product(p: &server_core::types::Instrument) -> bool {
    p.trade_status == "live"
        && match p.inst_type {
            server_core::types::InstType::Spot => p.quote_ccy == "USDT",
            // 衍生品 quoteCcy 为空，使用结算币种和合约类型校验。
            server_core::types::InstType::Swap => {
                p.settle_ccy.as_deref() == Some("USDT") && p.ct_type.as_deref() == Some("linear")
            }
        }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn linear_swap_uses_settlement_currency_instead_of_spot_quote_field() {
        let raw = json!({"instId":"BTC-USDT-SWAP","instType":"SWAP","quoteCcy":"","settleCcy":"USDT","ctType":"linear","ctVal":"0.01","tickSz":"0.1","lotSz":"0.01","minSz":"0.01","state":"live"});
        let p = server_core::types::parse_instrument(&raw).unwrap().unwrap();
        assert!(supported_product(&p));
        let mut inverse = p.clone();
        inverse.ct_type = Some("inverse".into());
        assert!(!supported_product(&inverse));
        let mut offline = p;
        offline.trade_status = "suspend".into();
        assert!(!supported_product(&offline));
    }

    #[test]
    fn archive_keeps_all_trades_beyond_the_api_window() {
        use rust_decimal::Decimal as D;
        let product = Product {
            inst: "BTC-USDT".into(),
            swap: false,
            maintenance_rate: D::ZERO,
            max_position_usdt: D::from(1000000),
            max_leverage: D::ONE,
        };
        let mut engine = Engine::new("archive-test".into(), Config::default(), product).unwrap();
        for sequence in 1..=301 {
            engine.fills.push(paper_trading::Fill {
                sequence,
                order_id: format!("order-{sequence}"),
                timestamp_ms: sequence as i64,
                side: paper_trading::Side::Buy,
                price: D::from(100),
                size: D::ONE,
                fee: D::ZERO,
                quote_ms: sequence as i64,
                realized_pnl: None,
                account_after: None,
                execution_book: None,
            });
        }
        let api = engine.snapshot(1000, 1000);
        assert_eq!(api.fills.len(), 200);
        let archive = engine.archive_snapshot(1000, 1000);
        assert_eq!(archive.fills.len(), 301);
        assert_eq!(archive.fills.last().unwrap().sequence, 1);
        assert!(archive.book.is_none());
        let value = serde_json::to_value(&archive).unwrap();
        let restored = paper_trading::parse_snapshot(value).unwrap();
        assert_eq!(restored.fills.len(), 301);
    }

    #[test]
    fn restart_preserves_account_and_does_not_claim_pending_orders_were_canceled() {
        use rust_decimal::Decimal as D;
        let mut engine = Engine::new(
            "restart-test".into(),
            Config::default(),
            Product {
                inst: "BTC-USDT".into(),
                swap: false,
                maintenance_rate: D::ZERO,
                max_position_usdt: D::from(1000000),
                max_leverage: D::ONE,
            },
        )
        .unwrap();
        engine.cash = D::from(9900);
        engine.position = D::from(100);
        engine.average_entry = D::from(100);
        engine
            .submit(
                OrderRequest {
                    client_order_id: "last-pending".into(),
                    side: paper_trading::Side::Buy,
                    size: D::from(10),
                    limit: None,
                    reduce_only: false,
                    signal_ms: None,
                    close_all: false,
                },
                1000,
                0,
            )
            .unwrap();
        engine.orders[0].status = "pending".into();
        let original = engine.archive_snapshot(1000, 0);
        let recovered = recover_history(original.clone());
        assert_eq!(recovered.cash, original.cash);
        assert_eq!(recovered.position_cost_usdt, original.position_cost_usdt);
        assert_eq!(recovered.fills.len(), original.fills.len());
        assert_eq!(recovered.orders[0].status, "unknown");
        assert!(recovered.recovery_warning.is_some());
        assert!(recovered.reason.contains("保留未平仓"));
        assert!(!recovered.running && !recovered.tradable);
        assert_eq!(original.orders[0].status, "pending");
        let again = recover_history(recovered.clone());
        assert_eq!(again.recovery_warning, recovered.recovery_warning);
    }
}
async fn list(State(st): State<crate::api::AppState>) -> Json<Vec<Snapshot>> {
    Json(
        st.paper
            .sessions
            .lock()
            .await
            .values()
            .map(|s| s.snapshots.borrow().clone())
            .chain(st.paper.history.iter().cloned())
            .collect(),
    )
}
async fn snapshot(
    State(st): State<crate::api::AppState>,
    Path(id): Path<String>,
) -> Result<Json<Snapshot>, Failure> {
    let sessions = st.paper.sessions.lock().await;
    let snapshot = sessions
        .get(&id)
        .map(|s| s.snapshots.borrow().clone())
        .or_else(|| st.paper.history.iter().find(|s| s.id == id).cloned())
        .ok_or_else(|| failure("模拟记录不存在"))?;
    Ok(Json(snapshot))
}
async fn ledger(
    State(st): State<crate::api::AppState>,
    Path(id): Path<String>,
) -> Result<Json<Snapshot>, Failure> {
    if let Some(snapshot) = st.paper.history.iter().find(|s| s.id == id) {
        return Ok(Json(snapshot.clone()));
    }
    let tx = command_sender(&st, &id).await?;
    let (send, recv) = oneshot::channel();
    tx.try_send(Command::Ledger(send))
        .map_err(|_| failure("账本核对队列繁忙"))?;
    let wait = if id.ends_with("-okx") { 20 } else { 2 };
    let snapshot = tokio::time::timeout(Duration::from_secs(wait), recv)
        .await
        .map_err(|_| failure("完整账本核对超时，保持暂停"))?
        .map_err(|_| failure("会话不可用，保持暂停"))?;
    Ok(Json(snapshot))
}
async fn create(
    State(st): State<crate::api::AppState>,
    Json(config): Json<Config>,
) -> Result<Json<Snapshot>, Failure> {
    config.validate().map_err(failure)?;
    if matches!(config.execution.as_str(), "okx_demo" | "okx_live") {
        let _control = st.paper.push_control.lock().await;
        let require_flat = config.profile_id.is_some() || config.execution == "okx_live";
        return okx_demo::create(st.paper.clone(), config, require_flat).await;
    }
    // search 会确保完整产品目录已刷新；产品参数必须来自交易所。
    let _ = st.hub.search(&config.inst, 1).await;
    let p = st
        .hub
        .instrument(&config.inst)
        .await
        .ok_or_else(|| failure("交易所产品不存在或目录未就绪"))?;
    if !supported_product(&p) {
        return Err(failure("模拟支持可交易的 USDT 现货与 USDT 本位线性永续"));
    }
    let swap = p.inst_type == server_core::types::InstType::Swap;
    let (maintenance_rate, max_position) = if swap && config.use_position_tiers {
        let tiers = st
            .paper
            .rest
            .position_tiers(p.inst_type, "cross", p.inst_id.trim_end_matches("-SWAP"))
            .await
            .map_err(|e| failure(format!("无法读取保证金阶梯：{e}")))?;
        let tier = tiers.first().ok_or_else(|| failure("保证金阶梯为空"))?;
        (
            tier.mmr,
            tier.max_sz
                .unwrap_or(rust_decimal::Decimal::from(1_000_000_000)),
        )
    } else {
        (
            rust_decimal::Decimal::ZERO,
            rust_decimal::Decimal::from(1_000_000_000),
        )
    };
    let source_multiplier = if swap {
        p.ct_val.ok_or_else(|| failure("行情合约面值缺失"))?
    } else {
        rust_decimal::Decimal::ONE
    };
    let source_max = if swap && config.use_position_tiers {
        max_position * source_multiplier
    } else {
        rust_decimal::Decimal::from(1_000_000_000)
    };
    let product = Product {
        inst: p.inst_id,
        swap,
        maintenance_rate,
        max_position_usdt: rust_decimal::Decimal::from(1_000_000_000),
        max_leverage: if swap {
            p.max_lever.unwrap_or(rust_decimal::Decimal::ONE)
        } else {
            rust_decimal::Decimal::ONE
        },
    };
    // 与 stop_run 使用同一锁序，阻止尚在读取产品参数的启动请求漏过停止。
    let stopped = st.paper.stopped_runs.lock().await;
    if config
        .strategy
        .as_ref()
        .and_then(|s| s.run_id.as_ref())
        .is_some_and(|id| stopped.contains(id))
    {
        return Err(failure("模拟脚本已停止，取消账户创建"));
    }
    let mut sessions = st.paper.sessions.lock().await;
    if st.paper.closing.load(std::sync::atomic::Ordering::Acquire) {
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
            "最多保留 32 个会话、同时运行 4 个；历史已归档至 runtime/paper",
        ));
    }
    let id = format!("paper-{}-{}", Utc::now().timestamp_millis(), sessions.len());
    let mut engine = Engine::new(id.clone(), config, product).map_err(failure)?;
    let opened = st
        .paper
        .clock
        .reading()
        .map(|r| r.now_ms)
        .unwrap_or_else(|| Utc::now().timestamp_millis());
    engine.opened_ms = opened;
    let mut initial = engine.snapshot(opened, 0);
    let mut archive = archive::Archive::open(st.paper.archive.join(&id))
        .map_err(|e| failure(format!("无法创建模拟归档：{e}")))?;
    archive
        .record(&engine, initial.clone(), true)
        .await
        .map_err(failure)?;
    initial.archive = Some(archive.status());
    let (snap_tx, snap_rx) = watch::channel(initial.clone());
    let (cmd_tx, cmd_rx) = mpsc::channel(64);
    sessions.insert(
        id,
        Session {
            commands: cmd_tx,
            snapshots: snap_rx,
        },
    );
    let url = st.paper.url.clone();
    let proxy = st.paper.proxy.clone();
    tokio::spawn(run(
        engine,
        url,
        proxy,
        cmd_rx,
        snap_tx,
        archive,
        st.paper.rest.clone(),
        st.paper.clock.clone(),
        source_multiplier,
        source_max,
    ));
    Ok(Json(initial))
}
async fn command_sender(
    st: &crate::api::AppState,
    id: &str,
) -> Result<mpsc::Sender<Command>, Failure> {
    st.paper
        .sessions
        .lock()
        .await
        .get(id)
        .map(|s| s.commands.clone())
        .ok_or_else(|| failure("模拟会话不存在"))
}
async fn order(
    State(st): State<crate::api::AppState>,
    Path(id): Path<String>,
    Json(req): Json<OrderRequest>,
) -> Result<Json<paper_trading::Order>, Failure> {
    if req.client_order_id.starts_with("liquidation-") {
        return Err(failure("liquidation- 前缀由风险平仓预留"));
    }
    let tx = command_sender(&st, &id).await?;
    let (send, recv) = oneshot::channel();
    tx.try_send(Command::Order(req, send))
        .map_err(|_| failure("订单队列繁忙或会话已停止，请按幂等键查单"))?;
    let wait = if id.ends_with("-okx") { 12 } else { 2 };
    let result = tokio::time::timeout(Duration::from_secs(wait), recv)
        .await
        .map_err(|_| failure("提交超时，状态未知，请按原 client_order_id 查单，勿换键重发"))?
        .map_err(|_| failure("会话停止"))?;
    Ok(Json(result.map_err(failure)?))
}
async fn query_order(
    State(st): State<crate::api::AppState>,
    Path((id, coid)): Path<(String, String)>,
) -> Result<Json<paper_trading::Order>, Failure> {
    if let Some(snapshot) = st.paper.history.iter().find(|s| s.id == id) {
        return snapshot
            .orders
            .iter()
            .find(|o| o.request.client_order_id == coid)
            .cloned()
            .map(Json)
            .ok_or_else(|| failure("最后归档中未找到该委托，不能推断其从未提交"));
    }
    let tx = command_sender(&st, &id).await?;
    let (send, recv) = oneshot::channel();
    tx.try_send(Command::Query(coid, send))
        .map_err(|_| failure("命令队列繁忙"))?;
    Ok(Json(
        recv.await
            .map_err(|_| failure("会话停止"))?
            .ok_or_else(|| failure("订单不存在"))?,
    ))
}
async fn cancel(
    State(st): State<crate::api::AppState>,
    Path((id, coid)): Path<(String, String)>,
) -> Result<Json<serde_json::Value>, Failure> {
    let tx = command_sender(&st, &id).await?;
    let (send, recv) = oneshot::channel();
    tx.try_send(Command::Cancel(coid, send))
        .map_err(|_| failure("命令队列繁忙"))?;
    recv.await
        .map_err(|_| failure("会话停止"))?
        .map_err(failure)?;
    Ok(Json(json!({"ok":true})))
}
async fn stop(
    State(st): State<crate::api::AppState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, Failure> {
    let tx = command_sender(&st, &id).await?;
    let (send, recv) = oneshot::channel();
    tx.try_send(Command::Stop(send))
        .map_err(|_| failure("命令队列繁忙"))?;
    recv.await
        .map_err(|_| failure("会话停止"))?
        .map_err(failure)?;
    Ok(Json(json!({"ok":true})))
}
async fn stop_run(
    State(st): State<crate::api::AppState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, Failure> {
    let mut stopped = st.paper.stopped_runs.lock().await;
    stopped.insert(id.clone());
    let commands: Vec<_> = st
        .paper
        .sessions
        .lock()
        .await
        .values()
        .filter(|s| {
            s.snapshots
                .borrow()
                .config
                .strategy
                .as_ref()
                .and_then(|s| s.run_id.as_ref())
                == Some(&id)
        })
        .map(|s| s.commands.clone())
        .collect();
    drop(stopped);
    for tx in commands {
        let (send, recv) = oneshot::channel();
        tx.send(Command::Stop(send))
            .await
            .map_err(|_| failure("模拟会话不可用"))?;
        recv.await
            .map_err(|_| failure("模拟停止确认失败"))?
            .map_err(failure)?;
    }
    Ok(Json(json!({"ok":true})))
}
async fn stream(
    State(st): State<crate::api::AppState>,
    Path(id): Path<String>,
    ws: WebSocketUpgrade,
) -> Result<impl IntoResponse, Failure> {
    let mut receiver = st
        .paper
        .sessions
        .lock()
        .await
        .get(&id)
        .ok_or_else(|| failure("模拟会话不存在"))?
        .snapshots
        .clone();
    Ok(ws.on_upgrade(move |mut socket| async move {
        loop {
            let snapshot=receiver.borrow_and_update().clone();
            let Ok(body)=serde_json::to_string(&snapshot) else {break};
            // 慢客户端只取最新快照，不积压旧行情。
            if !matches!(tokio::time::timeout(Duration::from_secs(2),socket.send(Message::Text(body.into()))).await,Ok(Ok(()))) { break; }
            tokio::select! {
                result=receiver.changed()=>if result.is_err(){break},
                message=socket.recv()=>match message {Some(Ok(Message::Ping(bytes)))=>{let _=socket.send(Message::Pong(bytes)).await;},Some(Ok(Message::Close(_)))|None|Some(Err(_))=>break,_=>{}},
            }
        }
    }))
}
async fn run(
    mut engine: Engine,
    url: String,
    proxy: Option<String>,
    mut cmds: mpsc::Receiver<Command>,
    snapshots: watch::Sender<Snapshot>,
    mut archive: archive::Archive,
    rest: Arc<server_core::okx::OkxRest>,
    clock: crate::exchange_clock::ExchangeClock,
    source_multiplier: rust_decimal::Decimal,
    source_max: rust_decimal::Decimal,
) {
    let start = Instant::now();
    let mut push: Option<okx_push::Bridge> = None;
    let mut draining_push = false;
    let (feed_tx, mut feed_rx) = mpsc::channel(32);
    let mut subs = vec![Sub::books5(engine.config.inst.clone())];
    if engine.product.swap {
        for channel in ["mark-price", "funding-rate"] {
            if channel == "funding-rate" && !engine.config.include_funding {
                continue;
            }
            subs.push(Sub {
                channel: channel.into(),
                inst_id: engine.config.inst.clone(),
            });
        }
    }
    let feed = tokio::spawn(server_core::okx::ws::run(url, proxy, subs, feed_tx));
    let (fund_tx, mut fund_rx) =
        mpsc::channel::<server_core::error::Result<Vec<server_core::types::FundingRecord>>>(1);
    let mut funding_check = Instant::now() - Duration::from_secs(10);
    let mut funding_busy = false;
    let mut tick = tokio::time::interval(Duration::from_millis(5));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut publish_at = Instant::now();
    let mut feed_open = true;
    const CLOCK_WAIT: &str = "交易所时钟尚未校准或已过期，暂停成交";
    let now_ms = || {
        clock
            .reading()
            .map(|r| r.now_ms)
            .unwrap_or_else(|| clock.last_time_ms())
    };
    let mut backlog = false;
    loop {
        let mut changed = false;
        let mut stop_reply = None;
        let previous_revision = engine.revision;
        if let Some(error) = archive.status().error {
            if engine.blocked.as_ref() != Some(&error) {
                if let Some(p) = push.as_mut().filter(|p| p.active()) {
                    p.disable();
                }
                engine.blocked = Some(error);
                changed = true;
            }
        }
        if let Some(reading) = clock.reading() {
            if engine.clock_offset_ms.is_none() && engine.fills.is_empty() {
                engine.opened_ms = reading.now_ms;
            }
            engine.clock_offset_ms = Some(reading.offset_ms);
            engine.clock_uncertainty_ms = Some(reading.uncertainty_ms);
            engine.clock_rate = Some(reading.rate);
            if engine
                .blocked
                .as_deref()
                .is_some_and(|s| s.starts_with(CLOCK_WAIT))
            {
                engine.blocked = None;
                changed = true;
            }
        } else if engine.blocked.is_none()
            || engine
                .blocked
                .as_deref()
                .is_some_and(|s| s.starts_with(CLOCK_WAIT))
        {
            let reason = format!("{CLOCK_WAIT} · {}", clock.pause_reason());
            if engine.blocked.as_ref() != Some(&reason) {
                engine.blocked = Some(reason);
                changed = true;
            }
        }
        tokio::select! {
            event=feed_rx.recv(),if feed_open && engine.running=>match event {
                Some(WsEvent::Book(_,mut b,received))=>{clock.observe_timestamp(b.exchange_ms,received);let Some(r)=clock.reading() else {continue;};engine.clock_offset_ms=Some(r.offset_ms);engine.clock_uncertainty_ms=Some(r.uncertainty_ms);engine.clock_rate=Some(r.rate); b.received_ms=r.now_ms-received.elapsed().as_millis() as i64; b.received_tick=(start.elapsed().as_millis() as u64).saturating_sub(received.elapsed().as_millis() as u64);for l in b.bids.iter_mut().chain(b.asks.iter_mut()){l.size*=l.price*source_multiplier;}
                    engine.product.max_position_usdt=source_max*b.bids[0].price;engine.on_book(b);},
                Some(WsEvent::Disconnected(_))=>{engine.disconnect();changed=true;},
                Some(WsEvent::Mark(_,ts,price))=>{clock.observe_timestamp(ts,Instant::now());if let Some(r)=clock.reading(){engine.clock_offset_ms=Some(r.offset_ms);engine.clock_uncertainty_ms=Some(r.uncertainty_ms);engine.clock_rate=Some(r.rate);}engine.on_mark(ts,price)},
                Some(WsEvent::FundingTime(_,time))=>engine.on_funding_time(time),
                None=>{engine.disconnect();feed_open=false;changed=true;},
                _=>{},
            },
            _=tick.tick(),if engine.running||draining_push=>{
                if engine.running{changed|=engine.due(now_ms(),start.elapsed().as_millis() as u64);}
                else if !push.as_ref().is_some_and(|p|p.remote_running()){draining_push=false;changed=true;}
            },
            cmd=cmds.recv()=>match cmd {
                Some(Command::Ledger(reply))=>{
                    let mut ledger=okx_push::decorate(engine.archive_snapshot(now_ms(),start.elapsed().as_millis() as u64),&push);
                    ledger.archive=Some(archive.status());
                    let _=reply.send(ledger);
                },
                Some(Command::Push(bridge,reply))=>{
                    let result=if let Some(bridge)=bridge {
                        let state=engine.snapshot(now_ms(),start.elapsed().as_millis() as u64);
                        match okx_push::attach_allowed(&state){Ok(())=>{if let Some(old)=push.as_mut(){old.disable();}push=Some(bridge);Ok(())},Err(e)=>Err(e)}
                    }else{if let Some(p)=push.as_mut(){p.disable();}Ok(())};
                    engine.revision+=1;changed=true;let _=reply.send(result);
                },
                Some(Command::Mirror(_, _))=>{},
                Some(Command::Order(req,reply))=>{
                    let result=okx_push::submit_local(&mut engine,&mut push,req,now_ms(),start.elapsed().as_millis() as u64);
                    let _=reply.send(result);changed=true;
                },
                Some(Command::Cancel(id,reply))=>{let result=engine.cancel(&id);if result.is_ok(){if let Some(p)=push.as_mut(){p.cancel(id);}}let _=reply.send(result);changed=true;},
                Some(Command::Stop(reply))=>{if let Some(p)=push.as_mut(){p.disable();draining_push=true;}engine.stop();stop_reply=Some(reply);changed=true;},
                Some(Command::Query(id,reply))=>{let _=reply.send(engine.orders.iter().find(|o|o.request.client_order_id==id).cloned());},
                None=>{feed.abort();break;},
            },
            result=fund_rx.recv(),if funding_busy=>{
                funding_busy=false;funding_check=Instant::now();
                if let Some(Ok(records))=result {
                    for record in records {if let Some(rate)=record.realized_rate{changed|=engine.settle_funding(record.funding_ts.timestamp_millis(),rate);}}
                }
            },
        }
        if engine.running
            && engine.pending_funding.is_some()
            && !funding_busy
            && funding_check.elapsed() >= Duration::from_secs(5)
        {
            let rest = rest.clone();
            let tx = fund_tx.clone();
            let inst = engine.config.inst.clone();
            funding_busy = true;
            tokio::spawn(async move {
                let result = rest.funding_rate_history(&inst, None, 20).await;
                let _ = tx.send(result).await;
            });
        }
        changed |= previous_revision != engine.revision;
        if changed || publish_at.elapsed() >= Duration::from_millis(100) {
            let now = now_ms();
            let tick = start.elapsed().as_millis() as u64;
            let mut snapshot = okx_push::decorate(engine.snapshot(now, tick), &push);
            let mut saved = Ok(());
            if changed || backlog {
                saved = if let Some(error) = archive.status().error {
                    Err(error)
                } else {
                    archive
                        .record(
                            &engine,
                            snapshot.clone(),
                            stop_reply.is_some() || !engine.running,
                        )
                        .await
                };
                if let Err(error) = &saved {
                    backlog = archive.status().error.is_none();
                    if let Some(p) = push.as_mut().filter(|p| p.active()) {
                        p.disable();
                    }
                    engine.blocked = Some(error.clone());
                    snapshot.tradable = false;
                    snapshot.reason = error.clone();
                } else if backlog {
                    backlog = false;
                    if engine.blocked.as_deref() == Some("模拟归档积压，暂停成交") {
                        engine.blocked = None;
                    }
                }
            }
            let mut progress = archive.status();
            if let Err(error) = &saved {
                progress.error = Some(error.clone());
            }
            snapshot.archive = Some(progress);
            snapshots.send_replace(snapshot);
            if let Some(reply) = stop_reply {
                let _ = reply.send(saved);
            }
            publish_at = Instant::now();
        }
        // 停止会话保留查询与幂等查单功能，但不再消耗行情连接。
        if !engine.running {
            feed.abort();
        }
    }
}

fn read_history(root: &std::path::Path) -> Vec<Snapshot> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return vec![];
    };
    entries
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            if let Some(snapshot) = archive::recover(&path) {
                return Some(recover_history(snapshot));
            }
            let value = (|| {
                use std::io::{Read, Seek, SeekFrom};
                let mut file = std::fs::File::open(path.join("events.jsonl")).ok()?;
                let length = file.metadata().ok()?.len();
                file.seek(SeekFrom::Start(length.saturating_sub(4 * 1024 * 1024)))
                    .ok()?;
                let mut bytes = Vec::new();
                file.read_to_end(&mut bytes).ok()?;
                bytes
                    .split(|b| *b == b'\n')
                    .rev()
                    .find_map(|line| serde_json::from_slice(line).ok())
            })()?;
            let snapshot = paper_trading::parse_snapshot(value).ok()?;
            Some(recover_history(snapshot))
        })
        .collect()
}

fn recover_history(mut snapshot: Snapshot) -> Snapshot {
    if let Some(push) = snapshot.okx_push.as_mut() {
        push["enabled"] = false.into();
        push["reason"] = "历史推送记录；重启后未恢复推送".into();
    }
    if snapshot.running {
        let pending = snapshot
            .orders
            .iter()
            .filter(|o| o.status == "pending")
            .count();
        let warning = format!("服务重启，策略已中断；仅保留最后归档状态（{}），未确认委托 {} 笔。未落盘变更无法确认，不自动续跑或重发委托。", snapshot.now_ms, pending);
        for order in snapshot.orders.iter_mut().filter(|o| o.status == "pending") {
            order.status = "unknown".into();
            order.reason = "服务重启前的委托结果未确认，请核对完整账本".into();
        }
        snapshot.recovery_warning = Some(match snapshot.recovery_warning.take() {
            Some(previous) => format!("{previous}；{warning}"),
            None => warning,
        });
        snapshot.reason = "服务重启，中断待核对".into();
    } else {
        snapshot.reason = "已停止 / 历史记录".into();
    }
    if snapshot.position_cost_usdt != rust_decimal::Decimal::ZERO
        || snapshot.position != rust_decimal::Decimal::ZERO
    {
        snapshot.reason.push_str(" · 保留未平仓，停止不代表平仓");
    }
    snapshot.running = false;
    snapshot.tradable = false;
    snapshot.connected = false;
    snapshot
}
