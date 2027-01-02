//! BTCQuant Desktop —— 行情工作台。
//!
//! 启动即进入行情工作台（不做首页仪表盘）：左侧功能导航、
//! 顶部行情栏（三区）、主区图层化 K 线、底部链路状态栏。
//!
//! 数据全部来自本地 Rust 服务（`127.0.0.1:8788`），桌面端不直连 OKX。

#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod backtest;
mod catalog;
mod chart;
mod chart_profile;
mod client;
mod code_editor;
mod data;
mod deletion;
mod download;
mod fmt;
mod icon;
mod indicator_picker;
mod jupyter;
mod market_state;
mod model;
mod motion;
mod okx_config;
mod paper;
mod paper_store;
mod python_highlighter;
mod script;
mod service;
mod settings;
mod strategy_editor;
mod strategy_files;
mod symbol;
mod theme;
mod timeframe_picker;
mod ui;
mod update_check;
mod window_chrome;

use market_state::{load_derivs, load_status, load_tail, load_ticker};
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use iced::widget::{
    canvas, column, container, horizontal_space, mouse_area, opaque, row, stack, text, tooltip,
};
use iced::{Alignment, Background, Border, Color, Element, Fill, Subscription, Task, Theme};

use chart::view::ViewState;
use chart::Chart;
use client::{CandlesResp, DerivDto, LiveEvent, StatusDto, TickerDto};
use model::{Bar, Inst, LoadState, Page, PyOutput, Timeframe};
use theme as th;

/// 服务根地址：端口可由 BTCQ_API_PORT 覆盖（见 client::api_port）。
fn base() -> String {
    static BASE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    BASE.get_or_init(client::api_base).clone()
}
/// 首屏加载多少根。
const BAR_LIMIT: i64 = 320;
/// 内存里最多保留多少根，防止无限往回翻把内存吃干。
const MAX_BARS: usize = 6000;

// ---------------------------------------------------------------- Message

#[derive(Debug, Clone)]
pub(crate) enum Message {
    Page(Page),
    Download(download::Msg),
    /// 直接切到某个标的（搜索结果点击）
    Inst(Inst),
    /// 同一交易对切换现货/永续
    SetKind(bool),
    /// 标的搜索面板
    Symbol(symbol::Msg),
    /// 方向键：面板打开时用来移动选择，否则是价格轴缩放
    ArrowKey(i32),
    Tf(Timeframe),
    OpenTimeframe,
    CloseTimeframe,
    TimeframeStep(i32),
    BarsLoaded(u64, Inst, Timeframe, Result<CandlesResp, String>),
    TailLoaded(u64, Inst, Timeframe, Result<CandlesResp, String>),
    RetryBars,
    Paper(paper::Msg),
    ServiceReady(Result<(), String>),
    MoreBars(u64, Inst, Timeframe, Result<CandlesResp, String>),
    TickerLoaded(u64, Inst, Result<TickerDto, String>),
    StatusLoaded(Result<StatusDto, String>),
    DerivsLoaded(u64, Inst, Result<DerivDto, String>),
    Live(u64, Inst, LiveEvent),
    Tick,

    // 图表交互
    ChartHover,
    ChartZoom {
        delta: f32,
        at: f32,
        /// 绘图区宽度：决定"最大缩放"能放到多少根
        width: f32,
    },
    /// 拖动图表：`bars` 是横向位移（单位=根），`vfrac` 是纵向位移（占绘图区高度比例）
    ChartPanXY {
        bars: f32,
        vfrac: f32,
    },
    /// 价格轴缩放：`delta > 0` 放大
    PriceZoom {
        delta: f32,
    },
    /// 价格轴恢复自动
    ResetPrice,

    /// 键盘平移（单位=根，正=看更早）
    KeyPan(f32),
    /// 图上框选的时间区间（None = 清除）
    RangeSelected(Option<(i64, i64)>),
    /// 把当前选区送去研究中心
    SendToResearch,
    /// Shift 键状态变化
    Modifiers(iced::keyboard::Modifiers),
    VolumeResize(f32),
    BackToLatest,

    // 布局开关
    ToggleNav,
    AnimationFrame(Instant),
    ToggleChartMax,
    ToggleVolume,
    OpenIndicators,
    OpenIndicatorParameters(chart::indicators::Pane),
    MoveIndicatorPane(chart::indicators::Pane, chart::indicators::Pane),
    CloseIndicators,
    IndicatorOverlay(chart::indicators::Overlay, bool),
    IndicatorPane(chart::indicators::Pane, bool),
    ResizeIndicatorPane(chart::indicators::Pane, f32),
    SaveIndicatorLayout,
    EditIndicatorParameter(chart::indicators::Parameter, String),
    SaveIndicatorParameters,
    ResetIndicatorParameters,
    Settings(settings::Msg),
    Updates(update_check::Msg),
    Escape,
    CapturedEscape,
    SaveActive,
    RunActive,
    StopActive,
    ScriptPoll,
    RequestDelete(catalog::DeletePrompt),
    Notice(String),
    ConfirmDelete,
    RecycleDelete,
    CancelDelete,
    Resized(iced::Size),

    // 研究中心
    Backtest(backtest::Msg),
    Jupyter(jupyter::Msg),
    Script(script::Msg),
    Window(window_chrome::Action),
    WindowMaximized(bool),
    RenameActive,
    CloseRequested(iced::window::Id),
    CloseNow(iced::window::Id),
}

// ---------------------------------------------------------------- State

pub(crate) struct App {
    pub(crate) page: Page,
    /// 当前看的标的（instId）。切标的 = 换这个字符串，其余全从它派生。
    pub(crate) inst: Inst,
    pub(crate) tf: Timeframe,
    pub(crate) timeframe_open: bool,
    pub(crate) timeframe_picker: timeframe_picker::Picker,
    pub(crate) indicators_open: bool,
    pub(crate) indicators: chart::indicators::Selection,
    pub(crate) indicator_editor: indicator_picker::Editor,
    market: market_state::State,
    downloads: download::State,
    pub(crate) collected: Option<bool>,
    pub(crate) counterpart_available: Option<bool>,

    pub(crate) bars: Vec<Bar>,
    chart_revision: u64,
    pub(crate) ticker: Option<TickerDto>,
    pub(crate) status: Option<StatusDto>,
    pub(crate) derivs: Option<DerivDto>,
    pub(crate) load: LoadState,
    pub(crate) loading_more: bool,
    pub(crate) can_load_more: bool,

    pub(crate) view: ViewState,
    /// 研究信号图层的数据（空数组时该图层不画）
    pub(crate) signals: Vec<model::Signal>,
    /// 成交标记图层的数据
    pub(crate) trades: Vec<model::TradeMark>,
    /// 图上框选的时间区间
    pub(crate) selection: Option<(i64, i64)>,
    /// Shift 是否按住
    pub(crate) shift: bool,
    /// 最近一次窗口尺寸（布局自检用）
    pub(crate) window_size: iced::Size,
    /// 已落盘的配置指纹：避免每次 Tick 都写文件
    pub(crate) saved: String,
    pub(crate) vol_ratio: f32,
    pub(crate) show_volume: bool,

    pub(crate) nav_collapsed: bool,
    nav_motion: motion::Scalar,
    pub(crate) chart_max: bool,
    pub(crate) tz: i32,
    pub(crate) tick: f64,

    pub(crate) ws_online: bool,
    pub(crate) last_update: i64,
    pub(crate) status_line: String,

    pub(crate) jupyter: jupyter::State,
    pub(crate) script: script::State,
    embed_signature: String,
    window_maximized: bool,
    title_last_press: Option<Instant>,
    pub(crate) backtest: backtest::State,
    paper: paper::State,
    paper_boot: Option<PathBuf>,
    pub(crate) preferences: settings::Settings,
    pub(crate) settings_notice: Option<String>,
    updates: update_check::State,
    delete_prompt: Option<catalog::DeletePrompt>,
    pub(crate) settings_section: settings::Section,
    pub(crate) settings_return_page: Page,
    pub(crate) symbol: symbol::State,
    fullscreen_hint_until: Option<Instant>,
}

impl App {
    fn new() -> (Self, Task<Message>) {
        #[cfg(not(test))]
        if let Err(error) = data::prepare() {
            log_line(&format!("数据目录准备失败：{error}"));
            if update_check::upgrade::is_verifying() {
                std::process::exit(2);
            }
        }
        // BTCQ_INST=XAUT-USDT 可以直接以某个标的启动（完整的 instId）。
        // 只做某个品种的人不必每次点一下；自动化验证也靠它进到指定分支。
        // 它**优先于**上次保存的标的：命令行明确指定了就不该被配置盖掉。
        let env_inst = std::env::var("BTCQ_INST")
            .ok()
            .and_then(|v| Inst::parse(&v));
        let inst = env_inst.clone().unwrap_or_default();

        let mut app = Self {
            page: Page::Market,
            inst,
            tf: Timeframe::M1,
            timeframe_open: false,
            timeframe_picker: timeframe_picker::Picker::default(),
            indicators_open: false,
            indicators: chart::indicators::Selection::default(),
            indicator_editor: indicator_picker::Editor::default(),
            market: market_state::State::default(),
            downloads: download::State::default(),
            collected: None,
            counterpart_available: None,

            bars: Vec::new(),
            chart_revision: 0,
            ticker: None,
            status: None,
            derivs: None,
            load: LoadState::Idle,
            loading_more: false,
            can_load_more: true,

            view: ViewState::default(),
            signals: Vec::new(),
            trades: Vec::new(),
            selection: None,
            shift: false,
            window_size: iced::Size::new(1280.0, 720.0),
            saved: String::new(),
            vol_ratio: 0.22,
            show_volume: true,

            nav_collapsed: false,
            nav_motion: motion::Scalar::new(th::NAV_W),
            chart_max: false,
            tz: fmt::BEIJING_OFFSET,
            tick: 0.1,

            ws_online: false,
            last_update: 0,
            status_line: "正在连接本地服务…".to_string(),

            jupyter: jupyter::State::default(),
            script: {
                let mut state = script::State::default();
                state.catalog_mode = true;
                state
            },
            embed_signature: String::new(),
            window_maximized: std::env::var("BTCQ_WINDOW").is_err(),
            title_last_press: None,
            backtest: backtest::State::default(),
            paper: paper::State::default(),
            paper_boot: std::env::args_os()
                .skip_while(|v| v != "--paper-script")
                .nth(1)
                .map(PathBuf::from),
            preferences: settings::Settings::default(),
            settings_notice: None,
            updates: update_check::State::default(),
            delete_prompt: None,
            settings_section: settings::Section::General,
            settings_return_page: Page::Market,
            symbol: symbol::State::default(),
            fullscreen_hint_until: None,
        };

        restore_settings(&mut app);
        if let Some(inst) = env_inst {
            app.inst = inst;
        }
        app.nav_motion = motion::Scalar::new(if app.nav_collapsed {
            th::NAV_W_COLLAPSED
        } else {
            th::NAV_W
        });
        let page0 = if app.paper_boot.is_some() {
            Page::Paper
        } else {
            match std::env::var("BTCQ_PAGE").as_deref() {
                Ok("research") => Page::Research,
                Ok("backtest") => Page::Backtest,
                Ok("paper") => Page::Paper,
                Ok("settings") => Page::Settings,
                Ok("settings-history") => {
                    app.settings_section = settings::Section::History;
                    Page::Settings
                }
                _ => app.preferences.initial_page(),
            }
        };
        (
            app,
            Task::batch([
                Task::done(Message::Page(page0)),
                Task::perform(service::ensure_running(), Message::ServiceReady),
                window_chrome::initialize(),
                maximize(),
            ]),
        )
    }

    fn update(&mut self, msg: Message) -> Task<Message> {
        let task = self.update_inner(msg);
        let url = self.jupyter.url();
        let left = self.nav_width();
        // 为还原窗口的原生缩放边缘留出命中区域，WebView 子窗口不覆盖它。
        let edge = if self.window_maximized { 0.0 } else { 6.0 };
        let width = (self.window_size.width - left - edge).max(1.0);
        let height =
            (self.window_size.height - th::TITLEBAR_H - jupyter::TOOLBAR_H - edge).max(1.0);
        let visible = self.page == Page::Research
            && self.delete_prompt.is_none()
            && !self.deleting()
            && !self.chart_max
            && self.window_size.width > 0.0
            && self.window_size.height > 0.0
            && url.is_some()
            && self.jupyter.can_embed();
        let signature = format!(
            "{visible}:{left}:{width}:{height}:{url:?}:{}:{}:{}",
            self.preferences.editor_font_size,
            self.preferences.autosave_secs,
            self.preferences.theme
        );
        if signature == self.embed_signature {
            return task;
        }
        self.embed_signature = signature;
        let profile = data::root().join("cache/webview");
        Task::batch([
            task,
            jupyter::embed(jupyter::Embed {
                visible,
                x: left as f64,
                y: (th::TITLEBAR_H + jupyter::TOOLBAR_H) as f64,
                width: width as f64,
                height: height as f64,
                url,
                profile,
                font_size: self.preferences.editor_font_size,
                autosave_secs: self.preferences.autosave_secs,
                light: self.preferences.theme == "light",
            }),
        ])
    }

    fn deleting(&self) -> bool {
        self.backtest.deleting || self.paper.deleting || self.jupyter.deleting
    }

