//! 行情请求、图表缓存与本地连接状态。入口只负责消息路由。
use super::{
    base, client, log_line, paper, service, App, Bar, CandlesResp, Inst, LiveEvent, LoadState,
    Message, Page, StatusDto, Timeframe, ViewState, BAR_LIMIT, MAX_BARS,
};
use iced::Task;
use std::{
    collections::{HashSet, VecDeque},
    time::{Duration, Instant},
};

struct ChartSnapshot {
    bars: Vec<Bar>,
    view: ViewState,
    can_load_more: bool,
    loaded_at: Option<Instant>,
    collected: Option<bool>,
    counterpart_available: Option<bool>,
    tick: f64,
}

pub(super) struct State {
    pub(super) tail_loading: bool,
    pub(super) tail_updated: Option<Instant>,
    pub(super) ticker_loading: bool,
    pub(super) derivs_loading: bool,
    pub(super) status_loading: bool,
    pub(super) service_starting: bool,
    pub(super) service_error: Option<String>,
    // 切换周期不改变品种请求，切回同名品种也不能接受上一次订阅的响应。
    pub(super) instrument_epoch: u64,
    pub(super) chart_epoch: u64,
    reconnect_pending: bool,
    live_during_refresh: HashSet<i64>,
    chart_snapshots: VecDeque<(Inst, Timeframe, ChartSnapshot)>,
    pub(super) refresh_loading: bool,
    pub(super) using_cached_chart: bool,
    pub(super) bars_updated: Option<Instant>,
    pub(super) history_retry_after: Option<Instant>,
}
impl Default for State {
    fn default() -> Self {
        Self {
            tail_loading: false,
            tail_updated: None,
            ticker_loading: true,
            derivs_loading: true,
            status_loading: true,
            service_starting: true,
            service_error: None,
            instrument_epoch: 0,
            chart_epoch: 0,
            reconnect_pending: false,
            live_during_refresh: HashSet::new(),
            chart_snapshots: VecDeque::new(),
            refresh_loading: true,
            using_cached_chart: false,
            bars_updated: None,
            history_retry_after: None,
        }
    }
}

impl App {
    /// 切换标的：清掉旧数据、重置视图，再并行拉新标的的四条数据。
    ///
    /// 必须把 `ticker`/`derivs` 也清掉：否则切过去的头一两秒，价格是最新的、
    /// 资金费率和持仓量还是上一个标的的，那种"半新半旧"比空着更误导。
    pub(super) fn switch_inst(&mut self, inst: Inst) -> Task<Message> {
        if inst == self.inst {
            return Task::none();
        }
        log_line(&format!("切换标的 {} → {}", self.inst.id(), inst.id()));
        self.stash_chart();
        self.market.instrument_epoch += 1;
        self.market.reconnect_pending = false;
        self.inst = inst.clone();
        self.ticker = None;
        self.derivs = None;
        self.collected = None;
        self.counterpart_available = None;
        self.tick = 0.00000001;
        self.last_update = 0;
        self.ws_online = false;
        self.market.ticker_loading = true;
        self.market.derivs_loading = inst.is_perp();
        self.reset_chart();
        self.restore_chart();
        let bars_task = self.request_bars();
        let epoch = self.market.instrument_epoch;
        Task::batch([
            bars_task,
            load_ticker(epoch, inst.clone()),
            load_derivs(epoch, inst),
        ])
    }

    pub(super) fn request_bars(&mut self) -> Task<Message> {
        self.market.chart_epoch += 1;
        self.market.refresh_loading = true;
        self.market.using_cached_chart = !self.bars.is_empty();
        self.market.tail_loading = false;
        self.loading_more = false;
        load_bars(self.market.chart_epoch, self.inst.clone(), self.tf)
    }

    pub(super) fn stash_chart(&mut self) {
        if !matches!(self.load, LoadState::Ready) || self.bars.is_empty() {
            return;
        }
        if let Some(i) = self
            .market
            .chart_snapshots
            .iter()
            .position(|(inst, tf, _)| inst == &self.inst && *tf == self.tf)
        {
            self.market.chart_snapshots.remove(i);
        }
        let snapshot = ChartSnapshot {
            bars: std::mem::take(&mut self.bars),
            view: self.view,
            can_load_more: self.can_load_more,
            loaded_at: self.market.bars_updated,
            collected: self.collected,
            counterpart_available: self.counterpart_available,
            tick: self.tick,
        };
        self.market
            .chart_snapshots
            .push_back((self.inst.clone(), self.tf, snapshot));
        if self.market.chart_snapshots.len() > 8 {
            self.market.chart_snapshots.pop_front();
        }
    }

