//! Forward future strategy intents while local matching and accounting continue independently.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) struct Bridge {
    remote_id: String,
    commands: mpsc::Sender<Command>,
    snapshots: watch::Receiver<Snapshot>,
    enabled: Arc<AtomicBool>,
    error: Option<String>,
}
impl Drop for Bridge {
    fn drop(&mut self) {
        self.disable();
    }
}
impl Bridge {
    fn entry_pause(&self, local_position: paper_trading::Decimal) -> Option<String> {
        if !self.active() {
            return None;
        }
        let remote = self.snapshots.borrow();
        let fault = self.error.clone().or_else(|| {
            remote
                .exchange
                .as_ref()
                .and_then(|e| e["last_signal_error"].as_str().map(str::to_owned))
        });
        if let Some(error) = fault {
            return Some(format!("OKX 推送异常，暂停新增仓位：{error}"));
        }
        if !remote.tradable
            || remote
                .orders
                .iter()
                .any(|o| matches!(o.status.as_str(), "pending" | "unknown"))
        {
            return Some(format!("等待 OKX 核对，暂停新增仓位：{}", remote.reason));
        }
        let remote_position = remote.position_cost_usdt;
        if local_position.cmp(&paper_trading::Decimal::ZERO)
            != remote_position.cmp(&paper_trading::Decimal::ZERO)
        {
            return Some("本地与 OKX 持仓方向不同，暂停新增仓位，等待平仓核对".into());
        }
        None
    }
    pub(super) fn remote_running(&self) -> bool {
        !self.commands.is_closed() && self.snapshots.borrow().running
    }
    pub(super) fn active(&self) -> bool {
        self.enabled.load(Ordering::SeqCst)
    }
    pub(super) fn forward(&mut self, request: OrderRequest) {
        if !self.active() {
            return;
        }
        if self
            .commands
            .try_send(Command::Mirror(request, self.enabled.clone()))
            .is_err()
        {
            self.error = Some("推送队列不可用，该信号未发送，暂停新增仓位".into());
        }
    }
    pub(super) fn cancel(&mut self, id: String) {
        if !self.active() {
            return;
        }
        let (tx, _) = oneshot::channel();
        if self.commands.try_send(Command::Cancel(id, tx)).is_err() {
            self.error = Some("OKX 撤单未提交，请核对委托".into());
        }
    }
    pub(super) fn disable(&mut self) {
        self.enabled.store(false, Ordering::SeqCst);
        let (tx, _) = oneshot::channel();
        match self.commands.try_send(Command::Stop(tx)) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(command)) => {
                self.error = Some("推送已关闭，正在撤销 OKX 待执行委托".into());
                let sender = self.commands.clone();
                if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                    runtime.spawn(async move {
                        let _ = sender.send(command).await;
                    });
                }
            }
            Err(_) => self.error = Some("推送连接已结束，请核对 OKX 委托".into()),
        }
    }
    fn view(&self) -> serde_json::Value {
        let remote = self.snapshots.borrow();
        let exchange = remote.exchange.as_ref();
        let get = |key: &str| {
            exchange
                .and_then(|e| e.get(key))
                .cloned()
                .unwrap_or(serde_json::Value::Null)
        };
        let active = self.active() && remote.running;
        let reason = if !active && remote.running {
            "推送已关闭，OKX 委托和账户正在核对"
        } else {
            &remote.reason
        };
        json!({"enabled":active,"remote_id":self.remote_id,"connected":remote.connected,"tradable":remote.tradable,
            "profile_id":get("profile_id"),"execution":remote.config.execution,"account_name":remote.config.account_name,
            "reason":self.error.as_deref().unwrap_or(reason),"last_signal_error":self.error.as_ref().map(|e|json!(e)).unwrap_or_else(||get("last_signal_error")),
            "sent_signals":get("sent_signals"),"failed_signals":get("failed_signals"),"last_signal_ms":get("last_signal_ms"),
            "equity":remote.equity.to_string(),"available_balance":get("available_balance"),
            "position":remote.position.to_string(),"average_entry":remote.average_entry.to_string(),
            "fills":remote.fills.iter().take(100).collect::<Vec<_>>(),"fill_count":remote.fill_count,
            "synced_ms":get("synced_ms"),"retained_position":!active&&remote.position!=paper_trading::Decimal::ZERO})
    }
}
pub(super) fn decorate(mut snapshot: Snapshot, bridge: &Option<Bridge>) -> Snapshot {
    snapshot.okx_push = bridge.as_ref().map(Bridge::view);
    snapshot
}
pub(super) fn submit_local(
    engine: &mut Engine,
    bridge: &mut Option<Bridge>,
    request: OrderRequest,
    now: i64,
    tick: u64,
) -> Result<paper_trading::Order, String> {
    let duplicate = engine
        .orders
        .iter()
        .any(|o| o.request.client_order_id == request.client_order_id);
    // Reject through the normal order lifecycle so strategies receive an order
    // result instead of terminating on a transient HTTP error. Exits remain
    // available while new exposure is paused.
    let previous = engine.blocked.clone();
    if previous.is_none() && !request.reduce_only && !request.close_all {
        engine.blocked = bridge.as_ref().and_then(|b| b.entry_pause(engine.position));
    }
    let result = engine.submit(request.clone(), now, tick);
    engine.blocked = previous;
    if !duplicate && result.as_ref().is_ok_and(|o| o.status == "pending") {
        if let Some(bridge) = bridge {
            bridge.forward(request);
        }
    }
    result
}
pub(super) fn attach_allowed(snapshot: &Snapshot) -> Result<(), String> {
    if !snapshot.running || snapshot.config.execution != "local" {
        return Err("请先开始本地模拟，再开启 OKX 推送".into());
    }
    if snapshot.position_cost_usdt != paper_trading::Decimal::ZERO
        || snapshot
            .orders
            .iter()
            .any(|o| matches!(o.status.as_str(), "pending" | "unknown"))
    {
        return Err("请等待本地持仓平仓、委托完成后再开启推送，避免从半途仓位开始".into());
    }
    Ok(())
}
#[derive(serde::Deserialize)]
pub(super) struct Toggle {
    enabled: bool,
    #[serde(default)]
    profile_id: Option<String>,
    #[serde(default)]
    execution: Option<String>,
    #[serde(default)]
    live_confirmed: bool,
}
fn push_config(
    local: &Config,
    connected: Option<&super::okx_demo::ConnectedAccount>,
    target: &Toggle,
) -> Result<Config, String> {
    let current = connected.and_then(|a| a.profile_id.clone());
    if current != target.profile_id {
        return Err("当前连接账户已变化，请重新选择账户后推送".into());
    }
    let environment = connected
        .map(|a| a.credentials.environment)
        .unwrap_or_default();
    let execution = target.execution.as_deref().unwrap_or("okx_demo");
    if execution != environment.execution() {
        return Err("所选账户类型与推送环境不一致，推送未开启".into());
    }
    let mut config = local.clone();
    config.execution = execution.into();
    config.profile_id = current;
    config.live_confirmed =
        environment == server_core::okx::demo::Environment::Live && target.live_confirmed;
    config.strategy = None;
    config.validate()?;
    Ok(config)
}
pub(super) async fn toggle(
    State(st): State<crate::api::AppState>,
    Path(id): Path<String>,
    Json(toggle): Json<Toggle>,
) -> Result<Json<serde_json::Value>, Failure> {
    let _control = st.paper.push_control.lock().await;
    let (local, tx) = {
        let sessions = st.paper.sessions.lock().await;
        let local = sessions
            .get(&id)
            .ok_or_else(|| failure("本地模拟任务不存在"))?;
        let result = (local.snapshots.borrow().clone(), local.commands.clone());
        result
    };
    if !toggle.enabled {
        let (send, receive) = oneshot::channel();
        tx.send(Command::Push(None, send))
            .await
            .map_err(|_| failure("本地模拟任务不可用"))?;
        tokio::time::timeout(Duration::from_secs(3), receive)
            .await
            .map_err(|_| failure("关闭推送结果待确认，请刷新状态"))?
            .map_err(|_| failure("本地模拟任务不可用"))?
            .map_err(failure)?;
        return Ok(Json(json!({"enabled":false})));
    }
    let connected = st.paper.demo_credentials.lock().await.clone();
    let config = push_config(&local.config, connected.as_ref(), &toggle).map_err(failure)?;
    if local
        .okx_push
        .as_ref()
        .is_some_and(|p| p["enabled"] == true)
    {
        return Ok(Json(json!({"enabled":true})));
    }
    attach_allowed(&local).map_err(failure)?;
    tokio::time::timeout(Duration::from_secs(40), enable(st.clone(), tx, config))
        .await
        .map_err(|_| failure("连接超时，OKX 推送未开启；本地模拟继续运行"))?
}
struct EnableGuard {
    commands: mpsc::Sender<Command>,
    enabled: Arc<AtomicBool>,
    committed: bool,
}
impl Drop for EnableGuard {
    fn drop(&mut self) {
        if !self.committed {
            self.enabled.store(false, Ordering::SeqCst);
            let (send, _) = oneshot::channel();
            let _ = self.commands.try_send(Command::Stop(send));
        }
    }
}
async fn enable(
    st: crate::api::AppState,
    tx: mpsc::Sender<Command>,
    config: Config,
) -> Result<Json<serde_json::Value>, Failure> {
    let Json(remote) = super::okx_demo::create(st.paper.clone(), config, true).await?;
    let (commands, mut receiver) = {
        let sessions = st.paper.sessions.lock().await;
        let remote = sessions
            .get(&remote.id)
            .ok_or_else(|| failure("OKX 推送连接不可用"))?;
        (remote.commands.clone(), remote.snapshots.clone())
    };
    let flag = Arc::new(AtomicBool::new(false));
    let mut guard = EnableGuard {
        commands: commands.clone(),
        enabled: flag.clone(),
        committed: false,
    };
    // Do not forward before the selected account and its market data are ready.
    let ready = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if receiver.borrow().tradable {
                return Ok::<(), String>(());
            }
            receiver
                .changed()
                .await
                .map_err(|_| "OKX 连接已结束".to_string())?;
        }
    })
    .await;
    if !matches!(ready, Ok(Ok(()))) {
        let (send, _) = oneshot::channel();
        let _ = commands.send(Command::Stop(send)).await;
        return Err(failure(
            "OKX 行情或账户尚未就绪，推送未开启；本地模拟继续运行",
        ));
    }
    flag.store(true, Ordering::SeqCst);
    let bridge = Bridge {
        remote_id: remote.id,
        commands: commands.clone(),
        snapshots: receiver,
        enabled: flag.clone(),
        error: None,
    };
    let (send, receive) = oneshot::channel();
    if tx.send(Command::Push(Some(bridge), send)).await.is_err() {
        flag.store(false, Ordering::SeqCst);
        let (send, _) = oneshot::channel();
        let _ = commands.send(Command::Stop(send)).await;
        return Err(failure("本地任务已停止，未开启推送"));
    }
    let result = tokio::time::timeout(Duration::from_secs(3), receive)
        .await
        .map_err(|_| "开启推送结果待确认，请刷新状态".to_string())
        .and_then(|r| r.map_err(|_| "本地任务不可用".to_string()))
        .and_then(|r| r);
    if let Err(error) = result {
        flag.store(false, Ordering::SeqCst);
        let (send, _) = oneshot::channel();
        let _ = commands.send(Command::Stop(send)).await;
        return Err(failure(error));
    }
    guard.committed = true;
    Ok(Json(
        json!({"enabled":true,"profile_id":remote.config.profile_id,"execution":remote.config.execution,"account_name":remote.config.account_name}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn forwarding_is_bound_to_explicit_account_environment_and_live_consent() {
        let mut account=super::super::okx_demo::ConnectedAccount {
            credentials:serde_json::from_value(json!({"key":"offline-key","secret":"offline-secret","passphrase":"offline-pass","environment":"live"})).unwrap(),
            profile_id:Some("11111111111111111111111111111111".into()),name:Some("offline live".into())
        };
        let mut target: Toggle = serde_json::from_value(
            json!({"enabled":true,"profile_id":account.profile_id,"execution":"okx_live"}),
        )
        .unwrap();
        assert!(push_config(&Config::default(), Some(&account), &target).is_err());
        target.live_confirmed = true;
        let config = push_config(&Config::default(), Some(&account), &target).unwrap();
        assert_eq!(config.execution, "okx_live");
        assert_eq!(config.profile_id, account.profile_id);
        assert!(config.live_confirmed);
        target.profile_id = Some("22222222222222222222222222222222".into());
        assert!(push_config(&Config::default(), Some(&account), &target).is_err());
        target.profile_id = account.profile_id.clone();
        target.execution = None; // Legacy demo requests cannot implicitly become live.
        assert!(push_config(&Config::default(), Some(&account), &target).is_err());
        account.credentials.environment = server_core::okx::demo::Environment::Demo;
        assert_eq!(
            push_config(&Config::default(), Some(&account), &target)
                .unwrap()
                .execution,
            "okx_demo"
        );
    }
    fn snapshot() -> Snapshot {
        let c = Config::default();
        Engine::new(
            "local".into(),
            c,
            Product {
                inst: "BTC-USDT".into(),
                swap: false,
                maintenance_rate: paper_trading::Decimal::ZERO,
                max_position_usdt: 1000000.into(),
                max_leverage: 1.into(),
            },
        )
        .unwrap()
        .snapshot(1000, 0)
    }
    #[tokio::test]
    async fn forwarding_is_explicit_future_only_and_disabled_queue_items_are_cancelled() {
        let state = snapshot();
        let (snap_tx, snap_rx) = watch::channel(state.clone());
        let (tx, mut rx) = mpsc::channel(8);
        let mut bridge = Bridge {
            remote_id: "remote".into(),
            commands: tx,
            snapshots: snap_rx,
            enabled: Arc::new(AtomicBool::new(true)),
            error: None,
        };
        assert!(rx.try_recv().is_err()); // attaching does not replay history or create orders
        let request = OrderRequest {
            client_order_id: "new-signal".into(),
            side: paper_trading::Side::Buy,
            size: 10.into(),
            limit: None,
            reduce_only: false,
            signal_ms: Some(1000),
            close_all: false,
        };
        bridge.forward(request.clone());
        bridge.disable();
        match rx.recv().await.unwrap() {
            Command::Mirror(req, flag) => {
                assert_eq!(req, request);
                assert!(!flag.load(Ordering::SeqCst));
            }
            _ => panic!("expected signal"),
        }
        bridge.forward(request);
        assert!(matches!(rx.recv().await, Some(Command::Stop(_))));
        assert!(rx.try_recv().is_err());
        assert_eq!(state.config.execution, "local");
        assert_eq!(state.cash, snap_tx.borrow().cash);
    }
    #[test]
    fn attaching_to_a_half_open_local_position_is_rejected() {
        let mut state = snapshot();
        assert!(attach_allowed(&state).is_ok());
        state.position_cost_usdt = 1.into();
        assert!(attach_allowed(&state).is_err());
        state.position_cost_usdt = 0.into();
        state.running = false;
        assert!(attach_allowed(&state).is_err());
    }
    #[tokio::test]
    async fn local_matching_continues_and_duplicate_or_rejected_intents_are_not_pushed() {
        use paper_trading::{Book, Decimal as D, Level, Side};
        let c = Config::default();
        let mut engine = Engine::new(
            "local".into(),
            c,
            Product {
                inst: "BTC-USDT".into(),
                swap: false,
                maintenance_rate: D::ZERO,
                max_position_usdt: 1000000.into(),
                max_leverage: D::ONE,
            },
        )
        .unwrap();
        engine.on_book(Book {
            exchange_ms: 1000,
            received_ms: 1000,
            received_tick: 0,
            sequence: 1,
            bids: vec![Level {
                price: 100.into(),
                size: 1000.into(),
            }],
            asks: vec![Level {
                price: 101.into(),
                size: 1000.into(),
            }],
        });
        let (snap_tx, snap_rx) = watch::channel(engine.snapshot(1000, 0));
        let (tx, mut rx) = mpsc::channel(8);
        let mut bridge = Some(Bridge {
            remote_id: "remote".into(),
            commands: tx,
            snapshots: snap_rx,
            enabled: Arc::new(AtomicBool::new(true)),
            error: None,
        });
        let request = OrderRequest {
            client_order_id: "one".into(),
            side: Side::Buy,
            size: 10.into(),
            limit: None,
            reduce_only: false,
            signal_ms: Some(1000),
            close_all: false,
        };
        assert_eq!(
            submit_local(&mut engine, &mut bridge, request.clone(), 1000, 0)
                .unwrap()
                .status,
            "pending"
        );
        submit_local(&mut engine, &mut bridge, request.clone(), 1000, 0).unwrap();
        assert!(matches!(rx.recv().await, Some(Command::Mirror(_, _))));
        assert!(rx.try_recv().is_err());
        let bad = OrderRequest {
            client_order_id: "expired".into(),
            signal_ms: Some(1),
            ..request.clone()
        };
        assert_eq!(
            submit_local(&mut engine, &mut bridge, bad, 5000, 0)
                .unwrap()
                .status,
            "rejected"
        );
        assert!(rx.try_recv().is_err());
        engine.due(1050, 50);
        assert_eq!(engine.fills.len(), 1);
        assert_eq!(engine.config.execution, "local");
        // A failed push must pause new local exposure but still allow exits.
        let mut failed = snap_tx.borrow().clone();
        failed.exchange = Some(json!({"last_signal_error":"test rejection"}));
        snap_tx.send_replace(failed);
        let added = OrderRequest {
            client_order_id: "blocked-add".into(),
            ..request.clone()
        };
        let order = submit_local(&mut engine, &mut bridge, added, 1050, 50).unwrap();
        assert_eq!(order.status, "rejected");
        assert!(order.reason.contains("暂停新增仓位"));
        assert!(rx.try_recv().is_err());
        let exit = OrderRequest {
            client_order_id: "exit-during-fault".into(),
            side: Side::Sell,
            reduce_only: true,
            close_all: true,
            ..request.clone()
        };
        assert_eq!(
            submit_local(&mut engine, &mut bridge, exit, 1050, 50)
                .unwrap()
                .status,
            "pending"
        );
        assert!(matches!(rx.recv().await, Some(Command::Mirror(_, _))));
        bridge.as_mut().unwrap().disable();
        let _ = rx.recv().await;
        let next = OrderRequest {
            client_order_id: "local-only".into(),
            ..request
        };
        assert_eq!(
            submit_local(&mut engine, &mut bridge, next, 1050, 50)
                .unwrap()
                .status,
            "pending"
        );
        assert!(rx.try_recv().is_err());
    }
}