    fn update_inner(&mut self, msg: Message) -> Task<Message> {
        if self.calendar_open() {
            match &msg {
                Message::Escape | Message::CapturedEscape => {
                    self.close_calendar();
                    return Task::none();
                }
                Message::Symbol(symbol::Msg::Open | symbol::Msg::OpenBatch)
                | Message::ArrowKey(_)
                | Message::KeyPan(_)
                | Message::ResetPrice
                | Message::ToggleChartMax => return Task::none(),
                Message::Page(_) | Message::Settings(settings::Msg::Section(_)) => {
                    self.close_calendar()
                }
                _ => {}
            }
        }
        if self.deleting()
            && matches!(
                &msg,
                Message::Page(_)
                    | Message::RequestDelete(_)
                    | Message::ConfirmDelete
                    | Message::RecycleDelete
                    | Message::RunActive
                    | Message::SaveActive
                    | Message::RenameActive
                    | Message::CloseRequested(_)
                    | Message::Script(script::Msg::Run | script::Msg::Save | script::Msg::New)
            )
        {
            return Task::none();
        }
        if (self.deleting() || self.delete_prompt.is_some() || self.paper.config_open())
            && matches!(
                &msg,
                Message::Symbol(symbol::Msg::Open | symbol::Msg::OpenBatch)
                    | Message::ToggleChartMax
                    | Message::ArrowKey(_)
                    | Message::KeyPan(_)
                    | Message::ResetPrice
            )
        {
            return Task::none();
        }
        if self.paper.config_open() {
            match &msg {
                Message::Escape | Message::CapturedEscape => {
                    return self.paper.update(paper::Msg::CloseOkx)
                }
                Message::RunActive | Message::SaveActive | Message::Page(_) => return Task::none(),
                _ => {}
            }
        }
        if self.delete_prompt.is_some() {
            if matches!(msg, Message::Escape | Message::CancelDelete) {
                self.delete_prompt = None;
                return Task::none();
            }
            if matches!(
                msg,
                Message::RunActive
                    | Message::SaveActive
                    | Message::RenameActive
                    | Message::Page(_)
                    | Message::Script(
                        script::Msg::Run
                            | script::Msg::Save
                            | script::Msg::New
                            | script::Msg::EditorAction(_)
                            | script::Msg::EditorFile(_)
                            | script::Msg::EditorEnter
                            | script::Msg::EditorIndent(_)
                            | script::Msg::EditorUndo(_)
                            | script::Msg::ImportReplay(_)
                    )
            ) {
                return Task::none();
            }
        }
        if self.symbol.open
            && matches!(
                msg,
                Message::KeyPan(_) | Message::ResetPrice | Message::ToggleChartMax
            )
        {
            return Task::none();
        }
        if self.timeframe_open {
            match msg {
                Message::ArrowKey(delta) => {
                    return self.update_inner(Message::TimeframeStep(delta));
                }
                Message::Symbol(symbol::Msg::Submit) => {
                    return self.update_inner(Message::Tf(self.timeframe_picker.selected()));
                }
                _ => {}
            }
        }
        if (self.timeframe_open || self.indicators_open)
            && matches!(
                msg,
                Message::ArrowKey(_)
                    | Message::KeyPan(_)
                    | Message::ResetPrice
                    | Message::ToggleChartMax
            )
        {
            return Task::none();
        }
        match msg {
            Message::RequestDelete(prompt) => {
                if self.delete_prompt.is_none() {
                    self.delete_prompt = Some(prompt);
                }
                Task::none()
            }
            Message::Notice(message) => {
                if self.delete_prompt.is_none() {
                    self.delete_prompt = Some(catalog::DeletePrompt::notice(message));
                }
                Task::none()
            }
            Message::ConfirmDelete | Message::RecycleDelete => {
                let mode = if matches!(msg, Message::RecycleDelete) {
                    deletion::Mode::Recycle
                } else {
                    deletion::Mode::Permanent
                };
                if let Some(prompt) = self.delete_prompt.take() {
                    self.update_inner(catalog::confirmed_action(*prompt.action, mode))
                } else {
                    Task::none()
                }
            }
            Message::CancelDelete => {
                self.delete_prompt = None;
                Task::none()
            }
            Message::SaveActive => match self.page {
                Page::Backtest if self.backtest.tab == backtest::View::Run => {
                    self.script.update(script::Msg::Save)
                }
                Page::Research => self
                    .jupyter
                    .update(jupyter::Msg::Command("docmanager:save")),
                _ => Task::none(),
            },
            Message::RunActive => match self.page {
                Page::Backtest if self.backtest.tab == backtest::View::Run => {
                    self.update_inner(Message::Script(script::Msg::Run))
                }
                _ => Task::none(),
            },
            Message::StopActive => {
                if self.page == Page::Backtest {
                    self.update_inner(Message::Script(script::Msg::Cancel))
                } else {
                    Task::none()
                }
            }
            Message::ScriptPoll => self.script.poll_output(),
            Message::RenameActive => {
                if self.page == Page::Research {
                    self.jupyter.update(jupyter::Msg::BeginRename)
                } else {
                    Task::none()
                }
            }
            Message::Window(action) => match action {
                window_chrome::Action::Minimize => {
                    iced::window::get_oldest().and_then(|id| iced::window::minimize(id, true))
                }
                window_chrome::Action::Maximize => {
                    iced::window::get_oldest().and_then(iced::window::toggle_maximize)
                }
                window_chrome::Action::Close => iced::window::get_oldest()
                    .and_then(|id| Task::done(Message::CloseRequested(id))),
                window_chrome::Action::Drag => {
                    let now = Instant::now();
                    let double = self
                        .title_last_press
                        .is_some_and(|last| now.duration_since(last) < Duration::from_millis(350));
                    self.title_last_press = if double { None } else { Some(now) };
                    if double {
                        iced::window::get_oldest().and_then(iced::window::toggle_maximize)
                    } else {
                        iced::window::get_oldest().and_then(iced::window::drag)
                    }
                }
            },
            Message::WindowMaximized(value) => {
                self.window_maximized = value;
                Task::none()
            }
            Message::CloseRequested(id) => {
                if !self.script.save_editor() {
                    return self.update_inner(Message::Notice(
                        self.script
                            .error
                            .clone()
                            .unwrap_or_else(|| "策略尚未保存".into()),
                    ));
                }
                chart_profile::flush();
                persist_settings(self);
                let _ = self.script.update(script::Msg::Cancel);
                // 退出时不再切回行情页，窗口留在当前页面直接关闭。
                let paper_shutdown = self.paper.shutdown();
                let mut jupyter_shutdown = Some(self.jupyter.shutdown());
                return paper_shutdown.then(move |_| {
                    jupyter_shutdown
                        .take()
                        .unwrap_or(Task::none())
                        .map(move |_| Message::CloseNow(id))
                });
            }
            Message::CloseNow(id) => return iced::window::close(id),
            Message::Download(msg) => self.update_download(msg),
            Message::Page(p) => {
                let returning_from_settings =
                    self.page == Page::Settings && p == self.settings_return_page;
                if self.page == Page::Settings && p != Page::Settings {
                    let _ = self.paper.update(paper::Msg::CloseOkx);
                }
                self.timeframe_open = false;
                self.indicators_open = false;
                self.symbol.open = false;
                self.script.dismiss_menu();
                if p == Page::Settings && self.page != Page::Settings {
                    self.settings_return_page = self.page;
                }
                self.page = p;
                if p != Page::Settings {
                    self.preferences.last_page = p.label().into();
                    persist_settings(self);
                }
                match p {
                    Page::Settings if self.settings_section == settings::Section::History => {
                        self.open_history_settings()
                    }
                    Page::Paper => {
                        self.paper.service_waiting = self.market.service_starting;
                        if self.market.service_starting {
                            Task::none()
                        } else {
                            self.paper.update(paper::Msg::Refresh)
                        }
                    }
                    Page::Research => self.jupyter.resume(),
                    Page::Backtest if returning_from_settings => Task::none(),
                    Page::Backtest => Task::batch([
                        self.backtest
                            .update(backtest::Msg::Tab(backtest::View::History)),
                        self.script.update(script::Msg::Refresh),
                    ]),
                    _ => Task::none(),
                }
            }

            Message::Paper(msg) => {
                if matches!(&msg, paper::Msg::Deleted(_)) {
                    self.script.discard_deleted_sources(&[]);
                    self.backtest.forget_deleted_outputs(&[]);
                }
                if let paper::Msg::Deleted(Ok((entry, _))) = &msg {
                    self.script.discard_deleted_sources(&entry.targets);
                    self.backtest.forget_deleted_outputs(&entry.targets);
                }
                let sort_changed = matches!(&msg, paper::Msg::Sort(_));
                if self.script.running()
                    && self
                        .script
                        .selected_choice()
                        .is_some_and(|choice| self.paper.deletes_source(&msg, choice))
                {
                    return self.update_inner(Message::Notice(
                        "此策略正在回测，请先停止任务，再删除策略文件。".into(),
                    ));
                }
                let refresh = matches!(&msg, paper::Msg::Deleted(_));
                let task = self.paper.update(msg);
                if sort_changed {
                    persist_settings(self);
                }
                if refresh {
                    Task::batch([
                        task,
                        self.script.update(script::Msg::Refresh),
                        self.backtest.update(backtest::Msg::Refresh),
                    ])
                } else {
                    task
                }
            }
            Message::Inst(inst) => self.switch_inst(inst),
            Message::SetKind(perp) => {
                if perp != self.inst.is_perp() && self.counterpart_available == Some(false) {
                    return Task::none();
                }
                let next = self.inst.with_kind(perp);
                self.switch_inst(next)
            }
            Message::Symbol(msg) => self.update_symbol(msg),
            Message::ArrowKey(delta) => {
                if self.symbol.open {
                    self.update_symbol(symbol::Msg::Move(delta))
                } else {
                    // 面板没开时方向键是价格轴缩放（↑ 放大）
                    self.update_inner(Message::PriceZoom {
                        delta: -(delta as f32),
                    })
                }
            }

            Message::OpenTimeframe => {
                if self.page == Page::Market && !self.chart_max {
                    self.indicators_open = false;
                    self.symbol.open = false;
                    self.timeframe_picker.open(self.tf);
                    self.timeframe_open = true;
                }
                Task::none()
            }
            Message::CloseTimeframe => {
                self.timeframe_open = false;
                Task::none()
            }
            Message::TimeframeStep(delta) => {
                if self.timeframe_open {
                    self.timeframe_picker.step(delta);
                }
                Task::none()
            }
            Message::Tf(t) => {
                self.timeframe_open = false;
                if t == self.tf {
                    return Task::none();
                }
                self.stash_chart();
                self.tf = t;
                self.reset_chart();
                self.restore_chart();
                if self
                    .market
                    .bars_updated
                    .is_some_and(|at| at.elapsed() < Duration::from_secs(2))
                {
                    Task::none()
                } else {
                    self.request_bars()
                }
            }

            Message::BarsLoaded(epoch, inst, tf, _) | Message::TailLoaded(epoch, inst, tf, _)
                if epoch != self.market.chart_epoch || inst != self.inst || tf != self.tf =>
            {
                Task::none()
            }
            Message::BarsLoaded(_, _, _, Ok(resp)) => self.bars_loaded(resp),

            Message::BarsLoaded(_, _, _, Err(e)) => self.bars_failed(e),
            Message::RetryBars => self.retry_bars(),
            Message::ServiceReady(result) => {
                if result.is_ok() {
                    update_check::upgrade::acknowledge();
                }
                self.service_ready(result)
            }
            Message::TailLoaded(_, _, _, result) => self.tail_loaded(result),

            Message::MoreBars(epoch, inst, tf, res) => self.older_bars(epoch, inst, tf, res),

            Message::TickerLoaded(epoch, inst, _)
            | Message::DerivsLoaded(epoch, inst, _)
            | Message::Live(epoch, inst, _)
                if epoch != self.market.instrument_epoch || inst != self.inst =>
            {
                Task::none()
            }
            Message::TickerLoaded(_, _, Ok(t)) => {
                self.market.ticker_loading = false;
                if t.inst != self.inst.id() {
                    return Task::none();
                }
                self.last_update = self.last_update.max(t.ts);
                self.ticker = Some(t);
                Task::none()
            }
            Message::TickerLoaded(_, _, Err(e)) => {
                self.market.ticker_loading = false;
                self.status_line = format!("行情接口异常：{e}");
                Task::none()
            }

            Message::StatusLoaded(Ok(s)) => self.status_updated(s),
            Message::StatusLoaded(Err(e)) => self.status_failed(e),

            Message::DerivsLoaded(_, _, Ok(d)) => {
                self.market.derivs_loading = false;
                if d.inst == self.inst.id() && self.inst.is_perp() {
                    self.derivs = Some(d);
                }
                Task::none()
            }
            Message::DerivsLoaded(_, _, Err(_)) => {
                self.market.derivs_loading = false;
                Task::none()
            }

            Message::Live(_, _, ev) => self.live_event(ev),

            Message::Tick => {
                // 状态机单元测试不写入用户的真实界面配置。
                #[cfg(not(test))]
                persist_settings(self);
                self.jupyter.poll();
                let script_output = self.script.poll_output();
                let paper_output = self.paper.poll_output();
                if self.market.service_starting {
                    return Task::batch([script_output, paper_output]);
                }
                if self
                    .fullscreen_hint_until
                    .is_some_and(|until| Instant::now() >= until)
                {
                    self.fullscreen_hint_until = None;
                }
                let tail = if self.page == Page::Market
                    && self.tf != Timeframe::M1
                    && !self.market.tail_loading
                    && !self.market.refresh_loading
                    && self.market.tail_updated.map_or(true, |at| {
                        at.elapsed()
                            >= Duration::from_secs(if self.tf.seconds() >= 86400 { 30 } else { 3 })
                    })
                    && matches!(self.load, LoadState::Ready)
                {
                    self.market.tail_loading = true;
                    load_tail(self.market.chart_epoch, self.inst.clone(), self.tf)
                } else {
                    Task::none()
                };
                let ticker = if self.page == Page::Market && !self.market.ticker_loading {
                    self.market.ticker_loading = true;
                    load_ticker(self.market.instrument_epoch, self.inst.clone())
                } else {
                    Task::none()
                };
                let status = if !self.market.status_loading {
                    self.market.status_loading = true;
                    load_status()
                } else {
                    Task::none()
                };
                let derivs = if self.page == Page::Market
                    && self.inst.is_perp()
                    && !self.market.derivs_loading
                {
                    self.market.derivs_loading = true;
                    load_derivs(self.market.instrument_epoch, self.inst.clone())
                } else {
                    Task::none()
                };
                Task::batch([script_output, paper_output, tail, ticker, status, derivs])
            }

            // ---- 图表交互
            Message::ChartHover => Task::none(),
            Message::ChartZoom { delta, at, width } => {
                self.view.last_plot_width = width;
                self.view.zoom(delta, at, self.bars.len());
                if delta < 0.0 {
                    self.maybe_load_more()
                } else {
                    Task::none()
                }
            }

            Message::PriceZoom { delta } => {
                if self.page != Page::Market {
                    return Task::none();
                }
                self.view.zoom_price(delta);
                // 价格轴是手动覆盖层，出问题最难查——留一行日志
                if std::env::var_os("BTCQ_DEBUG_INPUT").is_some() {
                    log_line(&format!("price zoom={:.3}", self.view.price_zoom));
                }
                Task::none()
            }

            Message::ResetPrice => {
                if self.page != Page::Market {
                    return Task::none();
                }
                self.view.reset_price();
                log_line("price reset -> auto");
                Task::none()
            }

            Message::Modifiers(m) => {
                let shift = m.shift();
                if shift != self.shift {
                    self.shift = shift;
                    log_line(&format!("shift={shift}"));
                }
                Task::none()
            }

            Message::RangeSelected(sel) => {
                self.selection = sel;
                if let Some((from, to)) = sel {
                    log_line(&format!("选区 {from}..{to}"));
                } else {
                    log_line("选区已清除");
                }
                Task::none()
            }

            Message::SendToResearch => {
                if let Some(mut selection) = self.current_selection() {
                    selection.to = self.tf.next_open(selection.to).unwrap_or(selection.to);
                    if let Err(error) = jupyter::save_selection(&selection) {
                        self.jupyter.error = Some(error);
                    }
                    let exit_fullscreen = if self.chart_max {
                        self.update_inner(Message::ToggleChartMax)
                    } else {
                        Task::none()
                    };
                    return Task::batch([
                        exit_fullscreen,
                        self.update_inner(Message::Page(Page::Research)),
                    ]);
                }
                Task::none()
            }

            Message::KeyPan(bars) => {
                if self.page != Page::Market {
                    return Task::none();
                }
                self.view.pan(bars, self.bars.len());
                if bars > 0.0 {
                    self.maybe_load_more()
                } else {
                    Task::none()
                }
            }

            Message::ChartPanXY { bars, vfrac } => {
                // 纵向只在真的动了的时候才改，避免每帧累加浮点误差
                if vfrac.abs() > 0.0001 {
                    self.view.pan_price(vfrac);
                    if std::env::var_os("BTCQ_DEBUG_INPUT").is_some() {
                        log_line(&format!(
                            "price pan vfrac={:.4} shift={:.3}",
                            vfrac, self.view.price_shift
                        ));
                    }
                }
                self.view.pan(bars, self.bars.len());
                if bars > 0.0 {
                    self.maybe_load_more()
                } else {
                    Task::none()
                }
            }

            Message::VolumeResize(frac) => {
                // 向上拖 = 成交量变高
                self.vol_ratio = (self.vol_ratio - frac).clamp(0.05, 0.5);
                Task::none()
            }

            Message::BackToLatest => {
                self.view.back_to_latest();
                Task::none()
            }

            // ---- 布局开关
            Message::ToggleNav => {
                self.nav_collapsed = !self.nav_collapsed;
                self.script.constrain_editor_width(
                    self.window_size.width
                        - if self.nav_collapsed {
                            th::NAV_W_COLLAPSED
                        } else {
                            th::NAV_W
                        },
                );
                self.nav_motion.set(
                    if self.nav_collapsed {
                        th::NAV_W_COLLAPSED
                    } else {
                        th::NAV_W
                    },
                    Instant::now(),
                );
                Task::none()
            }
            Message::AnimationFrame(now) => {
                self.nav_motion.advance(now);
                self.timeframe_picker.advance(now);
                self.view
                    .constrain_spacing(self.chart_plot_width(), self.bars.len());
                Task::none()
            }
            Message::ToggleChartMax => {
                if self.page != Page::Market && !self.chart_max {
                    return Task::none();
                }
                self.chart_max = !self.chart_max;
                self.fullscreen_hint_until = self
                    .chart_max
                    .then(|| Instant::now() + Duration::from_secs(4));
                let mode = if self.chart_max {
                    iced::window::Mode::Fullscreen
                } else {
                    iced::window::Mode::Windowed
                };
                iced::window::get_oldest().and_then(move |id| iced::window::change_mode(id, mode))
            }
            Message::ToggleVolume => {
                self.show_volume = !self.show_volume;
                persist_settings(self);
                Task::none()
            }
            Message::OpenIndicators => {
                if self.page == Page::Market && !self.chart_max {
                    self.timeframe_open = false;
                    self.symbol.open = false;
                    self.indicators_open = true;
                    self.indicator_editor = indicator_picker::Editor::new(self.indicators.params);
                }
                Task::none()
            }
            Message::CloseIndicators => {
                self.indicators_open = false;
                Task::none()
            }
            Message::OpenIndicatorParameters(pane) => {
                if (self.page == Page::Market || self.chart_max)
                    && self.indicators.panes.get(pane).enabled
                {
                    self.timeframe_open = false;
                    self.symbol.open = false;
                    self.indicators_open = true;
                    self.indicator_editor =
                        indicator_picker::Editor::for_pane(self.indicators.params, pane);
                }
                Task::none()
            }
            Message::MoveIndicatorPane(pane, target) => {
                self.indicators.panes.move_to(pane, target);
                persist_settings(self);
                Task::none()
            }
            Message::IndicatorOverlay(overlay, enabled) => {
                self.indicators.toggle(overlay, enabled);
                persist_settings(self);
                Task::none()
            }
            Message::IndicatorPane(pane, enabled) => {
                self.indicators.panes.set_enabled(pane, enabled);
                persist_settings(self);
                Task::none()
            }
            Message::ResizeIndicatorPane(pane, delta) => {
                let height = self.indicators.panes.get(pane).height + delta;
                self.indicators.panes.set_height(pane, height);
                Task::none()
            }
            Message::SaveIndicatorLayout => {
                persist_settings(self);
                Task::none()
            }
            Message::EditIndicatorParameter(field, value) => {
                if self.indicators_open {
                    self.indicator_editor.edit(field, value);
                }
                Task::none()
            }
            Message::SaveIndicatorParameters => {
                if self.indicators_open {
                    match self.indicator_editor.parse() {
                        Ok(params) => {
                            self.indicators.params = params;
                            self.indicators_open = false;
                            persist_settings(self);
                        }
                        Err(error) => self.indicator_editor.error = Some(error),
                    }
                }
                Task::none()
            }
            Message::ResetIndicatorParameters => {
                self.indicator_editor.reset();
                Task::none()
            }
            Message::CapturedEscape => {
                // 文本框已消费 Escape，只关闭自己的浮层，不能继续退出全屏或切换页面。
                if self.symbol.open || self.indicators_open {
                    return self.update_inner(Message::Escape);
                }
                Task::none()
            }
            Message::Escape => {
                if self.indicators_open {
                    self.indicators_open = false;
                    return Task::none();
                }
                if self.timeframe_open {
                    self.timeframe_open = false;
                    return Task::none();
                }
                if self.symbol.open {
                    return self.update_symbol(symbol::Msg::Close);
                }
                if self.page == Page::Settings {
                    return self.update_settings(settings::Msg::Close);
                }
                if self.page == Page::Backtest && self.script.menu_open() {
                    return self.script.update(script::Msg::ToggleMore);
                }
                if self.page == Page::Research && self.jupyter.is_renaming() {
                    return self.jupyter.update(jupyter::Msg::CancelRename);
                }
                if self.chart_max {
                    return self.update_inner(Message::ToggleChartMax);
                }
                Task::none()
            }
            Message::Settings(msg) => self.update_settings(msg),
            Message::Updates(msg) => self.update_software(msg),
            Message::Resized(size) => {
                log_line(&format!(
                    "window size={:.0}x{:.0} (逻辑像素)",
                    size.width, size.height
                ));
                self.window_size = size;
                self.script
                    .constrain_editor_width(size.width - self.nav_width());
                self.view
                    .constrain_spacing(self.chart_plot_width(), self.bars.len());
                iced::window::get_oldest()
                    .and_then(iced::window::get_maximized)
                    .map(Message::WindowMaximized)
            }

            Message::Backtest(backtest::Msg::StopReport(folder))
                if self.script.running() && self.script.run_folder() == Some(folder.as_path()) =>
            {
                self.update_inner(Message::Script(script::Msg::Cancel))
            }
            Message::Backtest(backtest::Msg::OpenStrategy(choice)) => {
                if self.script.running() && !self.script.source_running(&choice) {
                    return self.update_inner(Message::Notice(
                        "请先停止当前回测，再切换策略工作区。".into(),
                    ));
                }
                let previous = self.script.path.clone();
                let select = self.script.update(script::Msg::Select(choice));
                if previous != self.script.path {
                    self.backtest.new_file();
                }
                let view = self
                    .backtest
                    .update(backtest::Msg::Tab(backtest::View::Run));
                Task::batch([select, view])
            }
            Message::Backtest(backtest::Msg::OpenReportEditor(report)) => {
                if self.script.running() {
                    if self.script.run_folder() == Some(report.folder.as_path()) {
                        return self
                            .backtest
                            .update(backtest::Msg::Tab(backtest::View::Run));
                    }
                    return self.update_inner(Message::Notice(
                        "请先停止当前回测，再切换策略工作区。".into(),
                    ));
                }
                let source = report
                    .origin
                    .as_ref()
                    .and_then(|origin| {
                        self.script.choices().iter().find(|c| {
                            c.path().is_file() && paper_store::same_path(origin, &c.manifest.origin)
                        })
                    })
                    .cloned();
                if source.is_none() && strategy_files::replay_choice(&report.folder).is_err() {
                    let result = self.backtest.update(backtest::Msg::Select(report));
                    let notice = self.update_inner(Message::Notice(
                        "此历史记录保留了回测结果，但没有完整策略文件；可从策略列表打开脚本。"
                            .into(),
                    ));
                    return Task::batch([result, notice]);
                }
                self.backtest.new_file();
                let task = if let Some(source) = source {
                    let task = self.script.update(script::Msg::Select(source));
                    self.script.link_report(report.folder);
                    task
                } else {
                    self.script.update(script::Msg::ImportReplay(report.folder))
                };
                let view = self
                    .backtest
                    .update(backtest::Msg::Tab(backtest::View::Run));
                Task::batch([task, view])
            }
            Message::Backtest(msg) => {
                if matches!(&msg, backtest::Msg::Deleted(_)) {
                    self.script.discard_deleted_sources(&[]);
                }
                if let backtest::Msg::Deleted(Ok((entry, _))) = &msg {
                    self.script.discard_deleted_sources(&entry.targets);
                    self.paper.forget_deleted(entry);
                }
                if matches!(&msg, backtest::Msg::Tab(backtest::View::History))
                    && !self.script.save_editor()
                {
                    return Task::none();
                }
                let paper_busy = match &msg {
                    backtest::Msg::DeleteSource(choice) => self.paper.busy_source(choice),
                    backtest::Msg::DeleteMany(targets, _) => {
                        targets.iter().any(|target| match target {
                            backtest::DeleteTarget::Source(choice) => {
                                self.paper.busy_source(choice)
                            }
                            _ => false,
                        })
                    }
                    _ => false,
                };
                if paper_busy {
                    return self.update_inner(Message::Notice(
                        "此策略正在模拟运行，请先停止任务，再删除策略文件。".into(),
                    ));
                }
                if let backtest::Msg::DeleteMany(targets, _) = &msg {
                    if self.script.running()
                        && targets.iter().any(|target| match target {
                            backtest::DeleteTarget::Report(folder) => {
                                self.script.run_folder() == Some(folder.as_path())
                            }
                            backtest::DeleteTarget::Source(choice) => {
                                self.script.selected_choice().is_some_and(|s| {
                                    paper_store::same_path(
                                        &s.manifest.origin,
                                        &choice.manifest.origin,
                                    )
                                })
                            }
                        })
                    {
                        self.backtest.error = Some("请先停止所选回测，再删除".into());
                        return Task::none();
                    }
                }
                if let backtest::Msg::DeleteSource(choice) = &msg {
                    if self.script.running()
                        && self.script.selected_choice().is_some_and(|s| {
                            paper_store::same_path(&s.manifest.origin, &choice.manifest.origin)
                        })
                    {
                        self.backtest.error = Some("请先停止该策略的回测，再删除".into());
                        return Task::none();
                    }
                }
                if let backtest::Msg::DeleteReport(folder) = &msg {
                    if self.script.running() && self.script.run_folder() == Some(folder.as_path()) {
                        self.backtest.error = Some("请先停止回测，再删除".into());
                        return Task::none();
                    }
                }
                let refresh_simulations = matches!(&msg, backtest::Msg::Deleted(_));
                let refresh_sources = refresh_simulations || matches!(&msg, backtest::Msg::Refresh);
                if matches!(
                    &msg,
                    backtest::Msg::Tab(_) | backtest::Msg::Select(_) | backtest::Msg::LoadFolder(_)
                ) {
                    self.script.dismiss_menu();
                }
                let sort_changed = matches!(&msg, backtest::Msg::Sort(_));
                let task = self.backtest.update(msg);
                if sort_changed {
                    persist_settings(self);
                }
                if refresh_sources {
                    let sources = self.script.update(script::Msg::Refresh);
                    let simulations = if refresh_simulations {
                        self.paper.update(paper::Msg::Refresh)
                    } else {
                        Task::none()
                    };
                    Task::batch([task, sources, simulations])
                } else {
                    task
                }
            }
            Message::Script(msg) => {
                let previous_path = self.script.path.clone();
                let was_running = self.script.running();
                let open_editor = matches!(
                    &msg,
                    script::Msg::New
                        | script::Msg::Select(_)
                        | script::Msg::Imported(Ok(_))
                        | script::Msg::ReplayImported(_, Ok(_))
                );
                let finished = match &msg {
                    script::Msg::Done(id, _) => self.script.accepts(*id),
                    script::Msg::Cancel => self.script.running(),
                    _ => false,
                };
                let report = match &msg {
                    script::Msg::Done(id, Ok(output)) if self.script.accepts(*id) => {
                        Some(output.folder.clone())
                    }
                    script::Msg::Cancel if self.script.running() => {
                        self.script.run_folder().map(PathBuf::from)
                    }
                    _ => None,
                };
                let task = self.script.update(msg);
                if previous_path != self.script.path || !was_running && self.script.running() {
                    self.backtest.new_file();
                    if open_editor || self.script.running() {
                        let _ = self
                            .backtest
                            .update(backtest::Msg::Tab(backtest::View::Run));
                    }
                }
                if let Some(folder) = report {
                    self.script.dismiss_menu();
                    return Task::batch([
                        task,
                        if self.backtest.tab == backtest::View::Run {
                            self.backtest.update(backtest::Msg::AttachFolder(folder))
                        } else {
                            self.backtest.update(backtest::Msg::Refresh)
                        },
                    ]);
                }
                if finished {
                    let refresh = self.backtest.update(backtest::Msg::Refresh);
                    return Task::batch([task, refresh]);
                }
                task
            }
            Message::Jupyter(msg) => {
                if matches!(msg, jupyter::Msg::Open(_)) {
                    self.page = Page::Research;
                    self.preferences.last_page = "研究".into();
                }
                let remember = matches!(&msg, jupyter::Msg::Sort(_) | jupyter::Msg::Open(_));
                let task = self.jupyter.update(msg);
                if remember {
                    persist_settings(self);
                }
                task
            }
        }
    }