    pub(super) fn restore_chart(&mut self) {
        let Some(i) = self
            .market
            .chart_snapshots
            .iter()
            .position(|(inst, tf, _)| inst == &self.inst && *tf == self.tf)
        else {
            return;
        };
        let (_, _, snapshot) = self.market.chart_snapshots.remove(i).unwrap();
        self.bars = snapshot.bars;
        self.view = snapshot.view;
        self.view
            .constrain_spacing(self.chart_plot_width(), self.bars.len());
        self.can_load_more = snapshot.can_load_more;
        self.market.bars_updated = snapshot.loaded_at;
        self.collected = snapshot.collected;
        self.counterpart_available = snapshot.counterpart_available;
        self.tick = snapshot.tick;
        self.market.using_cached_chart = true;
        self.load = LoadState::Ready;
    }

    pub(super) fn reset_chart(&mut self) {
        self.chart_revision += 1;
        self.market.chart_epoch += 1;
        self.market.refresh_loading = false;
        self.market.using_cached_chart = false;
        self.market.bars_updated = None;
        self.market.live_during_refresh.clear();
        self.market.history_retry_after = None;
        self.bars.clear();
        self.selection = None;
        self.signals.clear();
        self.trades.clear();
        self.load = LoadState::Loading;
        self.can_load_more = true;
        self.loading_more = false;
        self.market.tail_loading = false;
        self.market.tail_updated = None;
        self.view = ViewState::default();
    }

