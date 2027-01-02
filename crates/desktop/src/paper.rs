//! 模拟列表管理启停，详情只展示结果与脚本设置。
use crate::{
    paper_store::{self, Record},
    script,
    strategy_files::Choice,
    Message,
};
use futures_util::{SinkExt, StreamExt};
use iced::{Subscription, Task};
use paper_trading::Snapshot;
use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};
#[path = "paper_account.rs"]
mod account_view;
#[path = "paper_catalog.rs"]
mod catalog_view;
#[path = "paper_chart.rs"]
mod chart;
#[path = "paper_launch.rs"]
mod launch_view;
#[path = "paper_view.rs"]
mod view;
pub use launch_view::RunAccount;
#[path = "paper_push.rs"]
mod push_view;
#[derive(Clone, Debug)]
pub enum Msg {
    ConfigureOkx,
    AccountsForSettings,
    NewOkx,
    EditOkx,
    UseSavedOkx(String),
    EditSavedOkx(String),
    DeleteSavedOkx(String),
    OkxName(String),
    SaveOkx,
    ConfirmOkxSwitch,
    CancelOkxConfirmation,
    DeleteOkx,
    ConfirmDeleteOkx,
    CloseOkx,
    OkxKey(crate::okx_config::SecretInput),
    OkxSecret(crate::okx_config::SecretInput),
    OkxPassphrase(crate::okx_config::SecretInput),
    OkxRegion(String),
    OkxEnvironment(String),
    ConnectOkx,
    OkxConnected(String, Result<crate::okx_config::Connection, String>),
    Push(String, bool),
    PushChanged(String, Result<serde_json::Value, String>),
    SelectPushAccount(RunAccount),
    ConfirmPush,
    ManagePushAccounts,
    Search(String),
    Select(crate::catalog::Select),
    DeleteMany(Vec<String>, crate::deletion::Mode),
    Deleted(crate::deletion::Outcome),
    Sort(crate::catalog::SortBy),
    Refresh,
    Sessions(Result<Vec<Snapshot>, String>),
    Loaded(Result<(Vec<Snapshot>, Vec<Record>), String>),
    Library(script::Msg),
    Worker(String, script::Msg),
    Start(Choice),
    SelectRunAccount(RunAccount),
    ConfirmStart,
    ManageRunAccounts,
    StartSession(String),
    Stop(String),
    Stopped(String, Result<(), String>),
    ForceStop(String),
    Detail(String),
    Back,
    Logs(Option<String>),
    Delete(String),
    Preview(String, Result<serde_json::Value, String>),
    Snapshot(String, Box<Snapshot>),
    Disconnected(String),
}
#[cfg(test)]
mod connection_tests {
    use super::*;
    #[test]
    fn switching_a_saved_account_requires_confirmation_and_keeps_local_strategy_running() {
        let mut state = State::default();
        let first = crate::okx_config::Profile {
            id: "1111111111111111".into(),
            name: "第一账户".into(),
            region: "global".into(),
            environment: "demo".into(),
            key_hint: "•••• 1111".into(),
            revision: 1,
        };
        let second = crate::okx_config::Profile {
            id: "2222222222222222".into(),
            name: "第二账户".into(),
            region: "global".into(),
            environment: "demo".into(),
            key_hint: "•••• 2222".into(),
            revision: 1,
        };
        state.profiles = crate::okx_config::Catalog {
            active: Some(first.id.clone()),
            accounts: vec![first, second.clone()],
        };
        let mut snapshot = paper_trading::Engine::new(
            "switch-ui".into(),
            paper_trading::Config::default(),
            paper_trading::Product {
                inst: "BTC-USDT".into(),
                swap: false,
                maintenance_rate: 0.into(),
                max_position_usdt: 1_000_000.into(),
                max_leverage: 1.into(),
            },
        )
        .unwrap()
        .snapshot(1000, 0);
        snapshot.okx_push = Some(serde_json::json!({"enabled":true}));
        state.sessions.push(snapshot);
        let _ = state.update(Msg::UseSavedOkx(second.id.clone()));
        assert!(
            matches!(&state.account_confirmation,Some(account_view::Confirmation::Switch(id)) if id==&second.id)
        );
        assert!(!state.okx_checking);
        assert!(state.sessions[0].running);
        let _ = state.update(Msg::CancelOkxConfirmation);
        assert!(state.account_confirmation.is_none());
        assert_eq!(
            state.sessions[0].okx_push.as_ref().unwrap()["enabled"],
            true
        );
    }
    #[cfg(windows)]
    #[test]
    fn credentials_changed_in_another_window_invalidate_cached_authentication() {
        let store = crate::okx_config::Store::default();
        let mut credentials = crate::okx_config::from_fields(
            "isolated-cache-key",
            "isolated-cache-secret",
            "isolated-cache-pass",
            "global",
        )
        .unwrap();
        let profile = store.save(None, "缓存校验账户", &credentials).unwrap();
        let mut state = State::default();
        state.okx_connected = true;
        state.authenticated_profile = Some(profile.binding());
        credentials.secret = "isolated-cache-rotated-secret".into();
        store
            .save(Some(&profile.id), "缓存校验账户", &credentials)
            .unwrap();
        state.reload_accounts().unwrap();
        assert!(!state.okx_connected);
        store.delete(&profile.id).unwrap();
    }
    #[test]
    fn service_reconnection_invalidates_cached_okx_authentication() {
        let mut state = State::default();
        state.okx_connected = true;
        state.okx_status = Some("previous connection".into());
        state.service_reconnecting();
        assert!(!state.okx_connected);
        assert!(state.okx_status.is_none());
        state.okx_connected = true;
        let _ = state.update(Msg::Loaded(Err("service offline".into())));
        assert!(!state.okx_connected);
        use paper_trading::{Config, Decimal as D, Engine, Product};
        let mut historical = Engine::new(
            "test-history".into(),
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
        historical.config.strategy = Some(
            serde_json::from_value(serde_json::json!({
                "name":"connection-test", "timeframe":"1m", "event_mode":"bar", "parameters":{}
            }))
            .unwrap(),
        );
        historical.running = false;
        historical.okx_push = Some(serde_json::json!({"enabled":true}));
        let _ = state.update(Msg::Loaded(Ok((vec![historical.clone()], vec![]))));
        assert_eq!(state.sessions.len(), 1);
        assert!(
            !state.okx_connected,
            "historical push status is not current authentication"
        );
        historical.running = true;
        let _ = state.update(Msg::Loaded(Ok((vec![historical], vec![]))));
        assert!(state.okx_connected);
    }
}
struct Worker {
    runner: script::State,
    choice: Choice,
}
pub struct State {
    pub(crate) deleting: bool,
    launch: Option<launch_view::Launch>,
    profiles: crate::okx_config::Catalog,
    selected_profile: Option<String>,
    account_manager_open: bool,
    account_confirmation: Option<account_view::Confirmation>,
    account_form: Option<account_view::Form>,
    okx_connected: bool,
    authenticated_profile: Option<String>,
    push_dialog: Option<push_view::PushDialog>,
    push_busy: HashSet<String>,
    okx_status: Option<String>,
    okx_checking: bool,
    pub active: Option<String>,
    pub service_waiting: bool,
    sessions: Vec<Snapshot>,
    records: Vec<Record>,
    library: script::State,
    workers: HashMap<String, Worker>,
    previews: HashMap<String, Result<serde_json::Value, String>>,
    preview_busy: HashSet<String>,
    stopping: HashSet<String>,
    auto_start: bool,
    connection_error: Option<String>,
    error: Option<String>,
    loading: bool,
    equity: Vec<(i64, f64)>,
    received: Option<Instant>,
    peak: f64,
    max_drawdown: f64,
    deleted: Vec<crate::deletion::Entry>,
    pub(crate) sort: crate::catalog::Sort,
    selection: crate::catalog::Selection,
    search: String,
}
impl Default for State {
    fn default() -> Self {
        let mut library = script::State::default();
        library.paper_mode = true;
        let profiles = crate::okx_config::Store::default()
            .catalog()
            .unwrap_or_default();
        let selected_profile = profiles
            .current()
            .or_else(|| profiles.accounts.first())
            .map(|p| p.id.clone());
        Self {
            deleting: false,
            launch: None,
            profiles,
            selected_profile,
            account_manager_open: false,
            account_confirmation: None,
            account_form: None,
            okx_connected: false,
            authenticated_profile: None,
            push_dialog: None,
            push_busy: HashSet::new(),
            okx_status: None,
            okx_checking: false,
            active: None,
            service_waiting: false,
            sessions: vec![],
            records: vec![],
            library,
            workers: HashMap::new(),
            previews: HashMap::new(),
            preview_busy: HashSet::new(),
            stopping: HashSet::new(),
            auto_start: false,
            connection_error: None,
            error: None,
            loading: false,
            equity: vec![],
            received: None,
            peak: 1.,
            max_drawdown: 0.,
            deleted: vec![],
            sort: Default::default(),
            selection: Default::default(),
            search: String::new(),
        }
    }
}
fn remap(msg: Message) -> Message {
    match msg {
        Message::Script(m) => Message::Paper(Msg::Library(m)),
        other => other,
    }
}
fn worker_map(id: String, msg: Message) -> Message {
    match msg {
        Message::Script(m) => Message::Paper(Msg::Worker(id, m)),
        other => other,
    }
}
fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap()
}
async fn stop_run(run: Option<String>, session: Option<String>) -> Result<(), String> {
    let url = if let Some(id) = run {
        format!("{}/api/paper/runs/{id}/stop", crate::base())
    } else if let Some(id) = session {
        format!("{}/api/paper/sessions/{id}/stop", crate::base())
    } else {
        return Ok(());
    };
    let result = http().post(url).send().await.map_err(|e| e.to_string())?;
    if result.status().is_success() {
        Ok(())
    } else {
        Err(result.text().await.unwrap_or_default())
    }
}
impl State {
    pub(crate) fn forget_deleted(&mut self, entry: &crate::deletion::Entry) {
        self.sessions.retain(|s| !entry.hidden_ids.contains(&s.id));
        if self
            .active
            .as_ref()
            .is_some_and(|id| entry.hidden_ids.contains(id))
        {
            self.active = None;
        }
        self.library.discard_deleted_sources(&entry.targets);
    }
    pub(crate) fn apply_editor_preferences(&mut self, size: u16) {
        self.library.font_size = size;
        self.library.read_output();
        for (id, worker) in self.workers.iter_mut() {
            worker.runner.font_size = size;
            if self.active.as_ref() == Some(id) {
                worker.runner.read_output();
            }
        }
    }
    pub(crate) fn service_reconnecting(&mut self) {
        // The WSL service owns the authenticated client only in memory.
        self.okx_connected = false;
        self.authenticated_profile = None;
        self.okx_status = None;
    }
    pub fn heading(&self) -> (&'static str, String) {
        if let Some(id) = &self.active {
            let name = self
                .sessions
                .iter()
                .find(|s| &s.id == id)
                .and_then(|s| s.config.strategy.as_ref())
                .map(|s| s.name.clone())
                .unwrap_or_default();
            return ("运行详情", name);
        }
        let running = self
            .sessions
            .iter()
            .filter(|s| s.running && s.config.strategy.is_some())
            .count();
        let mut origins = HashSet::new();
        let mut count = 0;
        for s in self.sessions.iter().filter(|s| s.config.strategy.is_some()) {
            let group = self
                .record(&s.id)
                .map(|r| {
                    crate::data::user_path(&r.origin)
                        .to_string_lossy()
                        .to_lowercase()
                })
                .unwrap_or_else(|| s.config.strategy.as_ref().unwrap().name.clone());
            if origins.insert(group) || s.running {
                count += 1;
            }
        }
        for choice in self.library.choices() {
            let origin = crate::data::user_path(&choice.manifest.origin)
                .to_string_lossy()
                .to_lowercase();
            if origins.insert(origin) {
                count += 1;
            }
        }
        (
            "模拟运行",
            if running > 0 {
                format!("{count} 个策略 · {running} 个运行中")
            } else {
                format!("{count} 个策略")
            },
        )
    }
    pub fn launch(&mut self, path: std::path::PathBuf) -> Task<Message> {
        self.auto_start = true;
        self.library
            .update(script::Msg::Picked(Some((path, None))))
            .map(remap)
    }
    fn preview(&mut self, choice: Choice) -> Task<Message> {
        let id = paper_store::source_id(&choice);
        if self.previews.contains_key(&id) || !self.preview_busy.insert(id.clone()) {
            return Task::none();
        }
        Task::perform(paper_store::preview(choice), move |r| {
            Message::Paper(Msg::Preview(id.clone(), r))
        })
    }
    pub fn update(&mut self, msg: Msg) -> Task<Message> {
        match msg {
            msg @ (Msg::ConfigureOkx
            | Msg::AccountsForSettings
            | Msg::NewOkx
            | Msg::EditOkx
            | Msg::UseSavedOkx(_)
            | Msg::EditSavedOkx(_)
            | Msg::DeleteSavedOkx(_)
            | Msg::OkxName(_)
            | Msg::SaveOkx
            | Msg::ConfirmOkxSwitch
            | Msg::CancelOkxConfirmation
            | Msg::DeleteOkx
            | Msg::ConfirmDeleteOkx
            | Msg::CloseOkx
            | Msg::OkxKey(_)
            | Msg::OkxSecret(_)
            | Msg::OkxPassphrase(_)
            | Msg::OkxRegion(_)
            | Msg::OkxEnvironment(_)
            | Msg::ConnectOkx
            | Msg::OkxConnected(_, _)) => self.update_account(msg),
            Msg::Push(id, true) => self.open_push_picker(id),
            Msg::Push(id, false) => self.send_push(id, None),
            Msg::SelectPushAccount(account) => self.select_push_account(account),
            Msg::ConfirmPush => self.confirm_push(),
            Msg::ManagePushAccounts => {
                if self.push_request_pending() || self.okx_checking {
                    return Task::none();
                }
                self.push_dialog = None;
                self.update(Msg::ConfigureOkx)
            }
            Msg::PushChanged(id, result) => {
                self.push_busy.remove(&id);
                self.finish_push_request(&id, &result);
                match result {
                    Ok(value) => {
                        if let Some(session) = self.sessions.iter_mut().find(|s| s.id == id) {
                            let push = session
                                .okx_push
                                .get_or_insert_with(|| serde_json::json!({}));
                            push["enabled"] = value["enabled"].clone();
                            for key in ["profile_id", "execution", "account_name"] {
                                if let Some(v) = value.get(key) {
                                    push[key] = v.clone();
                                }
                            }
                        }
                        self.error = None;
                    }
                    Err(error) => {
                        self.okx_connected = false;
                        self.error = Some(error);
                    }
                }
                self.update(Msg::Refresh)
            }
            Msg::Search(query) => {
                self.search = query;
                self.selection.update(crate::catalog::Select::Clear);
                Task::none()
            }
            Msg::Select(action) => {
                self.selection.update(action);
                Task::none()
            }
            Msg::Sort(by) => {
                self.sort.select(by);
                Task::none()
            }
            Msg::Library(m) => {
                if matches!(m, script::Msg::Run) {
                    if let Some(choice) = self.library.selected_choice().cloned() {
                        return self.update(Msg::Start(choice));
                    }
                }
                let imported = match &m {
                    script::Msg::Imported(r) => Some(r.is_ok()),
                    _ => None,
                };
                let task = self.library.update(m).map(remap);
                if let Some(ok) = imported {
                    let auto = std::mem::take(&mut self.auto_start);
                    if ok {
                        if let Some(choice) = self.library.selected_choice().cloned() {
                            let next = if auto {
                                Task::done(Message::Paper(Msg::Start(choice.clone())))
                            } else {
                                Task::none()
                            };
                            let preview = self.preview(choice);
                            return Task::batch([task, preview, next]);
                        }
                    }
                }
                task
            }
            Msg::Worker(id, m) => {
                let Some(worker) = self.workers.get_mut(&id) else {
                    return Task::none();
                };
                let done = matches!(&m,script::Msg::Done(n,_) if worker.runner.accepts(*n));
                let tag = id.clone();
                let task = worker
                    .runner
                    .update(m)
                    .map(move |m| worker_map(tag.clone(), m));
                if done {
                    if let Some(e) = &worker.runner.error {
                        if !self.stopping.contains(&id) {
                            self.error = Some(e.clone());
                        }
                    }
                    self.stopping.remove(&id);
                    let tag = id.clone();
                    let stop = Task::perform(stop_run(Some(id), None), move |r| {
                        Message::Paper(Msg::Stopped(tag.clone(), r))
                    });
                    Task::batch([task, stop])
                } else {
                    task
                }
            }
            Msg::Refresh => {
                if self.service_waiting || self.loading {
                    return Task::none();
                }
                self.loading = true;
                let library = self.library.update(script::Msg::Refresh).map(remap);
                let fetch = Task::perform(
                    async {
                        let response = http()
                            .get(format!("{}/api/paper/sessions", crate::base()))
                            .send()
                            .await
                            .map_err(|e| e.to_string())?;
                        let values: Vec<serde_json::Value> = response
                            .error_for_status()
                            .map_err(|e| e.to_string())?
                            .json()
                            .await
                            .map_err(|e| e.to_string())?;
                        let sessions = values
                            .into_iter()
                            .map(paper_trading::parse_snapshot)
                            .collect::<Result<Vec<_>, _>>()
                            .map_err(|e| e.to_string())?;
                        let records = tokio::task::spawn_blocking(paper_store::load_records)
                            .await
                            .map_err(|e| e.to_string())?;
                        Ok((sessions, records))
                    },
                    |r| Message::Paper(Msg::Loaded(r)),
                );
                Task::batch([library, fetch])
            }
            Msg::Loaded(result) => {
                self.loading = false;
                match result {
                    Ok((sessions, records)) => {
                        self.connection_error = None;
                        self.deleted = crate::deletion::entries("simulations");
                        let hidden: HashSet<_> = self
                            .deleted
                            .iter()
                            .flat_map(|e| e.hidden_ids.iter().cloned())
                            .collect();
                        self.records = records;
                        self.sessions = sessions
                            .into_iter()
                            .filter(|s| s.config.strategy.is_some() && !hidden.contains(&s.id))
                            .collect();
                        if self.sessions.iter().any(|s| {
                            s.running
                                && s.okx_push.as_ref().is_some_and(|p| {
                                    p["enabled"] == true
                                        && p["profile_id"].as_str().map(str::to_owned)
                                            == self.profiles.current().map(|p| p.binding())
                                })
                        }) {
                            self.okx_connected = true;
                            self.authenticated_profile =
                                self.profiles.current().map(|p| p.binding());
                        }
                        self.sessions.sort_by(|a, b| {
                            b.running.cmp(&a.running).then_with(|| b.id.cmp(&a.id))
                        });
                    }
                    Err(e) => {
                        self.service_reconnecting();
                        if self.connection_error.as_ref() != Some(&e) {
                            crate::log_line(&format!("模拟列表连接失败：{e}"));
                        }
                        self.connection_error = Some(e);
                    }
                }
                Task::none()
            }
            Msg::Sessions(r) => {
                if let Err(e) = r {
                    self.service_reconnecting();
                    self.connection_error = Some(e);
                }
                Task::none()
            }
            Msg::StartSession(id) => {
                let Some(session) = self.sessions.iter().find(|s| s.id == id) else {
                    return Task::done(Message::Notice(
                        "模拟记录已变化，请刷新列表后重试。".into(),
                    ));
                };
                if session.running {
                    return Task::done(Message::Notice(
                        "该策略正在模拟运行，请先停止后再开始。".into(),
                    ));
                }
                match self.choice_for(session) {
                    Some(choice) => self.update(Msg::Start(choice)),
                    None => Task::done(Message::Notice(
                        "该记录未保留可运行的策略脚本，请从策略列表选择可运行的策略。".into(),
                    )),
                }
            }
            Msg::Start(choice) => {
                if self.push_request_pending() {
                    return Task::none();
                }
                if self.busy_source(&choice) {
                    return Task::done(Message::Notice(
                        "该策略正在模拟运行，请先停止后再开始。".into(),
                    ));
                }
                if self.service_waiting {
                    return Task::done(Message::Notice(
                        "行情服务正在启动，请稍后再次开始模拟。".into(),
                    ));
                }
                if let Err(e) = self.reload_accounts() {
                    self.error = Some(e);
                    return Task::none();
                }
                self.launch = Some(launch_view::Launch {
                    choice,
                    selected: RunAccount::Local,
                    requested: false,
                });
                self.push_dialog = None;
                self.account_confirmation = None;
                self.okx_status = None;
                Task::none()
            }
            Msg::SelectRunAccount(account) => {
                if !self.okx_checking {
                    if let Some(launch) = self.launch.as_mut() {
                        launch.selected = account;
                        launch.requested = false;
                    }
                    self.account_confirmation = None;
                    self.okx_status = None;
                }
                Task::none()
            }
            Msg::ConfirmStart => self.confirm_start(),
            Msg::ManageRunAccounts => {
                self.launch = None;
                self.update(Msg::ConfigureOkx)
            }
            Msg::Stop(id) => {
                let run = self
                    .sessions
                    .iter()
                    .find(|s| s.id == id)
                    .and_then(|s| s.config.strategy.as_ref())
                    .and_then(|s| s.run_id.clone());
                let token = run.clone().unwrap_or(id.clone());
                if !self.stopping.insert(token.clone()) {
                    return Task::none();
                }
                Task::perform(stop_run(run, Some(id)), move |r| {
                    Message::Paper(Msg::Stopped(token.clone(), r))
                })
            }
            Msg::Stopped(id, r) => {
                if let Err(e) = r {
                    self.error = Some(e);
                    if let Some(w) = self.workers.get_mut(&id) {
                        let _ = w.runner.update(script::Msg::Cancel);
                    }
                    self.stopping.remove(&id);
                    return Task::none();
                }
                if self.workers.get(&id).is_some_and(|w| w.runner.running()) {
                    Task::perform(
                        async move {
                            tokio::time::sleep(Duration::from_secs(5)).await;
                            id
                        },
                        |id| Message::Paper(Msg::ForceStop(id)),
                    )
                } else {
                    self.stopping.remove(&id);
                    self.update(Msg::Refresh)
                }
            }
            Msg::ForceStop(id) => {
                if let Some(w) = self.workers.get_mut(&id) {
                    let _ = w.runner.update(script::Msg::Cancel);
                }
                self.stopping.remove(&id);
                self.update(Msg::Refresh)
            }
            Msg::Detail(id) => {
                self.active = Some(id.clone());
                self.equity.clear();
                self.peak = 1.;
                self.max_drawdown = 0.;
                self.received = None;
                if let Some(choice) = self
                    .library
                    .choices()
                    .iter()
                    .find(|c| paper_store::source_id(c) == id)
                    .cloned()
                {
                    self.preview(choice)
                } else {
                    Task::none()
                }
            }
            Msg::Back => {
                self.active = None;
                self.update(Msg::Refresh)
            }
            Msg::Logs(id) => {
                let folder = id
                    .and_then(|id| {
                        self.records
                            .iter()
                            .find(|r| r.session == id)
                            .map(|r| r.folder.clone())
                    })
                    .unwrap_or_else(crate::data::simulations);
                if let Err(e) = script::open_directory(&folder) {
                    self.error = Some(e);
                }
                Task::none()
            }
            Msg::Delete(id) => {
                self.update(Msg::DeleteMany(vec![id], crate::deletion::Mode::Recycle))
            }
            Msg::DeleteMany(ids, mode) => {
                if self.deleting {
                    return Task::none();
                }
                let plans = match ids
                    .iter()
                    .map(|id| self.deletion_plan(id))
                    .collect::<Result<Vec<_>, _>>()
                {
                    Ok(plans) => plans,
                    Err(error) => {
                        self.error = Some(error);
                        return Task::none();
                    }
                };
                self.deleting = true;
                return Task::perform(
                    crate::deletion::execute(
                        "simulations",
                        plans,
                        vec![
                            crate::data::simulations(),
                            crate::data::root().join("backtests"),
                            crate::data::root().join("paper"),
                            crate::settings::Settings::load()
                                .directory(crate::settings::SaveDirectory::BacktestPy),
                        ],
                        mode,
                    ),
                    |result| Message::Paper(Msg::Deleted(result)),
                );
            }
            Msg::Deleted(result) => {
                self.deleting = false;
                self.library.discard_deleted_sources(&[]);
                match result {
                    Ok((entry, keys)) => {
                        self.library.discard_deleted_sources(&entry.targets);
                        self.sessions.retain(|s| !entry.hidden_ids.contains(&s.id));
                        if self
                            .active
                            .as_ref()
                            .is_some_and(|id| entry.hidden_ids.contains(id))
                        {
                            self.active = None;
                        }
                        for key in keys {
                            self.selection.remove(key);
                        }
                        self.deleted.push(entry);
                        self.error = None;
                    }
                    Err(error) => self.error = Some(error),
                }
                self.update(Msg::Refresh)
            }

            Msg::Preview(id, r) => {
                self.preview_busy.remove(&id);
                self.previews.insert(id, r);
                Task::none()
            }
            Msg::Snapshot(id, s) => {
                if self.active.as_deref() == Some(&id) {
                    let v = (s.equity / s.config.capital)
                        .to_string()
                        .parse()
                        .unwrap_or(1.);
                    self.peak = self.peak.max(v);
                    self.max_drawdown = self.max_drawdown.max((self.peak - v) / self.peak);
                    if self
                        .equity
                        .last()
                        .map_or(true, |(ts, _)| s.now_ms - *ts >= 1000)
                    {
                        self.equity.push((s.now_ms, v));
                        if self.equity.len() > 3600 {
                            self.equity.remove(0);
                        }
                    }
                    self.received = Some(Instant::now());
                }
                if let Some(old) = self.sessions.iter_mut().find(|old| old.id == id) {
                    *old = *s;
                }
                Task::none()
            }
            Msg::Disconnected(id) => {
                if self.active.as_deref() == Some(&id) {
                    self.received = None;
                }
                Task::none()
            }
        }
    }
    pub fn poll_output(&mut self) -> Task<Message> {
        self.update(Msg::Refresh)
    }
    pub(crate) fn upgrade_busy(&self) -> bool {
        self.sessions.iter().any(|s| s.running)
            || self.workers.values().any(|w| w.runner.running())
            || !self.push_busy.is_empty()
            || self.service_waiting
    }
    pub fn shutdown(&mut self) -> Task<()> {
        let ids: Vec<_> = self
            .workers
            .iter()
            .filter(|(_, w)| w.runner.running())
            .map(|(id, _)| id.clone())
            .collect();
        // 没有策略在跑就不用等，直接退出。
        // 注意必须返回会立即产出消息的任务：调用方用 `.then()` 接关闭窗口，
        // `Task::none()` 不会产出任何消息，链条不会继续，窗口就永远关不掉。
        if ids.is_empty() {
            return Task::done(());
        }
        Task::perform(
            async move {
                for id in ids {
                    let _ = stop_run(Some(id), None).await;
                }
                tokio::time::sleep(Duration::from_secs(3)).await;
            },
            |_| (),
        )
    }
    pub fn subscription(&self) -> Subscription<Message> {
        let Some(id) = self
            .active
            .clone()
            .filter(|id| self.sessions.iter().any(|s| s.id == *id && s.running))
        else {
            return Subscription::none();
        };
        Subscription::run_with_id(
            ("paper-stream", id.clone()),
            iced::stream::channel(2, move |mut out| async move {
                // 与行情流同一个端口来源，别让纸面交易连到另一个实例
                let url = format!(
                    "ws://127.0.0.1:{}/api/paper/sessions/{id}/stream",
                    crate::client::api_port()
                );
                loop {
                    if let Ok((mut socket, _)) = tokio_tungstenite::connect_async(&url).await
                    {
                        while let Some(Ok(tokio_tungstenite::tungstenite::Message::Text(body))) =
                            socket.next().await
                        {
                            if let Ok(value) = serde_json::from_str(&body) {
                                if let Ok(s) = paper_trading::parse_snapshot(value) {
                                    if out
                                        .send(Message::Paper(Msg::Snapshot(
                                            id.clone(),
                                            Box::new(s),
                                        )))
                                        .await
                                        .is_err()
                                    {
                                        return;
                                    }
                                }
                            }
                        }
                    }
                    if out
                        .send(Message::Paper(Msg::Disconnected(id.clone())))
                        .await
                        .is_err()
                    {
                        return;
                    }
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }),
        )
    }
    fn record(&self, id: &str) -> Option<&Record> {
        self.records.iter().find(|r| r.session == id)
    }
    fn choice_for(&self, s: &Snapshot) -> Option<Choice> {
        let record = self.record(&s.id);
        self.library
            .choices()
            .iter()
            .find(|c| record.is_some_and(|r| paper_store::same_path(&r.origin, &c.manifest.origin)))
            .cloned()
            .or_else(|| record.and_then(|r| crate::strategy_files::replay_choice(&r.folder).ok()))
    }
    pub fn busy_source(&self, c: &Choice) -> bool {
        self.workers.values().any(|w| {
            w.runner.running()
                && paper_store::same_path(&w.choice.manifest.origin, &c.manifest.origin)
        }) || self.sessions.iter().any(|s| {
            s.running
                && self
                    .record(&s.id)
                    .is_some_and(|r| paper_store::same_path(&r.origin, &c.manifest.origin))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_recovered_list_connection_clears_only_its_own_error() {
        let mut state = State::default();
        let _ = state.update(Msg::Loaded(Err("connection refused".into())));
        assert!(state.connection_error.is_some());
        state.error = Some("委托结果仍待核对".into());
        let _ = state.update(Msg::Loaded(Ok((vec![], vec![]))));
        assert!(state.connection_error.is_none());
        assert_eq!(state.error.as_deref(), Some("委托结果仍待核对"));
    }
    #[test]
    fn closing_account_form_clears_drafts_and_cancels_pending_push() {
        let mut state = State::default();
        let _ = state.update(Msg::ConfigureOkx);
        let _ = state.update(Msg::OkxSecret(crate::okx_config::SecretInput(
            "private-value".into(),
        )));
        assert!(!format!(
            "{:?}",
            Msg::OkxSecret(crate::okx_config::SecretInput("private-value".into()))
        )
        .contains("private-value"));
        state.push_dialog = Some(push_view::PushDialog::new("local".into()));
        let _ = state.update(Msg::CloseOkx);
        assert!(!state.config_open());
        assert!(state.push_dialog.is_none());
    }
    #[test]
    fn changing_simulation_search_clears_batch_selection_without_stopping_tasks() {
        let mut state = State::default();
        state.active = Some("opened-detail".into());
        state.selection.update(crate::catalog::Select::Toggle(7));
        let _ = state.update(Msg::Search("btc".into()));
        assert!(!state.selection.has(7));
        assert_eq!(state.search, "btc");
        assert_eq!(state.active.as_deref(), Some("opened-detail"));
    }
    #[test]
    fn opening_and_refreshing_simulations_keeps_the_list_until_a_row_is_opened() {
        let mut state = State::default();
        assert!(state.active.is_none());
        let _ = state.update(Msg::Loaded(Ok((vec![], vec![]))));
        assert!(state.active.is_none());
        let _ = state.update(Msg::Detail("history-1".into()));
        assert_eq!(state.active.as_deref(), Some("history-1"));
        let _ = state.update(Msg::Back);
        assert!(state.active.is_none());
    }
}

impl State {
    pub fn deletes_source(&self, msg: &Msg, choice: &Choice) -> bool {
        let ids = match msg {
            Msg::Delete(id) => std::slice::from_ref(id),
            Msg::DeleteMany(ids, _) => ids.as_slice(),
            _ => return false,
        };
        self.library.choices().iter().any(|c| {
            ids.contains(&c.key())
                && paper_store::same_path(&c.manifest.origin, &choice.manifest.origin)
        })
    }
    fn deletion_plan(&self, id: &str) -> Result<crate::deletion::Plan, String> {
        let selected = self.sessions.iter().find(|s| s.id == id);
        let choice = self
            .library
            .choices()
            .iter()
            .find(|c| c.key() == id)
            .cloned()
            .or_else(|| selected.and_then(|s| self.choice_for(s)));
        if selected.is_none() && choice.is_none() {
            return Err("条目已变化，请刷新后重新选择".into());
        }
        let origin = choice
            .as_ref()
            .map(|c| c.manifest.origin.clone())
            .or_else(|| self.record(&id).map(|r| r.origin.clone()));
        let name = selected
            .and_then(|s| s.config.strategy.as_ref())
            .map(|s| s.name.clone())
            .or_else(|| choice.as_ref().map(|c| c.filename()))
            .unwrap_or_else(|| id.to_owned());
        let ids: Vec<_> = self
            .sessions
            .iter()
            .filter(|s| {
                if let Some(origin) = origin.as_ref() {
                    self.record(&s.id)
                        .is_some_and(|r| paper_store::same_path(&r.origin, origin))
                } else {
                    s.config.strategy.as_ref().is_some_and(|v| v.name == name)
                }
            })
            .map(|s| s.id.clone())
            .collect();
        if self
            .sessions
            .iter()
            .any(|s| ids.contains(&s.id) && s.running)
            || choice.as_ref().is_some_and(|c| self.busy_source(c))
        {
            return Err("请先停止策略，再删除模拟记录".into());
        }
        let mut targets: Vec<_> = self
            .records
            .iter()
            .filter(|r| ids.contains(&r.session))
            .map(|r| r.folder.clone())
            .collect();
        // 删除策略入口时连同关联的回测和运行输出处理；历史记录保留策略入口。
        if selected.is_none() {
            let sources: Vec<_> = self
                .library
                .choices()
                .iter()
                .filter(|c| {
                    origin
                        .as_ref()
                        .is_some_and(|o| paper_store::same_path(o, &c.manifest.origin))
                })
                .cloned()
                .collect();
            if let Some(choice) = &choice {
                let mut plan = crate::deletion::source_plan(
                    choice,
                    &sources,
                    &[
                        crate::data::root().join("backtests"),
                        crate::data::simulations(),
                    ],
                )?;
                plan.hidden_ids.extend(ids.iter().cloned());
                crate::deletion::add_session_archives(&mut plan)?;
                plan.selected_keys
                    .extend(ids.iter().map(|id| crate::catalog::key(0, id)));
                plan.selected_keys.extend(
                    sources
                        .iter()
                        .map(|c| crate::catalog::key(1, &paper_store::source_id(c))),
                );
                return Ok(plan);
            }
        }
        if targets
            .iter()
            .any(|p| script::ExecutionInfo::load(p).is_some_and(|e| e.status == "running"))
        {
            return Err("任务正在保存结果，请稍后删除".into());
        }
        let sources = self
            .library
            .choices()
            .iter()
            .filter(|c| {
                origin
                    .as_ref()
                    .is_some_and(|o| paper_store::same_path(o, &c.manifest.origin))
            })
            .map(|c| c.key())
            .collect();

        let mut selected_keys: Vec<_> = ids.iter().map(|id| crate::catalog::key(0, id)).collect();
        selected_keys.extend(
            self.library
                .choices()
                .iter()
                .filter(|c| {
                    origin
                        .as_ref()
                        .is_some_and(|o| paper_store::same_path(o, &c.manifest.origin))
                })
                .map(|c| crate::catalog::key(1, &paper_store::source_id(c))),
        );
        let mut plan = crate::deletion::Plan {
            areas: vec![],
            label: name,
            targets,
            hidden_ids: ids,
            hidden_sources: sources,
            selected_keys,
        };
        crate::deletion::add_session_archives(&mut plan)?;
        Ok(plan)
    }
}