    // ------------------------------------------------------------ view

    fn workspace_page(&self) -> Page {
        match (self.page, self.settings_return_page) {
            (Page::Settings, Page::Settings) => Page::Market,
            (Page::Settings, previous) => previous,
            (page, _) => page,
        }
    }

    fn view(&self) -> Element<'_, Message> {
        // 图表最大化：只留图表，Esc 退出
        if self.chart_max {
            let chart = self.market_view();
            if self.symbol.open {
                return stack![chart, self.symbol_view()]
                    .width(Fill)
                    .height(Fill)
                    .into();
            }
            if self.indicators_open {
                return stack![chart, self.indicators_view()]
                    .width(Fill)
                    .height(Fill)
                    .into();
            }
            return if self.fullscreen_hint_until.is_some() {
                stack![
                    chart,
                    container(
                        container(text("按下 ESC 退出").size(14).color(th::text()))
                            .padding([12, 22])
                            .style(|_| container::Style {
                                background: Some(th::surface().into()),
                                border: Border {
                                    color: th::border(),
                                    width: 1.0,
                                    radius: 10.0.into()
                                },
                                ..Default::default()
                            })
                    )
                    .padding(20)
                    .center_x(Fill)
                ]
                .width(Fill)
                .height(Fill)
                .into()
            } else {
                chart
            };
        }