    pub(super) fn apply_tick_size(&mut self, raw: Option<&str>) {
        if let Some(tick) = raw
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v > 0.0)
        {
            self.tick = tick;
        }
    }

    pub(super) fn trim_bars(&mut self) {
        let excess = self.bars.len().saturating_sub(MAX_BARS);
        if excess > 0 {
            self.bars.drain(..excess);
            self.view.anchor = self.view.anchor.map(|a| a.saturating_sub(excess));
        }
    }

    /// 视口贴到最左端时，自动往回翻一页历史。
    pub(super) fn maybe_load_more(&mut self) -> Task<Message> {
        if self.loading_more
            || self.market.refresh_loading
            || !self.can_load_more
            || self.bars.is_empty()
            || self
                .market
                .history_retry_after
                .is_some_and(|at| Instant::now() < at)
        {
            return Task::none();
        }
        // 只有"用户自己拖过图"才往回翻页。
        // 跟随最新时 start 也可能等于 0（数据比可见窗口还少），
        // 那种情况下自动加载会变成"悄悄多吃 500 根"，没人预期得到。
        if self.view.anchor.is_none() {
            return Task::none();
        }
        if self.view.left_edge(self.bars.len()) > 6.0 || self.bars.len() >= MAX_BARS {
            return Task::none();
        }
        let Some(first) = self.bars.first().map(|b| b.ts) else {
            return Task::none();
        };
        self.loading_more = true;
        let inst = self.inst.clone();
        let tag = inst.clone();
        let tf = self.tf;
        let epoch = self.market.chart_epoch;
        let limit = (MAX_BARS - self.bars.len()).min(500) as i64;
        Task::perform(
            async move { client::fetch_bars_before(&base(), inst.id(), &tf.code(), limit, first).await },
            move |result| Message::MoreBars(epoch, tag.clone(), tf, result),
        )
    }

    pub(super) fn retry_bars(&mut self) -> Task<Message> {
        // 数据请求失败时不应清除健康服务上已验证的运行账户。
        if self.market.service_error.is_none()
            && self.status.as_ref().is_some_and(|s| s.server.ok && s.db.ok)
        {
            return if self.market.refresh_loading || self.market.service_starting {
                Task::none()
            } else {
                self.load = LoadState::Loading;
                self.request_bars()
            };
        }
        self.retry_service()
    }

    fn retry_service(&mut self) -> Task<Message> {
        if self.market.service_starting {
            return Task::none();
        }
        if self.bars.is_empty() {
            self.load = LoadState::Loading;
        }
        self.market.service_starting = true;
        self.paper.service_waiting = true;
        self.paper.service_reconnecting();
        self.market.service_error = None;
        self.status_line = "正在检查并启动本地服务…".into();
        Task::perform(service::ensure_running(), Message::ServiceReady)
    }
    pub(super) fn service_ready(&mut self, result: Result<(), String>) -> Task<Message> {
        self.market.service_starting = false;
        self.paper.service_waiting = false;
        self.market.ticker_loading = false;
        self.market.status_loading = false;
        self.market.derivs_loading = false;
        match result {
            Ok(()) => {
                self.market.service_error = None;
                self.market.ticker_loading = true;
                self.market.status_loading = true;
                self.market.derivs_loading = self.inst.is_perp();
                self.status_line = "本地服务已就绪，正在加载行情…".into();
                if self.bars.is_empty() {
                    self.load = LoadState::Loading;
                }
                Task::batch([
                    if let Some(path) = self.paper_boot.take() {
                        self.paper.launch(path)
                    } else {
                        Task::none()
                    },
                    if self.workspace_page() == Page::Paper {
                        self.paper.update(paper::Msg::Refresh)
                    } else {
                        Task::none()
                    },
                    self.request_bars(),
                    load_ticker(self.market.instrument_epoch, self.inst.clone()),
                    load_status(),
                    load_derivs(self.market.instrument_epoch, self.inst.clone()),
                ])
            }
            Err(error) => {
                log_line(&format!("service startup FAILED: {error}"));
                if self.settings_notice.as_deref() == Some("正在检查本地服务…") {
                    self.settings_notice = Some("本地服务启动失败，请查看系统日志后重试。".into());
                }
                self.market.service_error = Some(error.clone());
                self.status_line = error.clone();
                let _ = self.paper.update(paper::Msg::Sessions(Err(error.clone())));
                if self.bars.is_empty() {
                    self.load = LoadState::Failed(error);
                }
                Task::none()
            }
        }
    }
    pub(super) fn status_updated(&mut self, s: StatusDto) -> Task<Message> {
        self.market.status_loading = false;
        if self.settings_notice.as_deref() == Some("正在检查本地服务…") {
            self.settings_notice = Some(
                if !s.server.ok || !s.db.ok {
                    "本地服务或数据库异常，请查看系统日志。"
                } else if !s.okx.ws_connected {
                    "本地服务正常，OKX 行情尚未连接。"
                } else if !s.okx.last_tick_age_secs.is_some_and(|age| age <= 30) {
                    "本地服务正常，OKX 行情暂未更新。"
                } else if !self.ws_online {
                    "本地服务正常，桌面行情推送尚未连接。"
                } else {
                    "连接检查通过。"
                }
                .into(),
            );
        }
        if s.server.ok && s.db.ok {
            self.market.service_error = None;
        }
        let recovered = self
            .status
            .as_ref()
            .map_or(true, |old| !old.server.ok || !old.db.ok)
            && s.server.ok
            && s.db.ok
            && matches!(self.load, LoadState::Failed(_));
        // 服务在，但不代表 OKX 在——两个状态分别取
        if !s.db.ok || !s.server.ok {
            self.status_line = "本地服务或数据库异常".into();
        } else if !s.okx.ws_connected {
            self.status_line = "OKX 行情未连接".to_string();
        } else if let Some(age) = s.okx.last_tick_age_secs {
            if age > 30 {
                self.status_line = format!("OKX 行情 {age}s 无数据");
            } else {
                self.status_line = format!("服务正常 · 运行 {} 分钟", s.server.uptime_secs / 60);
            }
        } else {
            self.status_line = "等待首条实时行情".into();
        }
        let history_finished = s.history.get(self.inst.id()).is_some_and(|v| v == "ready")
            && self
                .status
                .as_ref()
                .and_then(|old| old.history.get(self.inst.id()))
                .map_or(
                    self.bars.is_empty() && matches!(self.load, LoadState::Ready),
                    |v| v != "ready",
                );
        let finished = s.download.as_ref().filter(|p| !p.active()).filter(|p| {
            self.status
                .as_ref()
                .and_then(|old| old.download.as_ref())
                .map_or(true, |old| old.id != p.id || old.active())
        });
        let completed = finished
            .map(|p| p.changed_instruments())
            .unwrap_or_default();
        let changed = |id: &str| {
            completed.iter().any(|item| item == id)
                || self
                    .status
                    .as_ref()
                    .is_some_and(|old| old.history.contains_key(id) != s.history.contains_key(id))
        };
        let reload = changed(self.inst.id());
        self.market
            .chart_snapshots
            .retain(|(inst, _, _)| !changed(inst.id()));
        let refresh_ranges = self.page == Page::Settings
            && self.settings_section == crate::settings::Section::History
            && self.downloads.show_ranges
            && (self.status.is_none() || finished.is_some() || history_finished || reload);
        let recheck = match finished {
            Some(job) => self.downloads.after_download(job, self.tz),
            None => Task::none(),
        };
        self.status = Some(s);
        let refresh = if refresh_ranges {
            self.downloads.refresh()
        } else {
            Task::none()
        };
        let ranges = Task::batch([recheck, refresh]);
        if history_finished || reload {
            // 同步前读到的短历史或空图需要重新拉取，保留用户已经拖到的视口。
            self.can_load_more = true;
            return Task::batch([ranges, self.request_bars()]);
        }
        if recovered {
            self.load = LoadState::Loading;
            Task::batch([ranges, self.request_bars()])
        } else {
            ranges
        }
    }
    pub(super) fn status_failed(&mut self, e: String) -> Task<Message> {
        self.market.status_loading = false;
        if self.settings_notice.as_deref() == Some("正在检查本地服务…") {
            self.settings_notice = Some("本地服务连接失败，可重试或查看系统日志。".into());
        }
        self.status = None;
        self.status_line = self
            .market
            .service_error
            .clone()
            .unwrap_or_else(|| format!("本地服务不可用：{e}"));
        Task::none()
    }
    pub(super) fn bars_failed(&mut self, error: String) -> Task<Message> {
        log_line(&format!("bars FAILED: {error}"));
        self.market.refresh_loading = false;
        self.market.live_during_refresh.clear();
        self.load = if self.bars.is_empty() {
            LoadState::Failed(error.clone())
        } else {
            LoadState::Ready
        };
        self.status_line = error;
        Task::none()
    }

    pub(super) fn bars_loaded(&mut self, resp: CandlesResp) -> Task<Message> {
        self.market.refresh_loading = false;
        log_line(&format!(
            "bars loaded inst={} tf={} n={}",
            resp.inst,
            resp.tf,
            resp.bars.len()
        ));
        self.collected = resp.collected;
        self.counterpart_available = resp.counterpart_available;
        self.apply_tick_size(resp.tick_sz.as_deref());
        let cached = self.market.using_cached_chart;
        let more = resp.has_more.unwrap_or(!resp.bars.is_empty());
        // 请求发出后推送的分钟线可能比 HTTP 快照更新。收盘确认仍以完整数据为准。
        let incoming = resp
            .bars
            .iter()
            .filter(|b| b.closed || !self.market.live_during_refresh.contains(&b.ts))
            .map(Bar::from_dto)
            .collect();
        self.market.live_during_refresh.clear();
        if cached || !self.bars.is_empty() {
            if merge_chart_bars(&mut self.bars, incoming, &mut self.view) {
                self.chart_revision += 1;
            }
            self.can_load_more &= more;
        } else {
            self.bars = incoming;
            self.chart_revision += 1;
            self.can_load_more = more;
        }
        if !cached && self.view.anchor.is_none() {
            self.view.last_plot_width = self.chart_plot_width();
            self.view.fit_short_history(self.bars.len());
            self.view.back_to_latest();
        }
        self.market.using_cached_chart = false;
        self.load = LoadState::Ready;
        self.trim_bars();
        self.market.bars_updated = Some(Instant::now());
        if let Some(last) = self.bars.last() {
            self.last_update = self.last_update.max(last.ts);
        }
        Task::none()
    }
    pub(super) fn tail_loaded(&mut self, result: Result<CandlesResp, String>) -> Task<Message> {
        self.market.tail_loading = false;
        self.market.tail_updated = Some(Instant::now());
        match result {
            Ok(resp) => {
                if merge_chart_bars(
                    &mut self.bars,
                    resp.bars.iter().map(Bar::from_dto).collect(),
                    &mut self.view,
                ) {
                    self.chart_revision += 1;
                }
                self.market.bars_updated = Some(Instant::now());
                self.trim_bars();
            }
            Err(error) => self.status_line = format!("行情更新失败：{error}"),
        }
        Task::none()
    }
    pub(super) fn older_bars(
        &mut self,
        epoch: u64,
        inst: Inst,
        tf: Timeframe,
        res: Result<CandlesResp, String>,
    ) -> Task<Message> {
        if epoch != self.market.chart_epoch || inst != self.inst || tf != self.tf {
            return Task::none();
        }
        self.loading_more = false;
        match res {
            Ok(resp) if !resp.bars.is_empty() => {
                self.chart_revision += 1;
                let has_more = resp.has_more.unwrap_or(true);
                let added = resp.bars.len();
                let mut older: Vec<Bar> = resp.bars.iter().map(Bar::from_dto).collect();

                // 去重：接口按 ts 倒序，收到的是更早的，直接前插
                let first_ts = self.bars.first().map(|b| b.ts).unwrap_or(i64::MAX);
                older.retain(|b| b.ts < first_ts);
                let added = older.len().min(added);

                older.append(&mut self.bars);
                self.bars = older;
                // 前插了 N 根，锚点要同步右移，否则视口会跳
                self.view.anchor = self.view.anchor.map(|a| a + added);
                self.can_load_more = has_more && added > 0 && self.bars.len() < MAX_BARS;
                log_line(&format!("more bars +{added} total={}", self.bars.len()));
            }
            Ok(_) => {
                // 没有更早的了
                self.can_load_more = false;
                log_line("no more history");
            }
            Err(e) => {
                self.market.history_retry_after = Some(Instant::now() + Duration::from_secs(2));
                self.status_line = format!("加载更早数据失败：{e}");
            }
        }
        Task::none()
    }
    pub(super) fn live_event(&mut self, ev: LiveEvent) -> Task<Message> {
        match ev {
            LiveEvent::Connected => {
                log_line("ws connected");
                self.ws_online = true;
                // 推送恢复后从服务补取最近一页。初次连接和正在进行的请求无需重复加载。
                if std::mem::take(&mut self.market.reconnect_pending)
                    && !self.market.service_starting
                    && !self.market.refresh_loading
                {
                    if self.bars.is_empty() {
                        self.load = LoadState::Loading;
                    }
                    return self.request_bars();
                }
            }
            LiveEvent::Disconnected => {
                log_line("ws disconnected");
                self.market.reconnect_pending = true;
                self.ws_online = false;
            }
            LiveEvent::Bar(dto) => {
                let b = Bar::from_dto(&dto);
                if b.ts > 0 {
                    self.last_update = self.last_update.max(b.ts);
                }
                // 广播源是 1m，不能直接混入自定义高周期图表。
                if self.tf != Timeframe::M1 {
                    return Task::none();
                }
                if self.market.refresh_loading {
                    self.market.live_during_refresh.insert(b.ts);
                }
                self.load = LoadState::Ready;
                if merge_chart_bars(&mut self.bars, vec![b], &mut self.view) {
                    self.chart_revision += 1;
                }
                self.trim_bars();
            }
        }
        Task::none()
    }
}