        let workspace_page = self.workspace_page();
        let body: Element<'_, Message> = match workspace_page {
            Page::Market => self.market_view(),
            Page::Research => self
                .jupyter
                .view(self.tz, self.window_size.width - self.nav_width()),
            Page::Backtest => self.backtest.view(
                &self.script,
                self.tz,
                self.window_size.width - self.nav_width(),
            ),
            Page::Paper => self
                .paper
                .view(self.tz, self.window_size.width - self.nav_width()),
            Page::Settings => unreachable!("设置使用弹窗显示"),
        };

        let content: Element<Message> = if workspace_page == Page::Market {
            column![self.topbar(), body].width(Fill).height(Fill).into()
        } else {
            container(body).width(Fill).height(Fill).into()
        };
        let main = row![self.nav(), content].width(Fill).height(Fill);

        let body: Element<Message> = if workspace_page == Page::Market {
            column![main, self.statusbar()]
                .width(Fill)
                .height(Fill)
                .into()
        } else {
            main.into()
        };
        let body = motion::overlay_gate(self.page == Page::Settings, body);
        let body: Element<Message> = if self.page == Page::Settings {
            let backdrop = opaque(
                mouse_area(
                    container(horizontal_space())
                        .width(Fill)
                        .height(Fill)
                        .style(|_| container::Style {
                            background: Some(th::alpha(th::bg(), 0.78).into()),
                            ..Default::default()
                        }),
                )
                .on_press(Message::Settings(settings::Msg::Close)),
            );
            let calendar = self.calendar_view();
            let settings = stack![
                body,
                backdrop,
                motion::overlay_gate(self.symbol.open || calendar.is_some(), self.settings_view())
            ]
            .width(Fill)
            .height(Fill);
            if let Some(picker) = calendar {
                settings.push(picker).into()
            } else {
                settings.into()
            }
        } else {
            stack![body].width(Fill).height(Fill).into()
        };
        let body: Element<Message> = if self.timeframe_open {
            stack![body, self.timeframe_view()]
                .width(Fill)
                .height(Fill)
                .into()
        } else {
            body
        };
        // 标的搜索面板盖在最上层（它自带压暗背景，点空白即关闭）
        let body: Element<Message> = if self.indicators_open {
            stack![body, self.indicators_view()]
                .width(Fill)
                .height(Fill)
                .into()
        } else {
            body
        };
        let body: Element<Message> = if self.symbol.open {
            stack![body, self.symbol_view()]
                .width(Fill)
                .height(Fill)
                .into()
        } else {
            body
        };
        let body = catalog::delete_layer(body, self.delete_prompt.as_ref());
        let body = catalog::processing_layer(body, self.deleting());
        column![
            window_chrome::view(
                self.window_maximized,
                self.nav_collapsed,
                Some(self.workspace_heading()),
            ),
            body
        ]
        .width(Fill)
        .height(Fill)
        .into()
    }

    fn market_view(&self) -> Element<'_, Message> {
        let chart = canvas(Chart {
            appearance: self.preferences.chart,
            inst: self.inst.id(),
            tf: self.tf.code(),
            bars: &self.bars,
            revision: self.chart_revision,
            view: self.view,
            vol_ratio: self.vol_ratio,
            tz: self.tz,
            tick: self.tick,
            show_volume: self.show_volume,
            indicators: self.indicators,
            load: &self.load,
            loading_more: self.loading_more,
            selection: self.selection,
            shift: self.shift,
            nav_w: if self.chart_max {
                0.0
            } else {
                self.nav_width()
            },
            win: self.window_size,
            chrome: if self.chart_max {
                (0.0, 0.0)
            } else {
                (th::TITLEBAR_H + th::TOPBAR_H, th::STATUSBAR_H)
            },
        })
        .width(Fill)
        .height(Fill);

        let feedback: Option<Element<Message>> = match &self.load {
            _ if self.market.service_starting && self.bars.is_empty() => Some(
                row![
                    motion::spinner(),
                    text("正在启动本地行情服务…").size(12).color(th::dim())
                ]
                .spacing(10)
                .align_y(Alignment::Center)
                .into(),
            ),
            LoadState::Loading => Some(
                row![
                    motion::spinner(),
                    text("加载行情…").size(12).color(th::dim())
                ]
                .spacing(10)
                .align_y(Alignment::Center)
                .into(),
            ),
            LoadState::Ready if self.bars.is_empty() => {
                let stage = self
                    .status
                    .as_ref()
                    .and_then(|s| s.history.get(self.inst.id()));
                let message = match stage.map(String::as_str) {
                    Some("preparing") => "正在同步历史行情…",
                    Some("degraded") => "历史行情同步失败，正在重试",
                    _ => "当前周期暂无行情",
                };
                Some(
                    row![
                        text(message).size(12).color(th::dim()),
                        motion::button(text("重新加载").size(11), motion::Tone::Secondary)
                            .on_press_maybe(
                                (!self.market.refresh_loading).then_some(Message::RetryBars)
                            ),
                    ]
                    .spacing(12)
                    .align_y(Alignment::Center)
                    .into(),
                )
            }
            LoadState::Failed(error) => Some(
                row![
                    text("行情暂时不可用").size(12).color(th::dim()),
                    tooltip(
                        motion::button(text("重试").size(11), motion::Tone::Secondary)
                            .on_press(Message::RetryBars),
                        text(error).size(11).width(360),
                        tooltip::Position::Bottom
                    ),
                ]
                .spacing(12)
                .align_y(Alignment::Center)
                .into(),
            ),
            _ => None,
        };
        let chart_area: Element<Message> = if let Some(feedback) = feedback {
            stack![chart, container(feedback).center_x(Fill).center_y(Fill)]
                .width(Fill)
                .height(Fill)
                .into()
        } else {
            chart.into()
        };

        // 有选区时在图表上方压一条提示带：框完立刻知道"选的是哪一段、
        // 多少根、送去研究会带上什么参数"。没有选区就不占高度。
        let Some(sel) = self.current_selection() else {
            return chart_area;
        };
        let span = self
            .bars
            .iter()
            .filter(|b| b.ts >= sel.from && b.ts <= sel.to)
            .count();
        let strip = container(
            row![
                text("选区").size(10).color(th::dim()),
                text(format!(
                    "{} → {}",
                    crate::fmt::iso8601(sel.from),
                    crate::fmt::iso8601(sel.to)
                ))
                .size(11)
                .color(th::text()),
                text(format!("{span} 根 · {}", sel.tf))
                    .size(10)
                    .color(th::dim()),
                horizontal_space(),
                motion::button(text("送去研究").size(11), motion::Tone::Primary)
                    .padding([3, 8])
                    .on_press(Message::SendToResearch),
                motion::button(text("清除").size(11), motion::Tone::Ghost)
                    .padding([3, 8])
                    .on_press(Message::RangeSelected(None)),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        )
        .width(Fill)
        .padding([4, 10])
        .style(|_t| container::Style {
            background: Some(Background::Color(Color {
                a: 0.16,
                ..th::accent()
            })),
            border: Border {
                width: 0.0,
                radius: 0.0.into(),
                color: th::border(),
            },
            ..container::Style::default()
        });

        column![strip, chart_area].width(Fill).height(Fill).into()
    }

    fn theme(&self) -> Theme {
        th::theme()
    }

    pub(crate) fn nav_width(&self) -> f32 {
        self.nav_motion.value
    }

    pub(crate) fn chart_plot_width(&self) -> f32 {
        (self.window_size.width
            - if self.chart_max {
                0.0
            } else {
                self.nav_width()
            }
            - th::AXIS_W)
            .max(1.0)
    }

    /// 当前选区 + 当前品种/周期 → 一份研究参数
    fn current_selection(&self) -> Option<model::Selection> {
        let (from, to) = self.selection?;
        Some(model::Selection {
            inst: self.inst.id().to_string(),
            tf: self.tf.code().to_string(),
            from,
            to,
        })
    }

    fn subscription(&self) -> Subscription<Message> {
        Subscription::batch([
            self.paper.subscription(),
            if self.page == Page::Backtest
                && self.backtest.tab == backtest::View::History
                && self.backtest.has_running_history()
            {
                iced::time::every(Duration::from_secs(1))
                    .map(|_| Message::Backtest(backtest::Msg::Refresh))
            } else {
                Subscription::none()
            },
            if self.script.running() {
                iced::time::every(Duration::from_millis(500)).map(|_| Message::ScriptPoll)
            } else {
                Subscription::none()
            },
            if self.nav_motion.active() || (self.timeframe_open && self.timeframe_picker.active()) {
                iced::window::frames().map(Message::AnimationFrame)
            } else {
                Subscription::none()
            },
            iced::window::close_requests().map(Message::CloseRequested),
            iced::time::every(Duration::from_secs(3)).map(|_| Message::Tick),
            // 标的换了就换一条订阅：run_with_id 的 id 变了，旧流会被丢掉，
            // 新流按新标的过滤，不会出现"图上是 ETH、推送还是 BTC"
            Subscription::run_with_id(
                (
                    "ws",
                    self.inst.id().to_string(),
                    self.market.instrument_epoch,
                ),
                {
                    let epoch = self.market.instrument_epoch;
                    let inst = self.inst.clone();
                    client::live_stream(inst.id().to_string())
                        .map(move |event| Message::Live(epoch, inst.clone(), event))
                },
            ),
            // 窗口尺寸/缩放变化：没有这条日志，DPI 相关的布局问题只能靠猜
            iced::window::resize_events().map(|(_, size)| Message::Resized(size)),
            // Shift 单独订阅：框选靠它，而且松开时要能第一时间恢复
            iced::event::listen_with(|event, status, _id| match event {
                iced::Event::Keyboard(iced::keyboard::Event::ModifiersChanged(m)) => {
                    Some(Message::Modifiers(m))
                }
                // A focused text input captures Escape while losing focus. Close
                // this dialog on that same press without handling Escape twice.
                iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
                    key: iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape),
                    ..
                }) if status == iced::event::Status::Captured => Some(Message::CapturedEscape),
                _ => None,
            }),
            iced::keyboard::on_key_press(|key, mods| {
                use iced::keyboard::key::Named;
                match key {
                    iced::keyboard::Key::Character(c)
                        if mods.control() && c.eq_ignore_ascii_case("s") =>
                    {
                        Some(Message::SaveActive)
                    }
                    // Ctrl+K：随时换标的。这是这个界面里最常用的一个"跳转"，
                    // 不该要求用户先把鼠标挪到标题栏那一小块上
                    iced::keyboard::Key::Character(c)
                        if mods.control() && c.eq_ignore_ascii_case("k") =>
                    {
                        Some(Message::Symbol(symbol::Msg::Open))
                    }
                    iced::keyboard::Key::Named(Named::Enter) if mods.control() => {
                        Some(Message::RunActive)
                    }
                    iced::keyboard::Key::Named(Named::F5) if mods.shift() => {
                        Some(Message::StopActive)
                    }
                    iced::keyboard::Key::Named(Named::F5) => Some(Message::RunActive),
                    // 面板打开时回车 = 切换；没打开时由 update 直接忽略
                    iced::keyboard::Key::Named(Named::Enter) => {
                        Some(Message::Symbol(symbol::Msg::Submit))
                    }
                    iced::keyboard::Key::Named(Named::F11) => Some(Message::ToggleChartMax),
                    iced::keyboard::Key::Named(Named::Escape) => Some(Message::Escape),
                    iced::keyboard::Key::Named(Named::F2) => Some(Message::RenameActive),
                    // 键盘也要能操作图表：不依赖鼠标落点，笔记本上更快，
                    // 也是唯一能自动化回归的输入方式（鼠标坐标受 DPI 影响）。
                    iced::keyboard::Key::Named(Named::ArrowLeft) => {
                        Some(Message::KeyPan(if mods.shift() { 20.0 } else { 5.0 }))
                    }
                    iced::keyboard::Key::Named(Named::ArrowRight) => {
                        Some(Message::KeyPan(if mods.shift() { -20.0 } else { -5.0 }))
                    }
                    iced::keyboard::Key::Named(Named::ArrowUp) => Some(Message::ArrowKey(-1)),
                    iced::keyboard::Key::Named(Named::ArrowDown) => Some(Message::ArrowKey(1)),

                    iced::keyboard::Key::Character(c) if c.as_ref() == "0" => {
                        Some(Message::ResetPrice)
                    }
                    _ => None,
                }
            }),
        ])
    }
}

// ---------------------------------------------------------------- 辅助

/// 运行期文件目录（配置、脚本产物都在这里，删掉即回到全新状态）。
pub(crate) fn runtime_dir() -> PathBuf {
    workspace_root()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("runtime")
}

/// 从磁盘恢复上一次的界面配置。
fn restore_settings(app: &mut App) {
    let s = settings::Settings::load();
    app.inst = s.inst();
    app.tf = s.tf();
    app.show_volume = s.show_volume;
    app.indicators = s.indicators;
    app.vol_ratio = s.vol_ratio;
    app.view.count = s.count;
    app.view.price_zoom = s.price_zoom;
    app.view.price_shift = s.price_shift;
    app.nav_collapsed = s.nav_collapsed;
    app.tz = s.tz;
    app.saved = s.fingerprint();
    motion::set_reduced(s.reduced_motion);
    th::set_light(s.theme == "light");
    app.script.font_size = s.editor_font_size;
    app.script.timeout_secs = s.script_timeout_secs;
    app.backtest.page_size = s.fills_page_size;
    catalog::set_density(s.list_density);
    script::set_output_preferences(s.output);
    script::set_output_font_size(s.editor_font_size);
    app.paper.apply_editor_preferences(s.editor_font_size);
    if s.remember_sort {
        app.jupyter.sort = s.list_sorts.research;
        app.backtest.sort = s.list_sorts.backtest;
        app.paper.sort = s.list_sorts.paper;
    }
    let _ = app.backtest.set_timezone(s.tz);
    app.preferences = s;
    log_line(&format!(
        "已恢复配置 tf={} 品种={} 量={} 缩放到 {}",
        app.tf.code(),
        app.inst.id(),
        app.show_volume,
        app.view.count
    ));
}

/// 配置有变化才落盘（每次 Tick 都会调，不能每次都写文件）。
pub(crate) fn current_settings(app: &App) -> settings::Settings {
    settings::Settings {
        list_sorts: if app.preferences.remember_sort {
            settings::ListSorts {
                research: app.jupyter.sort,
                backtest: app.backtest.sort,
                paper: app.paper.sort,
            }
        } else {
            settings::ListSorts::default()
        },
        // inst 是权威字段；kind 只为兼容老版本读取时推导，仍然同步写一份
        inst: app.inst.id().to_string(),
        kind: if app.inst.is_perp() {
            "swap".into()
        } else {
            "spot".into()
        },
        tf: app.tf.code().to_string(),
        show_volume: app.show_volume,
        indicators: app.indicators,
        vol_ratio: app.vol_ratio,
        count: app.view.count,
        price_zoom: app.view.price_zoom,
        price_shift: app.view.price_shift,
        nav_collapsed: app.nav_collapsed,
        tz: app.tz,
        ..app.preferences.clone()
    }
}
fn persist_settings(app: &mut App) {
    let s = current_settings(app);
    let fp = s.fingerprint();
    if fp != app.saved {
        s.save();
        app.saved = fp;
    }
}

/// 在交易所目录里搜标的。空查询 → 服务端回热门列表。
fn load_symbols(request: u64, query: String) -> Task<Message> {
    let sent = query.clone();
    Task::perform(
        async move { client::search_symbols(&base(), &query, 40).await },
        // 把当时的查询串带回去：打字太快时，旧请求的响应必须被丢弃
        move |result| Message::Symbol(symbol::Msg::Loaded(request, sent.clone(), result)),
    )
}

/// 追加一行到 `logs/desktop.log`。
///
/// 桌面程序必须有日志：出问题时用户能发给我一个文件，
/// 而不是"它就是这样"。也让自动化验证能确认数据是否真的到了 UI。
pub(crate) fn log_line(msg: &str) {
    let dir = data::root().join("logs/system");
    let _ = std::fs::create_dir_all(&dir);
    let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("desktop.log"))
    else {
        return;
    };
    use std::io::Write;
    let _ = writeln!(f, "{}  {}", chrono::Local::now().format("%H:%M:%S"), msg);
}

fn workspace_root() -> Option<PathBuf> {
    locate_workspace(
        &std::env::current_exe().ok()?,
        std::env::current_dir().ok().as_deref(),
    )
}

fn locate_workspace(
    executable: &std::path::Path,
    cwd: Option<&std::path::Path>,
) -> Option<PathBuf> {
    let package = executable.parent()?;
    if package.join("manifest.json").is_file() && package.join("env/quant.ps1").is_file() {
        return Some(package.to_owned());
    }
    let ancestors: Vec<_> = executable.parent()?.ancestors().take(8).collect();
    // 构建目录可能遗留 runtime/workspace；它不是解释器和源码的拥有者。
    ancestors
        .iter()
        .copied()
        .chain(cwd.into_iter().flat_map(|path| path.ancestors().take(8)))
        .find(|dir| dir.join("Cargo.toml").is_file() && dir.join("crates/desktop").is_dir())
        .or_else(|| {
            ancestors
                .iter()
                .copied()
                .chain(cwd.into_iter().flat_map(|path| path.ancestors().take(8)))
                .find(|dir| dir.join("runtime/python312/python.exe").is_file())
        })
        .map(std::path::Path::to_path_buf)
}

/// 内置 Python 解释器路径：`<workspace>/runtime/python312/python.exe`
pub(crate) fn python_path() -> Option<PathBuf> {
    // CI/开发环境显式选择解释器；未设置时继续使用应用内置运行时。
    if let Some(path) = std::env::var_os("BTCQ_PYTHON") {
        let path = PathBuf::from(path);
        return path.is_file().then_some(path);
    }
    let root = workspace_root()?;
    let p = root.join("runtime").join("python312").join("python.exe");
    p.is_file().then_some(p)
}

/// 在**内置** Python 里跑用户代码。
///
/// 用 `spawn_blocking` 是因为 `std::process::Command` 是阻塞的，
/// 直接在 iced 的 async 任务里调用会卡住整个 UI 线程。
/// 从 Python 输出里提取图层数据。
///
/// 约定（一行一条，多余字符忽略）：
///   SIGNAL <ts> <price> <up|down> [标签]
///   TRADE  <ts> <price> <long|short> <entry|exit> [pnl]
///
/// 用文本协议而不是 JSON：脚本里一行 print 就能出图，回测引擎也已经在
/// 输出人类可读的明细，不需要为界面再加一层序列化。
fn parse_overlays(stdout: &str) -> (Vec<model::Signal>, Vec<model::TradeMark>) {
    let mut signals = Vec::new();
    let mut trades = Vec::new();
    for line in stdout.lines() {
        let mut it = line.split_whitespace();
        match it.next() {
            Some("SIGNAL") => {
                let (Some(ts), Some(price), Some(dir)) = (it.next(), it.next(), it.next()) else {
                    continue;
                };
                let (Ok(ts), Ok(price)) = (ts.parse::<i64>(), price.parse::<f64>()) else {
                    continue;
                };
                signals.push(model::Signal {
                    ts,
                    price,
                    up: dir.eq_ignore_ascii_case("up") || dir.eq_ignore_ascii_case("buy"),
                    label: it.next().unwrap_or("").to_string(),
                });
            }
            Some("TRADE") => {
                let (Some(ts), Some(price), Some(side), Some(kind)) =
                    (it.next(), it.next(), it.next(), it.next())
                else {
                    continue;
                };
                let (Ok(ts), Ok(price)) = (ts.parse::<i64>(), price.parse::<f64>()) else {
                    continue;
                };
                trades.push(model::TradeMark {
                    ts,
                    price,
                    long: side.eq_ignore_ascii_case("long"),
                    entry: kind.eq_ignore_ascii_case("entry"),
                    pnl: it.next().and_then(|v| v.parse().ok()).unwrap_or(0.0),
                });
            }
            _ => {}
        }
    }
    (signals, trades)
}

async fn execute_python(src: String) -> PyOutput {
    tokio::task::spawn_blocking(move || {
        let Some(py) = python_path() else {
            return PyOutput {
                ok: false,
                stdout: "找不到内置 Python。\n\n请先运行：  .\\env\\install-runtime.ps1\n\
                         它会把 Python 3.12 装到 runtime\\python312 并装好依赖。"
                    .to_string(),
            };
        };

        let root = match workspace_root() {
            Some(r) => r,
            None => {
                return PyOutput {
                    ok: false,
                    stdout: "无法定位工作目录".to_string(),
                }
            }
        };
        let run_dir = root.join("runtime").join("workspace");
        let _ = std::fs::create_dir_all(&run_dir);
        let script = run_dir.join("snippet.py");
        if let Err(e) = std::fs::write(&script, &src) {
            return PyOutput {
                ok: false,
                stdout: format!("写临时脚本失败：{e}"),
            };
        }

        let mut command = Command::new(&py);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }
        let out = command
            .arg(&script)
            .current_dir(&run_dir)
            .env("PYTHONIOENCODING", "utf-8")
            .env("PYTHONUTF8", "1")
            .env("PYTHONNOUSERSITE", "1")
            .env("BTCQUANT_API", base())
            // SDK 就在仓库的 python/ 下；内置运行时不需要 pip install 它
            .env("PYTHONPATH", root.join("python"))
            .output();

        match out {
            Ok(o) => {
                let mut s = String::from_utf8_lossy(&o.stdout).to_string();
                let err = String::from_utf8_lossy(&o.stderr);
                if !err.trim().is_empty() {
                    if !s.is_empty() {
                        s.push('\n');
                    }
                    s.push_str("--- stderr ---\n");
                    s.push_str(&err);
                }
                PyOutput {
                    ok: o.status.success(),
                    stdout: s,
                }
            }
            Err(e) => PyOutput {
                ok: false,
                stdout: format!("启动 Python 失败：{e}"),
            },
        }
    })
    .await
    .unwrap_or(PyOutput {
        ok: false,
        stdout: "Python 任务异常终止".to_string(),
    })
}