/// 合并刷新数据时保留已加载的历史和浮点视口；相同响应不使绘图缓存失效。
fn merge_chart_bars(bars: &mut Vec<Bar>, incoming: Vec<Bar>, view: &mut ViewState) -> bool {
    let mut changed = false;
    for bar in incoming {
        match bars.binary_search_by_key(&bar.ts, |b| b.ts) {
            Ok(i) if bars[i].closed && !bar.closed => {}
            Ok(i) if bars[i] != bar => {
                bars[i] = bar;
                changed = true;
            }
            Ok(_) => {}
            Err(i) => {
                // 锚点是右边界的独占索引。中间补洞也要保持原来那根 K 线的位置。
                if let Some(anchor) = &mut view.anchor {
                    if i < *anchor && i < bars.len() {
                        *anchor += 1;
                    }
                }
                bars.insert(i, bar);
                changed = true;
            }
        }
    }
    changed
}

fn load_bars(epoch: u64, inst: Inst, tf: Timeframe) -> Task<Message> {
    let tag = inst.clone();
    Task::perform(
        async move { client::fetch_bars(&base(), inst.id(), &tf.code(), BAR_LIMIT).await },
        move |result| Message::BarsLoaded(epoch, tag.clone(), tf, result),
    )
}

pub(super) fn load_tail(epoch: u64, inst: Inst, tf: Timeframe) -> Task<Message> {
    let tag = inst.clone();
    Task::perform(
        async move { client::fetch_bars(&base(), inst.id(), &tf.code(), 2).await },
        move |result| Message::TailLoaded(epoch, tag.clone(), tf, result),
    )
}

pub(super) fn load_ticker(epoch: u64, inst: Inst) -> Task<Message> {
    let tag = inst.clone();
    Task::perform(
        async move { client::fetch_ticker(&base(), inst.id()).await },
        move |result| Message::TickerLoaded(epoch, tag.clone(), result),
    )
}

pub(super) fn load_status() -> Task<Message> {
    Task::perform(
        async move { client::fetch_status(&base()).await },
        Message::StatusLoaded,
    )
}

pub(super) fn load_derivs(epoch: u64, inst: Inst) -> Task<Message> {
    if !inst.is_perp() {
        return Task::none();
    }
    let tag = inst.clone();
    Task::perform(
        async move { client::fetch_derivs(&base(), inst.id()).await },
        move |result| Message::DerivsLoaded(epoch, tag.clone(), result),
    )
}