/// 窗口初始尺寸（最大化生效前的第一帧）。
///
/// 真实尺寸由 `maximize()` 交给系统决定，这样 720p、1080p、4K、150% 缩放
/// 都不会错位。想固定窗口大小就设 `BTCQ_WINDOW=1600x900`，此时不再最大化。
fn window_size() -> iced::Size {
    let raw = std::env::var("BTCQ_WINDOW").unwrap_or_default();
    let parsed = raw
        .split_once(['x', 'X'])
        .and_then(|(w, h)| Some((w.parse::<f32>().ok()?, h.parse::<f32>().ok()?)))
        .filter(|(w, h)| *w >= 640.0 && *h >= 480.0);
    match parsed {
        Some((w, h)) => iced::Size::new(w, h),
        None => iced::Size::new(1280.0, 800.0),
    }
}

/// 铺满当前显示器。用户显式指定了尺寸就不抢。
fn maximize() -> Task<Message> {
    if std::env::var("BTCQ_WINDOW").is_ok() {
        return Task::none();
    }
    // 0.13 没有 Id::MAIN，先拿到最老的那个窗口（就是主窗口）再最大化。
    iced::window::get_oldest().and_then(|id| iced::window::maximize(id, true))
}

fn arg_value(flag: &str) -> Option<String> {
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == flag {
            return args.next();
        }
        if let Some(rest) = a.strip_prefix(&format!("{flag}=")) {
            return Some(rest.to_string());
        }
    }
    None
}

#[cfg(windows)]
fn attach_parent_console() {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Console::{
        AttachConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
    };

    // 命令行模式只复用已有终端，保留调用方设置的文件和管道重定向。
    unsafe {
        if [
            GetStdHandle(STD_OUTPUT_HANDLE),
            GetStdHandle(STD_ERROR_HANDLE),
        ]
        .iter()
        .all(|h| h.is_null() || *h == INVALID_HANDLE_VALUE)
        {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

fn main() -> iced::Result {
    let prepare_data = std::env::args().any(|arg| arg == "--prepare-data");
    let script = arg_value("--run-script");
    let backtest = arg_value("--run-backtest");
    let python = arg_value("--run-python");
    #[cfg(windows)]
    let cli = prepare_data || script.is_some() || backtest.is_some() || python.is_some();
    #[cfg(windows)]
    if cli {
        attach_parent_console();
    }

    // 从安装目录直接启动时也要连接安装时选择的实例。在启动线程前读入。
    if !update_check::upgrade::allow_start() {
        #[cfg(windows)]
        if !cli {
            rfd::MessageDialog::new()
                .set_title("BTCQuant")
                .set_description(
                    "当前安装正在升级，请稍后重试。如升级曾中断，请运行升级备份目录中的恢复程序。",
                )
                .show();
        }
        std::process::exit(2);
    }
    if let Err(error) = service::load_installation() {
        let message = format!("无法读取安装配置，请重新运行 install.ps1：{error}");
        eprintln!("{message}");
        #[cfg(windows)]
        if !cli {
            rfd::MessageDialog::new()
                .set_title("BTCQuant")
                .set_level(rfd::MessageLevel::Error)
                .set_description(message)
                .show();
        }
        std::process::exit(2);
    }
    if update_check::upgrade::is_verifying() && !settings::can_restore_preferences() {
        // A normal launch tolerates malformed preferences. During an upgrade
        // silently replacing them with defaults would look like success.
        std::process::exit(2);
    }
    if prepare_data {
        match data::prepare() {
            Ok(()) => {
                println!("{}", data::root().display());
                std::process::exit(0)
            }
            Err(error) => {
                eprintln!("{error}");
                std::process::exit(1)
            }
        }
    }
    if let Some(path) = script {
        let path = std::path::absolute(path).unwrap_or_else(|e| {
            eprintln!("{e}");
            std::process::exit(2)
        });
        let source = std::fs::read_to_string(&path).unwrap_or_else(|e| {
            eprintln!("{e}");
            std::process::exit(2)
        });
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("创建运行时失败");
        match runtime.block_on(script::execute(path, source)) {
            Ok(output) => {
                print!("{}", output.log);
                std::process::exit(if output.ok { 0 } else { 1 });
            }
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
    }
    // 与界面共用任务入口，方便验证内置 Python、HTTP 数据源和报告解析。
    if let Some(path) = backtest {
        let request = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_else(|| {
                eprintln!("无法读取回测参数 JSON：{path}");
                std::process::exit(2)
            });
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("建运行时失败");
        match runtime.block_on(backtest::execute(request)) {
            Ok(done) => {
                println!("{}", done.folder.join("report.json").display());
                std::process::exit(0);
            }
            Err(error) => {
                eprintln!("{error}");
                std::process::exit(1);
            }
        }
    }
    // 无窗口模式：用**完全相同的**代码路径跑一段 Python。
    // 有了它，"研究中心能不能跑代码"可以自动化验证，不必靠人点按钮。
    if let Some(path) = python {
        let src = std::fs::read_to_string(&path).unwrap_or_else(|e| {
            eprintln!("读不到 {path}：{e}");
            std::process::exit(2);
        });
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("建 tokio 运行时失败");
        let out = rt.block_on(execute_python(src));
        print!("{}", out.stdout);
        std::process::exit(if out.ok { 0 } else { 1 });
    }

    iced::application("BTCQuant", App::update, App::view)
        .window(iced::window::Settings {
            icon: Some(window_chrome::window_icon()),
            ..Default::default()
        })
        .exit_on_close_request(false)
        .decorations(false)
        .theme(App::theme)
        .subscription(App::subscription)
        // 内置中文字体：iced 自带的默认字体没有 CJK 字形，
        // 不加载这个，界面上所有汉字都会变成方框（踩过）。
        .font(include_bytes!("../../../assets/fonts/NotoSansSC-Regular.otf").as_slice())
        .default_font(iced::Font::with_name("Noto Sans SC"))
        .window_size(window_size())
        .antialiasing(true)
        .run_with(App::new)
}

#[cfg(test)]
mod tests {
    use super::*;
    mod market;

    #[test]
    fn returning_to_the_list_keeps_editor_open_when_saving_would_overwrite_external_changes() {
        use iced::widget::text_editor::{Action, Edit};
        let root =
            std::env::temp_dir().join(format!("btcq-return-editor-{:016x}", rand::random::<u64>()));
        let choice = strategy_files::create_blank_into(&root).unwrap();
        let path = choice.path();
        let (mut app, _) = App::new();
        let _ = app.update_inner(Message::Backtest(backtest::Msg::OpenStrategy(choice)));
        let _ = app.update_inner(Message::Script(script::Msg::EditorAction(
            Action::SelectAll,
        )));
        let _ = app.update_inner(Message::Script(script::Msg::EditorAction(Action::Edit(
            Edit::Paste(std::sync::Arc::new("print('edited')".into())),
        ))));
        std::fs::write(&path, "print('external')").unwrap();
        let _ = app.update_inner(Message::Backtest(backtest::Msg::Tab(
            backtest::View::History,
        )));
        assert_eq!(app.backtest.tab, backtest::View::Run);
        assert!(app.script.error.as_deref().unwrap().contains("外部修改"));
        assert_eq!(std::fs::read_to_string(path).unwrap(), "print('external')");
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn stopping_a_list_row_only_cancels_its_matching_local_run() {
        let root =
            std::env::temp_dir().join(format!("btcq-stop-row-{:016x}", rand::random::<u64>()));
        let choice = strategy_files::create_blank_into(&root).unwrap();
        let (mut app, _) = App::new();
        let _ = app.update_inner(Message::Backtest(backtest::Msg::OpenStrategy(choice)));
        let _ = app.update_inner(Message::Script(script::Msg::Run));
        assert!(app.script.running());
        let folder = app.script.run_folder().unwrap().to_path_buf();
        let _ = app.update_inner(Message::Backtest(backtest::Msg::StopReport(
            root.join("another-run"),
        )));
        assert!(app.script.running());
        let _ = app.update_inner(Message::Backtest(backtest::Msg::StopReport(folder.clone())));
        assert!(!app.script.running());
        std::fs::remove_dir_all(root).unwrap();
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn an_editor_shortcut_cannot_start_a_job_behind_a_confirmation_dialog() {
        let root =
            std::env::temp_dir().join(format!("btcq-modal-editor-{:016x}", rand::random::<u64>()));
        let choice = strategy_files::create_blank_into(&root).unwrap();
        let (mut app, _) = App::new();
        let _ = app.update_inner(Message::Backtest(backtest::Msg::OpenStrategy(choice)));
        let _ = app.update_inner(catalog::request_delete(
            "文档",
            "确认测试",
            Message::ToggleVolume,
        ));
        let _ = app.update_inner(Message::Script(script::Msg::Run));
        assert!(!app.script.running());
        assert!(app.delete_prompt.is_some());
    }
    #[test]
    fn running_notice_is_modal_and_dismisses_without_starting_another_job() {
        let (mut app, _) = App::new();
        let _ = app.update_inner(Message::Notice("已有任务正在运行".into()));
        assert!(app.delete_prompt.as_ref().unwrap().notice);
        let before = app.page;
        let _ = app.update_inner(Message::Page(Page::Market));
        assert_eq!(app.page, before);
        let _ = app.update_inner(Message::ConfirmDelete);
        assert!(app.delete_prompt.is_none());
        assert!(!app.script.running());
    }
    #[test]
    fn deletion_requires_confirmation_cancel_and_escape_leave_the_action_unexecuted() {
        let (mut app, _) = App::new();
        let before = app.show_volume;
        // 使用无文件副作用的动作，验证统一确认门禁的执行次数和目标绑定。
        let request = catalog::request_delete("目标文档.ipynb", "确认测试", Message::ToggleVolume);
        let _ = app.update_inner(request.clone());
        assert_eq!(app.show_volume, before);
        let _ = app.update_inner(catalog::request_delete(
            "其他文档.ipynb",
            "另一个请求",
            Message::RunActive,
        ));
        assert_eq!(app.delete_prompt.as_ref().unwrap().name, "目标文档.ipynb");
        let _ = app.update_inner(Message::RunActive);
        let _ = app.update_inner(Message::CancelDelete);
        let _ = app.update_inner(Message::ConfirmDelete);
        assert_eq!(app.show_volume, before);
        let _ = app.update_inner(request.clone());
        let _ = app.update_inner(Message::Escape);
        assert!(app.delete_prompt.is_none());
        assert_eq!(app.show_volume, before);
        let _ = app.update_inner(request);
        let _ = app.update_inner(Message::ConfirmDelete);
        assert_eq!(app.show_volume, !before);
        assert!(app.delete_prompt.is_none());
        let _ = app.update_inner(Message::ConfirmDelete);
        assert_eq!(app.show_volume, !before);
    }

    #[test]
    fn startup_failure_keeps_its_reason_and_retry_recovers_without_reopening() {
        let (mut app, _) = App::new();
        let error = "数据库启动失败，请查看 logs/startup.log".to_string();
        let _ = app.update_inner(Message::ServiceReady(Err(error.clone())));
        assert!(!app.market.service_starting);
        assert!(matches!(&app.load, LoadState::Failed(reason) if reason == &error));
        let _ = app.update_inner(Message::StatusLoaded(Err("connection refused".into())));
        assert_eq!(app.status_line, error);

        let _ = app.update_inner(Message::RetryBars);
        assert!(app.market.service_starting && app.market.service_error.is_none());
        assert!(matches!(app.load, LoadState::Loading));
        // 等待服务时切换标的，就绪后必须请求当前标的。
        app.inst = Inst::new("ETH-USDT");
        let _ = app.update_inner(Message::ServiceReady(Ok(())));
        assert!(!app.market.service_starting && app.market.refresh_loading);
        let response = CandlesResp {
            inst: app.inst.id().into(),
            tf: app.tf.code(),
            bars: vec![test_bar(120)],
            collected: Some(true),
            has_more: Some(false),
            tick_sz: None,
            counterpart_available: None,
        };
        let _ = app.update_inner(Message::BarsLoaded(
            app.market.chart_epoch,
            app.inst.clone(),
            app.tf,
            Ok(response),
        ));
        assert!(matches!(app.load, LoadState::Ready));
        assert_eq!(app.bars.len(), 1);
    }

    #[test]
    fn startup_defers_polling_and_duplicate_retries_until_the_service_is_ready() {
        let (mut app, _) = App::new();
        app.market.ticker_loading = false;
        app.market.status_loading = false;
        app.market.derivs_loading = false;
        let _ = app.update_inner(Message::Tick);
        assert!(
            !app.market.ticker_loading && !app.market.status_loading && !app.market.derivs_loading
        );
        let _ = app.update_inner(Message::RetryBars);
        assert!(app.market.service_starting);
        assert!(
            !app.market.ticker_loading && !app.market.status_loading && !app.market.derivs_loading
        );
        let _ = app.update_inner(Message::ServiceReady(Ok(())));
        assert!(!app.market.service_starting);
        assert!(app.market.ticker_loading && app.market.status_loading);
    }

    #[test]
    fn connection_status_keeps_polling_in_settings_and_simulation_views() {
        for page in [Page::Settings, Page::Paper] {
            let (mut app, _) = App::new();
            app.market.service_starting = false;
            app.paper.service_waiting = false;
            app.market.status_loading = false;
            app.page = page;
            let _ = app.update_inner(Message::Tick);
            assert!(app.market.status_loading);
        }
    }

    #[test]
    fn checking_a_disconnected_service_retries_and_waits_before_loading_simulations() {
        let (mut app, _) = App::new();
        app.market.service_starting = false;
        app.paper.service_waiting = false;
        app.status = None;
        let _ = app.update_inner(Message::Settings(settings::Msg::Check));
        assert!(app.market.service_starting);
        assert!(app.paper.service_waiting);
    }

    #[test]
    fn switching_back_restores_a_fractional_view_and_drops_old_same_period_responses() {
        let (mut app, _) = App::new();
        app.inst = Inst::default();
        app.tf = Timeframe::parse("5D").unwrap();
        app.load = LoadState::Ready;
        app.market.refresh_loading = false;
        app.bars = (0..21)
            .map(|i| Bar::from_dto(&test_bar(i * 432000)))
            .collect();
        app.market.bars_updated = Some(Instant::now());
        app.can_load_more = false;
        app.view.last_plot_width = app.chart_plot_width();
        app.view.fit_short_history(app.bars.len());
        app.view.pan(0.3, app.bars.len());
        app.view.zoom(0.1, 0.5, app.bars.len());
        let saved_view = app.view;
        let old_epoch = app.market.chart_epoch;
        let _ = app.update_inner(Message::Tf(Timeframe::Month));
        let _ = app.update_inner(Message::Tf(Timeframe::parse("5D").unwrap()));
        assert!(matches!(app.load, LoadState::Ready));
        assert_eq!(app.bars.len(), 21);
        assert_eq!(app.view, saved_view);
        assert!(
            !app.can_load_more,
            "revisiting a period must remember the end of history"
        );
        let _ = app.update_inner(Message::BarsLoaded(
            old_epoch,
            app.inst.clone(),
            app.tf,
            Err("old request".into()),
        ));
        assert!(matches!(app.load, LoadState::Ready));
        assert_eq!(app.view, saved_view);
    }

    #[test]
    fn unchanged_tail_preserves_geometry_revision_and_horizontal_view() {
        let (mut app, _) = App::new();
        app.inst = Inst::default();
        app.tf = Timeframe::Month;
        let dto = test_bar(120);
        app.bars = vec![Bar::from_dto(&dto)];
        app.view.fit_short_history(1);
        app.view.pan(0.2, 1);
        let view = app.view;
        let revision = app.chart_revision;
        let response = CandlesResp {
            inst: app.inst.id().into(),
            tf: app.tf.code(),
            bars: vec![dto],
            collected: Some(true),
            has_more: Some(true),
            tick_sz: None,
            counterpart_available: None,
        };
        let _ = app.update_inner(Message::TailLoaded(
            app.market.chart_epoch,
            app.inst.clone(),
            app.tf,
            Ok(response),
        ));
        assert_eq!(app.view, view);
        assert_eq!(app.chart_revision, revision);
    }

    #[test]
    fn refresh_merges_into_cached_history_without_resetting_the_view() {
        let (mut app, _) = App::new();
        app.inst = Inst::default();
        app.tf = Timeframe::Week;
        app.bars = (0..15)
            .map(|i| Bar::from_dto(&test_bar(i * 604800)))
            .collect();
        app.load = LoadState::Ready;
        app.market.using_cached_chart = true;
        app.view.fit_short_history(15);
        app.view.pan(0.35, 15);
        let saved = app.view;
        let response = CandlesResp {
            inst: app.inst.id().into(),
            tf: app.tf.code(),
            bars: vec![test_bar(15 * 604800)],
            collected: Some(true),
            has_more: Some(true),
            tick_sz: None,
            counterpart_available: None,
        };
        let _ = app.update_inner(Message::BarsLoaded(
            app.market.chart_epoch,
            app.inst.clone(),
            app.tf,
            Ok(response),
        ));
        assert_eq!(app.view, saved);
        assert_eq!(app.bars.len(), 16);
    }

    #[test]
    fn vertical_or_newer_drags_do_not_trigger_history_queries() {
        let (mut app, _) = App::new();
        app.bars = vec![Bar::from_dto(&test_bar(0))];
        app.load = LoadState::Ready;
        app.market.refresh_loading = false;
        app.view.fit_short_history(1);
        app.can_load_more = true;
        let _ = app.update_inner(Message::ChartPanXY {
            bars: 0.0,
            vfrac: 0.1,
        });
        assert!(!app.loading_more);
        let _ = app.update_inner(Message::ChartPanXY {
            bars: -0.01,
            vfrac: 0.0,
        });
        assert!(!app.loading_more);
    }

    fn test_bar(ts: i64) -> client::BarDto {
        client::BarDto {
            ts,
            o: "1.25".into(),
            h: "1.5".into(),
            l: "1".into(),
            c: "1.25".into(),
            v: "1".into(),
            closed: true,
        }
    }

    #[test]
    fn timeframe_wheel_keeps_changes_pending_until_confirmed_and_escape_discards_them() {
        let (mut app, _) = App::new();
        app.page = Page::Market;
        app.tf = Timeframe::M1;
        let initial = app.tf;
        let _ = app.update_inner(Message::OpenTimeframe);
        assert!(app.timeframe_open);
        let _ = app.update_inner(Message::ArrowKey(1));
        assert_eq!(app.timeframe_picker.selected(), Timeframe::Minutes(5));
        assert_eq!(app.tf, initial);
        let _ = app.update_inner(Message::Escape);
        assert!(!app.timeframe_open && app.tf == initial);
        let _ = app.update_inner(Message::OpenTimeframe);
        assert_eq!(app.timeframe_picker.selected(), initial);
        let _ = app.update_inner(Message::TimeframeStep(i32::MAX));
        let _ = app.update_inner(Message::Symbol(symbol::Msg::Submit));
        assert!(!app.timeframe_open && app.tf == Timeframe::Year);
        assert!(matches!(app.load, LoadState::Loading));
    }

    #[test]
    fn switching_instruments_ignores_old_quote_derivatives_and_pagination_failures() {
        let (mut app, _) = App::new();
        app.inst = Inst::new("ETH-USDT-SWAP");
        app.ticker = None;
        app.derivs = None;
        app.loading_more = true;
        app.market.ticker_loading = true;
        app.market.derivs_loading = true;
        app.status_line = "current".into();
        let old = Inst::new("BTC-USDT-SWAP");
        let quote = TickerDto {
            inst: old.id().into(),
            last: Some("90000".into()),
            ..Default::default()
        };
        let _ = app.update_inner(Message::TickerLoaded(
            app.market.instrument_epoch,
            old.clone(),
            Ok(quote),
        ));
        let _ = app.update_inner(Message::TickerLoaded(
            app.market.instrument_epoch,
            old.clone(),
            Err("old quote error".into()),
        ));
        let derivs = serde_json::from_value(serde_json::json!({
            "inst": old.id(), "funding_rate":"0.1", "recent":[],
        }))
        .unwrap();
        let _ = app.update_inner(Message::DerivsLoaded(
            app.market.instrument_epoch,
            old.clone(),
            Ok(derivs),
        ));
        let _ = app.update_inner(Message::MoreBars(
            app.market.chart_epoch,
            old,
            app.tf,
            Err("old history error".into()),
        ));
        assert!(app.ticker.is_none() && app.derivs.is_none());
        assert!(app.loading_more && app.market.ticker_loading && app.market.derivs_loading);
        assert_eq!(app.status_line, "current");
    }

    #[test]
    fn short_temporary_pages_keep_history_available_and_use_product_precision() {
        let (mut app, _) = App::new();
        app.inst = Inst::new("DOGE-USDT");
        let resp = CandlesResp {
            inst: app.inst.id().into(),
            tf: app.tf.code(),
            bars: vec![test_bar(120), test_bar(180)],
            collected: Some(false),
            has_more: Some(true),
            tick_sz: Some("0.00001".into()),
            counterpart_available: Some(true),
        };
        let _ = app.update_inner(Message::BarsLoaded(
            app.market.chart_epoch,
            app.inst.clone(),
            app.tf,
            Ok(resp),
        ));
        assert!(app.can_load_more, "根数小于 BTC 首屏请求量不代表没有历史");
        assert_eq!(app.collected, Some(false));
        assert_eq!(app.tick, 0.00001);
        app.selection = Some((120, 180));
        let _ = app.update_inner(Message::Tf(Timeframe::parse("7m").unwrap()));
        assert!(app.selection.is_none(), "旧周期的研究选区必须清除");
    }

    #[test]
    fn missing_counterpart_does_not_replace_a_working_chart() {
        let (mut app, _) = App::new();
        app.inst = Inst::new("XAU-USDT-SWAP");
        app.counterpart_available = Some(false);
        app.bars = vec![Bar::from_dto(&test_bar(120))];
        let _ = app.update_inner(Message::SetKind(false));
        assert_eq!(app.inst.id(), "XAU-USDT-SWAP");
        assert_eq!(app.bars.len(), 1);
    }

    #[test]
    fn streaming_history_stays_bounded_and_retains_the_view_anchor() {
        let (mut app, _) = App::new();
        app.inst = Inst::default();
        app.tf = Timeframe::M1;
        app.bars = (0..MAX_BARS)
            .map(|i| Bar::from_dto(&test_bar(i as i64 * 60)))
            .collect();
        app.view.anchor = Some(200);
        let _ = app.update_inner(Message::Live(
            app.market.instrument_epoch,
            app.inst.clone(),
            LiveEvent::Bar(test_bar(MAX_BARS as i64 * 60)),
        ));
        assert_eq!(app.bars.len(), MAX_BARS);
        assert_eq!(app.bars.first().unwrap().ts, 60);
        assert_eq!(app.view.anchor, Some(199));
    }

    #[test]
    fn pending_search_cannot_pick_previous_hits_or_accept_an_older_identical_query() {
        let (mut app, _) = App::new();
        app.inst = Inst::default();
        let _ = app.update_symbol(symbol::Msg::Open);
        let hit: client::SymbolDto = serde_json::from_value(serde_json::json!({
            "inst_id":"ETH-USDT", "inst_type":"SPOT", "base_ccy":"ETH", "quote_ccy":"USDT",
        }))
        .unwrap();
        app.symbol.hits = vec![hit.clone()];
        app.symbol.load = LoadState::Ready;
        let _ = app.update_symbol(symbol::Msg::Query("ETH".into()));
        let old_request = app.symbol.request;
        let _ = app.update_symbol(symbol::Msg::Submit);
        assert_eq!(app.inst, Inst::default());
        assert!(app.symbol.open && app.symbol.hits.is_empty());
        let _ = app.update_symbol(symbol::Msg::Query("BTC".into()));
        let _ = app.update_symbol(symbol::Msg::Query("ETH".into()));
        let _ = app.update_symbol(symbol::Msg::Loaded(
            old_request,
            "ETH".into(),
            Ok(vec![hit]),
        ));
        assert!(matches!(app.symbol.load, LoadState::Loading));
        assert!(app.symbol.hits.is_empty());
    }

    #[test]
    fn closing_settings_returns_to_the_page_that_opened_it() {
        let (mut app, _) = App::new();
        app.page = Page::Research;
        let _ = app.update_inner(Message::Page(Page::Settings));
        let _ = app.update_inner(Message::Page(Page::Settings));
        let _ = app.update_settings(settings::Msg::Section(settings::Section::Workspace));
        assert_eq!(app.settings_return_page, Page::Research);
        assert_eq!(app.workspace_page(), Page::Research);
        let _ = app.update_inner(Message::Escape);
        assert_eq!(app.page, Page::Research);
        assert_eq!(app.settings_section, settings::Section::Workspace);
    }

    #[test]
    fn closing_settings_preserves_the_backtest_editor_or_result_page() {
        for tab in [backtest::View::Run, backtest::View::Result] {
            let (mut app, _) = App::new();
            app.page = Page::Backtest;
            app.backtest.tab = tab;
            let _ = app.update_inner(Message::Page(Page::Settings));
            let _ = app.update_settings(settings::Msg::Close);
            assert_eq!(app.page, Page::Backtest);
            assert_eq!(app.backtest.tab, tab);
        }
    }

    #[test]
    fn list_sort_preferences_capture_each_catalog_and_can_be_disabled() {
        let (mut app, _) = App::new();
        app.preferences.remember_sort = true;
        app.jupyter.sort.select(catalog::SortBy::Name);
        app.backtest.sort.select(catalog::SortBy::Status);
        app.paper.sort.select(catalog::SortBy::Time);
        let saved = current_settings(&app);
        let restored: settings::Settings =
            serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();
        assert_eq!(restored.list_sorts.research, app.jupyter.sort);
        assert_eq!(restored.list_sorts.backtest, app.backtest.sort);
        assert_eq!(restored.list_sorts.paper, app.paper.sort);
        app.preferences.remember_sort = false;
        assert_eq!(
            current_settings(&app).list_sorts,
            settings::ListSorts::default()
        );
    }

    #[test]
    fn workspace_lookup_ignores_a_stray_build_runtime() {
        let root = std::env::temp_dir().join(format!("btcq-root-{:016x}", rand::random::<u64>()));
        let build = root.join("target/release");
        std::fs::create_dir_all(build.join("runtime/workspace")).unwrap();
        std::fs::create_dir_all(root.join("crates/desktop")).unwrap();
        std::fs::create_dir_all(root.join("runtime/python312")).unwrap();
        std::fs::write(root.join("Cargo.toml"), "[workspace]").unwrap();
        std::fs::write(root.join("runtime/python312/python.exe"), "").unwrap();
        assert_eq!(
            locate_workspace(&build.join("BTCQuant.exe"), Some(&build)),
            Some(root.clone())
        );
        // 安装版无需 Cargo.toml，也能从内置解释器定位。
        std::fs::remove_file(root.join("Cargo.toml")).unwrap();
        assert_eq!(
            locate_workspace(&build.join("BTCQuant.exe"), None),
            Some(root)
        );
    }

    #[test]
    fn higher_periods_do_not_mix_in_minute_broadcasts_and_tail_updates_are_idempotent() {
        let (mut app, _) = App::new();
        app.inst = Inst::default();
        let tf = Timeframe::parse("7m").unwrap();
        app.tf = tf;
        let start = 1_700_000_000i64.div_euclid(420) * 420;
        let make = |ts, vol: &str| client::BarDto {
            ts,
            o: "100".into(),
            h: "102".into(),
            l: "99".into(),
            c: "101".into(),
            v: vol.into(),
            closed: false,
        };
        app.bars = vec![Bar::from_dto(&make(start, "7"))];
        let _ = app.update_inner(Message::Live(
            app.market.instrument_epoch,
            Inst::default(),
            LiveEvent::Bar(make(start + 60, "999")),
        ));
        assert_eq!(app.bars.len(), 1);
        assert_eq!(app.bars[0].vol, 7.0);
        let response = CandlesResp {
            inst: Inst::default().id().into(),
            tf: "7m".into(),
            bars: vec![make(start, "8"), make(start + 420, "2")],
            collected: Some(true),
            has_more: Some(true),
            tick_sz: None,
            counterpart_available: None,
        };
        for _ in 0..2 {
            let _ = app.update_inner(Message::TailLoaded(
                app.market.chart_epoch,
                Inst::default(),
                tf,
                Ok(response.clone()),
            ));
        }
        assert_eq!(app.bars.len(), 2);
        assert_eq!(app.bars[0].vol, 8.0);
        assert_eq!(app.bars[1].ts - app.bars[0].ts, 420);
        assert!(app.bars.iter().all(|b| b.ts.rem_euclid(tf.seconds()) == 0));
    }

    #[test]
    fn old_timeframe_responses_cannot_replace_the_current_chart() {
        let (mut app, _) = App::new();
        app.inst = Inst::default();
        app.tf = Timeframe::parse("7m").unwrap();
        app.load = LoadState::Loading;
        let _ = app.update_inner(Message::BarsLoaded(
            app.market.chart_epoch,
            Inst::default(),
            Timeframe::M1,
            Err("old failure".into()),
        ));
        assert!(matches!(app.load, LoadState::Loading));
        // 换过标的之后，旧标的的响应也不能落到新图上
        let _ = app.update_inner(Message::BarsLoaded(
            app.market.chart_epoch,
            Inst::new("BTC-USDT"),
            app.tf,
            Err("old product".into()),
        ));
        assert!(matches!(app.load, LoadState::Loading));
    }

    #[test]
    fn stale_symbol_search_results_are_dropped() {
        let (mut app, _) = App::new();
        let _ = app.update_symbol(symbol::Msg::Open);
        let _ = app.update_symbol(symbol::Msg::Query("ETH".into()));
        // 打字太快时，"BTC" 那次请求的响应可能后到：必须按查询串丢弃
        let hits = vec![client::SymbolDto {
            inst_id: "BTC-USDT".into(),
            inst_type: "SPOT".into(),
            base_ccy: "BTC".into(),
            quote_ccy: "USDT".into(),
            state: "live".into(),
            tick_sz: None,
            ct_val: None,
            collected: Some(true),
        }];
        let _ = app.update_symbol(symbol::Msg::Loaded(
            app.symbol.request,
            "BTC".into(),
            Ok(hits.clone()),
        ));
        assert!(app.symbol.hits.is_empty(), "过期结果不该覆盖当前列表");

        let eth = vec![client::SymbolDto {
            inst_id: "ETH-USDT".into(),
            inst_type: "SPOT".into(),
            base_ccy: "ETH".into(),
            quote_ccy: "USDT".into(),
            state: "live".into(),
            tick_sz: None,
            ct_val: None,
            collected: Some(false),
        }];
        let _ = app.update_symbol(symbol::Msg::Loaded(
            app.symbol.request,
            "ETH".into(),
            Ok(eth),
        ));
        assert_eq!(app.symbol.hits.len(), 1);
        assert_eq!(app.symbol.hits[0].inst_id, "ETH-USDT");
    }

    #[test]
    fn enter_while_the_panel_is_closed_does_not_switch_instruments() {
        let (mut app, _) = App::new();
        app.inst = Inst::default();
        // 面板关着，但上一次搜索的结果还在内存里：全局回车绑定
        // 不能拿它去换图
        app.symbol.hits = vec![client::SymbolDto {
            inst_id: "XAUT-USDT-SWAP".into(),
            inst_type: "SWAP".into(),
            base_ccy: "XAUT".into(),
            quote_ccy: "USDT".into(),
            state: "live".into(),
            tick_sz: None,
            ct_val: Some("0.01".into()),
            collected: Some(false),
        }];
        app.symbol.cursor = 0;
        app.symbol.open = false;
        let _ = app.update_inner(Message::Symbol(symbol::Msg::Submit));
        assert_eq!(app.inst, Inst::default());
    }

    #[test]
    fn picking_a_symbol_switches_the_instrument_and_closes_the_panel() {
        let (mut app, _) = App::new();
        app.inst = Inst::default();
        let _ = app.update_symbol(symbol::Msg::Open);
        app.symbol.hits = vec![client::SymbolDto {
            inst_id: "XAUT-USDT".into(),
            inst_type: "SPOT".into(),
            base_ccy: "XAUT".into(),
            quote_ccy: "USDT".into(),
            state: "live".into(),
            tick_sz: None,
            ct_val: None,
            collected: Some(false),
        }];
        app.symbol.query = String::new();
        app.symbol.load = LoadState::Ready;
        let _ = app.update_symbol(symbol::Msg::Pick(0));
        assert_eq!(app.inst.id(), "XAUT-USDT");
        assert!(!app.symbol.open);
        // 切换后不该还留着上一个标的的衍生数据
        assert!(app.derivs.is_none());
    }

    #[test]
    fn history_ready_refreshes_the_initial_chart_only_once() {
        let (mut app, _) = App::new();
        let mut status: StatusDto = serde_json::from_value(serde_json::json!({
            "server":{"ok":true,"uptime_secs":1,"now":0},"db":{"ok":true,"latency_ms":0},
            "okx":{"ws_connected":true,"last_tick_age_secs":0,"bars_written":0,"last_write_age_secs":0},
            "live_clients":1,"instruments":[],
        })).unwrap();
        status
            .history
            .insert(app.inst.id().to_string(), "preparing".into());
        let _ = app.update_inner(Message::StatusLoaded(Ok(status.clone())));
        let before = app.market.chart_epoch;
        status
            .history
            .insert(app.inst.id().to_string(), "ready".into());
        let _ = app.update_inner(Message::StatusLoaded(Ok(status.clone())));
        let _ = app.update_inner(Message::StatusLoaded(Ok(status)));
        assert_eq!(app.market.chart_epoch, before + 1);
    }

    #[test]
    fn service_recovery_retries_a_failed_chart_once() {
        let (mut app, _) = App::new();
        app.status = None;
        app.load = LoadState::Failed("offline".into());
        let status:StatusDto=serde_json::from_value(serde_json::json!({
            "server":{"ok":true,"uptime_secs":1,"now":0},"db":{"ok":true,"latency_ms":0},
            "okx":{"ws_connected":true,"last_tick_age_secs":0,"bars_written":0,"last_write_age_secs":0},
            "live_clients":1,"instruments":[],
        })).unwrap();
        let _ = app.update_inner(Message::StatusLoaded(Ok(status.clone())));
        assert!(matches!(app.load, LoadState::Loading));
        app.load = LoadState::Failed("query failed".into());
        let _ = app.update_inner(Message::StatusLoaded(Ok(status)));
        assert!(
            matches!(app.load, LoadState::Failed(_)),
            "同一次在线状态不反复自动重试"
        );
    }

    #[test]
    fn settings_connection_check_reports_each_disconnected_link_and_finishes_on_failure() {
        let (mut app, _) = App::new();
        app.ws_online = true;
        let healthy: StatusDto = serde_json::from_value(serde_json::json!({
            "server":{"ok":true,"uptime_secs":1,"now":0},"db":{"ok":true,"latency_ms":0},
            "okx":{"ws_connected":true,"last_tick_age_secs":0,"bars_written":0,"last_write_age_secs":0},
            "live_clients":1,"instruments":[],
        })).unwrap();
        for (db, okx, age, desktop, expected) in [
            (true, true, Some(0), true, "连接检查通过。"),
            (
                false,
                true,
                Some(0),
                true,
                "本地服务或数据库异常，请查看系统日志。",
            ),
            (
                true,
                false,
                Some(0),
                true,
                "本地服务正常，OKX 行情尚未连接。",
            ),
            (
                true,
                true,
                Some(31),
                true,
                "本地服务正常，OKX 行情暂未更新。",
            ),
            (true, true, None, true, "本地服务正常，OKX 行情暂未更新。"),
            (
                true,
                true,
                Some(0),
                false,
                "本地服务正常，桌面行情推送尚未连接。",
            ),
        ] {
            let mut status = healthy.clone();
            status.db.ok = db;
            status.okx.ws_connected = okx;
            status.okx.last_tick_age_secs = age;
            app.ws_online = desktop;
            app.settings_notice = Some("正在检查本地服务…".into());
            let _ = app.update_inner(Message::StatusLoaded(Ok(status)));
            assert_eq!(app.settings_notice.as_deref(), Some(expected));
            assert!(!app.market.status_loading);
        }
        app.settings_notice = Some("正在检查本地服务…".into());
        let _ = app.update_inner(Message::StatusLoaded(Err("offline".into())));
        assert_eq!(
            app.settings_notice.as_deref(),
            Some("本地服务连接失败，可重试或查看系统日志。")
        );
        assert!(app.status.is_none());
        app.settings_notice = Some("正在检查本地服务…".into());
        let _ = app.update_inner(Message::ServiceReady(Err("start failed".into())));
        assert_eq!(
            app.settings_notice.as_deref(),
            Some("本地服务启动失败，请查看系统日志后重试。")
        );
        assert!(!app.market.service_starting);
    }

    #[test]
    fn selection_snippet_carries_inst_tf_and_iso_range() {
        let sel = model::Selection {
            inst: "BTC-USDT-SWAP".into(),
            tf: "15m".into(),
            from: 1_700_000_000,
            to: 1_700_003_600,
        };
        let s = sel.python_snippet();
        assert!(s.contains("INST = \"BTC-USDT-SWAP\""), "{s}");
        assert!(s.contains("TF   = \"15m\""), "{s}");
        assert!(s.contains("START = \"2023-11-14T22:13:20Z\""), "{s}");
        assert!(s.contains("END   = \"2023-11-14T23:13:20Z\""), "{s}");
        assert_eq!(sel.bars(900), 4, "一小时 15m = 4 根");
    }

    #[test]
    fn selection_bars_never_goes_negative() {
        let sel = model::Selection {
            inst: "X".into(),
            tf: "1m".into(),
            from: 100,
            to: 50,
        };
        assert_eq!(sel.bars(60), 0);
        assert_eq!(sel.bars(0), 0, "周期非法时不能除零");
    }

    #[test]
    fn timeframe_seconds_match_codes() {
        assert_eq!(Timeframe::M1.seconds(), 60);
        assert_eq!(Timeframe::M30.seconds(), 1_800);
        assert_eq!(Timeframe::D1.seconds(), 86_400);
    }
}

#[cfg(test)]
mod overlay_tests {
    use super::*;

    #[test]
    fn parses_signal_and_trade_lines() {
        let out = "\
SIGNAL 1700000000 42000.5 up golden-cross
SIGNAL 1700003600 41800.0 down
TRADE 1700000000 42000.5 long entry
TRADE 1700003600 41800.0 long exit -30.5
随便一行日志 123
";
        let (s, t) = parse_overlays(out);
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].price, 42000.5);
        assert!(s[0].up);
        assert_eq!(s[0].label, "golden-cross");
        assert!(!s[1].up);
        assert_eq!(t.len(), 2);
        assert!(t[0].long && t[0].entry);
        assert!(!t[1].entry);
        assert!((t[1].pnl + 30.5).abs() < 1e-9, "亏损要保留负号");
    }

    #[test]
    fn ignores_malformed_lines() {
        let (s, t) = parse_overlays("SIGNAL 不是数字 1 up\nTRADE 1\n");
        assert!(s.is_empty() && t.is_empty());
    }
}
