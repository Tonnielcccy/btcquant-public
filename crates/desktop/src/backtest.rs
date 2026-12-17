//! 回测工作台：运行、结果与独立回测记录目录。
use crate::script::ExecutionInfo;
use crate::{motion, theme as th, Message};
use iced::widget::{canvas, row, scrollable, text};
use iced::{Element, Length, Task};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
#[path = "backtest_catalog.rs"]
mod catalog_view;
#[path = "result_chart.rs"]
mod result_chart;
#[path = "result_data.rs"]
mod result_data;
#[path = "result_detail.rs"]
mod result_detail;
#[path = "result_view.rs"]
mod result_view;
#[path = "backtest_review.rs"]
mod review;
use result_data::{Analysis, Daily, Details, TradeFilter};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ResultPage {
    #[default]
    Overview,
    Trades,
    Daily,
    Logs,
    Performance,
    Review,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChartRange {
    Week,
    Month,
    #[default]
    All,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChartMode {
    #[default]
    Returns,
    Equity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Run,
    Result,
    History,
}
#[derive(Debug, Clone, PartialEq)]
pub struct ReportChoice {
    pub folder: PathBuf,
    pub origin: Option<PathBuf>,
    label: String,
    pub created_at: i64,
    pub inst: String,
    pub timeframe: String,
    pub total_return: Option<f64>,
    pub max_drawdown: Option<f64>,
    pub sharpe: Option<f64>,
    pub status: String,
}
#[derive(Debug, Clone)]
pub enum Msg {
    ReviewLoaded(u64, Result<Arc<review::ReviewData>, String>),
    ReviewSelect(usize),
    ReviewMove(i32),
    ReviewCenter,
    ReviewPan(f32),
    ReviewZoom(f32, f32, f32),
    SelectRows(crate::catalog::Select),
    DeleteMany(Vec<DeleteTarget>, crate::deletion::Mode),
    Deleted(crate::deletion::Outcome),
    Sort(crate::catalog::SortBy),
    OpenStrategy(crate::strategy_files::Choice),
    OpenReportEditor(ReportChoice),
    AttachFolder(PathBuf),
    DeleteSource(crate::strategy_files::Choice),
    DeleteReport(PathBuf),
    OpenLog(PathBuf),
    StopReport(PathBuf),
    HistoryScroll(iced::widget::scrollable::AbsoluteOffset),
    StopRequested(PathBuf, Result<(), String>),
    Tab(View),
    LoadFolder(PathBuf),
    Refresh,
    History(u64, Result<Vec<ReportChoice>, String>),
    Select(ReportChoice),
    Loaded(u64, Result<Arc<Completed>, String>),
    FillsPage(usize),
    OpenReport,
    OpenRoot,
    Search(String),
    ToggleWarnings,
    ResultPage(ResultPage),
    TradeFilter(TradeFilter),
    Details(u64, Result<Arc<Details>, String>),
    DailyLoaded(u64, i32, Result<Arc<Vec<Daily>>, String>),
    DailyPage(usize),
    ChartRange(ChartRange),
    ChartMode(ChartMode),
    ToggleExcess,
    ChartHover,
}
#[derive(Debug, Clone)]
pub enum DeleteTarget {
    Source(crate::strategy_files::Choice),
    Report(PathBuf),
}
pub struct State {
    pub(crate) deleting: bool,
    pub tab: View,
    pub result: Option<Arc<Completed>>,
    pub error: Option<String>,
    choices: Vec<ReportChoice>,
    selected: Option<ReportChoice>,
    generation: u64,
    history_generation: u64,
    loading: bool,
    history_loading: bool,
    pending: Option<View>,
    fill_page: usize,
    pub page_size: usize,
    search: String,
    warnings_open: bool,
    result_page: ResultPage,
    details: Option<Arc<Details>>,
    details_loading: bool,
    trade_filter: TradeFilter,
    daily_page: usize,
    chart_range: ChartRange,
    chart_mode: ChartMode,
    show_excess: bool,
    display_tz: i32,
    daily_cache: std::collections::BTreeMap<i32, Arc<Vec<Daily>>>,
    daily_jobs: std::collections::BTreeSet<i32>,
    deleted: Vec<crate::deletion::Entry>,
    pub(crate) sort: crate::catalog::Sort,
    selection: crate::catalog::Selection,
    review: Option<Arc<review::ReviewData>>,
    review_loading: bool,
    review_selected: Option<usize>,
    review_view: crate::chart::view::ViewState,
    stopping: std::collections::BTreeSet<PathBuf>,
    history_scroll: iced::widget::scrollable::AbsoluteOffset,
}
impl Default for State {
    fn default() -> Self {
        Self {
            deleting: false,
            tab: View::History,
            result: None,
            error: None,
            choices: Vec::new(),
            selected: None,
            generation: 0,
            history_generation: 0,
            loading: false,
            history_loading: false,
            pending: None,
            fill_page: 0,
            page_size: 20,
            search: String::new(),
            warnings_open: false,
            result_page: ResultPage::Overview,
            details: None,
            details_loading: false,
            trade_filter: TradeFilter::All,
            daily_page: 0,
            chart_range: ChartRange::All,
            chart_mode: ChartMode::Returns,
            show_excess: false,
            display_tz: crate::fmt::BEIJING_OFFSET,
            daily_cache: Default::default(),
            daily_jobs: Default::default(),
            deleted: vec![],
            sort: Default::default(),
            selection: Default::default(),
            review: None,
            review_loading: false,
            review_selected: None,
            review_view: Default::default(),
            stopping: Default::default(),
            history_scroll: Default::default(),
        }
    }
}
impl State {
    pub(crate) fn forget_deleted_outputs(&mut self, targets: &[PathBuf]) {
        if self.result.as_ref().is_some_and(|done| {
            !done.folder.try_exists().unwrap_or(true)
                || targets
                    .iter()
                    .any(|p| crate::paper_store::same_path(p, &done.folder))
        }) {
            self.new_file();
            self.tab = View::History;
        }
    }
    pub fn heading(&self, script: &crate::script::State) -> (&'static str, String) {
        let title = match self.tab {
            View::History => "历史回测",
            View::Run => "策略工作区",
            View::Result => "回测详情",
        };
        let mut running = self
            .choices
            .iter()
            .filter(|c| c.status == "running")
            .count();
        if script.running()
            && !self
                .choices
                .iter()
                .any(|c| c.status == "running" && script.run_folder() == Some(c.folder.as_path()))
        {
            running += 1;
        }
        let summary = if running > 0 {
            format!("{} 条回测记录 · {running} 个运行中", self.choices.len())
        } else {
            format!("{} 条回测记录", self.choices.len())
        };
        (title, summary)
    }
    pub fn has_running_history(&self) -> bool {
        !self.history_loading && self.choices.iter().any(|c| c.status == "running")
    }
    pub fn new_file(&mut self) {
        self.review = None;
        self.review_loading = false;
        self.review_selected = None;
        self.review_view = Default::default();
        self.daily_cache.clear();
        self.daily_jobs.clear();
        self.generation += 1;
        self.pending = None;
        self.loading = false;
        self.result = None;
        self.selected = None;
        self.error = None;
        self.fill_page = 0;
        self.details = None;
        self.details_loading = false;
        self.switch(View::History);
    }
    pub fn set_timezone(&mut self, tz: i32) -> Task<Message> {
        self.display_tz = tz;
        self.daily_page = 0;
        self.load_daily_if_needed()
    }

    fn load_daily_if_needed(&mut self) -> Task<Message> {
        let tz = self.display_tz;
        if self.result_page != ResultPage::Daily
            || crate::fmt::us_timezone(tz).is_none()
            || self.daily_cache.contains_key(&tz)
            || self.daily_jobs.contains(&tz)
            || self.loading
        {
            return Task::none();
        }
        let Some(done) = self.result.as_ref().filter(|r| r.report.is_some()).cloned() else {
            return Task::none();
        };
        self.daily_jobs.insert(tz);
        let generation = self.generation;
        Task::perform(result_data::load_daily(done, tz), move |r| {
            Message::Backtest(Msg::DailyLoaded(generation, tz, r))
        })
    }
    fn switch(&mut self, view: View) {
        self.tab = view;
    }
    pub fn update(&mut self, msg: Msg) -> Task<Message> {
        match msg {
            Msg::ReviewLoaded(id, result) if id == self.generation => {
                self.review_loading = false;
                match result {
                    Ok(data) => {
                        self.review_view.count = 120;
                        self.review_view.fit_short_history(data.slot_count());
                        self.review = Some(data);
                        self.center_review();
                    }
                    Err(e) => self.error = Some(format!("复盘读取失败：{e}")),
                }
            }
            Msg::ReviewSelect(i) => {
                self.review_selected = Some(i);
                self.trade_filter = TradeFilter::All;
                self.fill_page = i / self.page_size.max(1);
                self.result_page = ResultPage::Review;
                self.center_review();
                return self.load_review();
            }
            Msg::ReviewMove(delta) => {
                if let Some(data) = &self.review {
                    if !data.markers.is_empty() {
                        self.review_selected = Some(
                            (self.review_selected.unwrap_or(0) as i64 + delta as i64)
                                .clamp(0, data.markers.len() as i64 - 1)
                                as usize,
                        );
                        self.center_review();
                        self.trade_filter = TradeFilter::All;
                        self.fill_page = self.review_selected.unwrap_or(0) / self.page_size.max(1);
                    }
                }
            }
            Msg::ReviewCenter => self.center_review(),
            Msg::ReviewPan(bars) => {
                if let Some(data) = &self.review {
                    self.review_view.pan(bars, data.slot_count());
                }
            }
            Msg::ReviewZoom(delta, at, width) => {
                if let Some(data) = &self.review {
                    self.review_view.last_plot_width = width.max(1.0);
                    self.review_view.zoom(delta, at, data.slot_count());
                }
            }
            Msg::SelectRows(action) => self.selection.update(action),
            Msg::Sort(by) => self.sort.select(by),
            Msg::OpenStrategy(_) | Msg::OpenReportEditor(_) => {}
            Msg::AttachFolder(folder) => {
                let task = self.update(Msg::LoadFolder(folder));
                self.pending = None;
                return task;
            }
            Msg::DeleteSource(choice) => {
                return self.update(Msg::DeleteMany(
                    vec![DeleteTarget::Source(choice)],
                    crate::deletion::Mode::Recycle,
                ))
            }
            Msg::DeleteReport(folder) => {
                return self.update(Msg::DeleteMany(
                    vec![DeleteTarget::Report(folder)],
                    crate::deletion::Mode::Recycle,
                ))
            }
            Msg::DeleteMany(targets, mode) => {
                if self.deleting {
                    return Task::none();
                }
                let plans = match targets
                    .iter()
                    .map(|target| self.deletion_plan(target))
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
                        "backtests",
                        plans,
                        vec![
                            crate::data::root().join("backtests"),
                            crate::data::simulations(),
                            crate::data::root().join("paper"),
                            crate::settings::Settings::load()
                                .directory(crate::settings::SaveDirectory::BacktestPy),
                        ],
                        mode,
                    ),
                    |result| Message::Backtest(Msg::Deleted(result)),
                );
            }
            Msg::Deleted(result) => {
                self.deleting = false;
                self.forget_deleted_outputs(&[]);
                match result {
                    Ok((entry, keys)) => {
                        self.choices.retain(|c| {
                            !entry
                                .targets
                                .iter()
                                .any(|p| crate::paper_store::same_path(p, &c.folder))
                        });
                        if self.result.as_ref().is_some_and(|r| {
                            entry
                                .targets
                                .iter()
                                .any(|p| crate::paper_store::same_path(p, &r.folder))
                        }) {
                            self.result = None;
                            self.selected = None;
                            self.pending = None;
                            self.generation += 1;
                            self.loading = false;
                        }
                        for key in keys {
                            self.selection.remove(key);
                        }
                        self.deleted.push(entry);
                        self.error = None;
                        self.switch(View::History);
                    }
                    Err(error) => self.error = Some(error),
                }
                return self.update(Msg::Refresh);
            }

            Msg::OpenLog(folder) => {
                if !folder.is_dir() {
                    self.error = Some("该回测记录已删除，请刷新列表".into());
                } else if let Err(e) = open_directory(&folder) {
                    self.error = Some(e);
                }
            }
            Msg::Tab(view) => {
                self.pending = None;
                if view == View::Result && self.result.is_none() {
                    if let Some(choice) = self
                        .selected
                        .clone()
                        .or_else(|| self.choices.first().cloned())
                    {
                        return self.update(Msg::Select(choice));
                    }
                }
                self.switch(view);
                if view == View::History {
                    return Task::batch([
                        self.update(Msg::Refresh),
                        iced::widget::scrollable::scroll_to(
                            iced::widget::scrollable::Id::new("btcq-history-list"),
                            self.history_scroll,
                        ),
                    ]);
                }
            }
            Msg::HistoryScroll(offset) => self.history_scroll = offset,
            Msg::StopReport(folder) => {
                if !self.stopping.insert(folder.clone()) {
                    return Task::none();
                }
                let target = folder.clone();
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || crate::script::request_stop(&target))
                            .await
                            .map_err(|e| e.to_string())?
                    },
                    move |result| Message::Backtest(Msg::StopRequested(folder.clone(), result)),
                );
            }
            Msg::StopRequested(folder, result) => {
                if let Err(error) = result {
                    self.stopping.remove(&folder);
                    self.error = Some(format!("停止回测失败：{error}"));
                }
                return self.update(Msg::Refresh);
            }
            Msg::LoadFolder(folder) => {
                let choice = empty_choice(folder);
                return self.update(Msg::Select(choice));
            }
            Msg::Refresh => {
                self.deleted = crate::deletion::entries("backtests");
                self.history_generation += 1;
                let id = self.history_generation;
                self.history_loading = true;
                return Task::perform(
                    async {
                        tokio::task::spawn_blocking(|| report_history(&history_root()?))
                            .await
                            .map_err(|e| e.to_string())?
                    },
                    move |r| Message::Backtest(Msg::History(id, r)),
                );
            }
            Msg::History(id, result) if id == self.history_generation => {
                self.history_loading = false;
                match result {
                    Ok(choices) => {
                        self.choices = choices;
                        self.stopping.retain(|folder| {
                            self.choices
                                .iter()
                                .any(|c| &c.folder == folder && c.status == "running")
                        });
                        if let Some(selected) = &self.selected {
                            if let Some(choice) =
                                self.choices.iter().find(|c| c.folder == selected.folder)
                            {
                                self.selected = Some(choice.clone());
                            }
                        }
                    }
                    Err(e) => self.error = Some(e),
                }
            }
            Msg::Select(choice) => {
                self.review = None;
                self.review_loading = false;
                self.review_selected = None;
                self.review_view = Default::default();
                self.daily_cache.clear();
                self.daily_jobs.clear();
                self.selected = Some(choice.clone());
                self.pending = Some(View::Result);
                self.loading = true;
                self.error = None;
                self.fill_page = 0;
                self.warnings_open = false;
                self.details_loading = false;
                self.generation += 1;
                let id = self.generation;
                return Task::perform(load_report(choice.folder), move |r| {
                    Message::Backtest(Msg::Loaded(id, r))
                });
            }
            Msg::Loaded(id, result) if id == self.generation => {
                self.loading = false;
                match result {
                    Ok(done) => {
                        let choice = choice_from_completed(&done);
                        self.choices.retain(|c| c.folder != choice.folder);
                        self.choices.push(choice.clone());
                        self.choices.sort_by(|a, b| b.created_at.cmp(&a.created_at));
                        self.selected = Some(choice);
                        self.details = done.details.clone();
                        self.result_page = ResultPage::Overview;
                        self.trade_filter = TradeFilter::All;
                        self.daily_page = 0;
                        self.result = Some(done);
                        if let Some(view) = self.pending.take() {
                            self.switch(view);
                        }
                        return reset_result_scroll();
                    }
                    Err(e) => {
                        self.error = Some(e);
                        self.pending = None;
                    }
                }
            }
            Msg::FillsPage(page) => {
                if let Some(details) = &self.details {
                    self.fill_page = page.min(
                        details.len(self.trade_filter).saturating_sub(1) / self.page_size.max(1),
                    );
                }
                return reset_result_scroll();
            }
            Msg::ResultPage(page) => {
                self.result_page = page;
                if page == ResultPage::Review {
                    return self.load_review();
                }
                if page == ResultPage::Trades && self.details.is_none() && !self.details_loading {
                    if let Some(done) = &self.result {
                        if done.report.is_some() {
                            self.details_loading = true;
                            let id = self.generation;
                            let folder = done.folder.clone();
                            return Task::batch([
                                Task::perform(result_data::load_details(folder), move |r| {
                                    Message::Backtest(Msg::Details(id, r))
                                }),
                                reset_result_scroll(),
                            ]);
                        }
                    }
                }
                return Task::batch([self.load_daily_if_needed(), reset_result_scroll()]);
            }
            Msg::Details(id, result) if id == self.generation => {
                self.details_loading = false;
                match result {
                    Ok(details) => self.details = Some(details),
                    Err(error) => self.error = Some(error),
                }
            }
            Msg::DailyLoaded(id, tz, result) if id == self.generation => {
                self.daily_jobs.remove(&tz);
                match result {
                    Ok(days) => {
                        self.daily_cache.insert(tz, days);
                    }
                    Err(error) => self.error = Some(format!("每日汇总读取失败：{error}")),
                }
            }
            Msg::TradeFilter(filter) => {
                self.trade_filter = filter;
                self.fill_page = 0;
                return reset_result_scroll();
            }
            Msg::DailyPage(page) => {
                self.daily_page = page;
                return reset_result_scroll();
            }
            Msg::ChartRange(range) => self.chart_range = range,
            Msg::ChartMode(mode) => self.chart_mode = mode,
            Msg::ToggleExcess => self.show_excess = !self.show_excess,
            Msg::Search(s) => {
                self.search = s;
                self.selection.update(crate::catalog::Select::Clear);
            }
            Msg::ToggleWarnings => self.warnings_open = !self.warnings_open,
            Msg::OpenReport => {
                if let Some(done) = &self.result {
                    if let Err(e) = open_directory(&done.folder) {
                        self.error = Some(e);
                    }
                }
            }
            Msg::OpenRoot => {
                if let Ok(root) = history_root() {
                    if let Err(e) = open_directory(&root) {
                        self.error = Some(e);
                    }
                }
            }
            _ => {}
        }
        Task::none()
    }
}
fn reset_result_scroll() -> Task<Message> {
    scrollable::scroll_to(
        scrollable::Id::new("btcq-result-content"),
        scrollable::AbsoluteOffset { x: 0.0, y: 0.0 },
    )
}
fn history_root() -> Result<PathBuf, String> {
    Ok(crate::data::root().join("backtests"))
}
fn open_directory(path: &Path) -> Result<(), String> {
    crate::script::open_directory(path)
}

fn empty_choice(folder: PathBuf) -> ReportChoice {
    let origin = std::fs::read(folder.join("run.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v["origin"].as_str().map(PathBuf::from));
    ReportChoice {
        folder,
        origin,
        label: "执行结果".into(),
        created_at: 0,
        inst: String::new(),
        timeframe: String::new(),
        total_return: None,
        max_drawdown: None,
        sharpe: None,
        status: "completed".into(),
    }
}
#[derive(Deserialize)]
struct SummaryHeader {
    config: SummaryConfig,
    metrics: SummaryMetrics,
    #[serde(default)]
    source_bytes: Option<u64>,
}
#[derive(Deserialize)]
struct SummaryConfig {
    inst: String,
    timeframe: String,
    #[serde(default)]
    strategy: Option<String>,
    #[serde(default)]
    fast: Option<u64>,
    #[serde(default)]
    slow: Option<u64>,
}
#[derive(Deserialize)]
struct SummaryMetrics {
    total_return: Option<f64>,
    max_drawdown: Option<f64>,
    sharpe: Option<f64>,
}
fn short_name(strategy: Option<&str>, inst: &str, fast: Option<u64>, slow: Option<u64>) -> String {
    strategy
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| match (fast, slow) {
            (Some(f), Some(s)) => format!("双均线 {f}/{s}"),
            _ => format!("{inst} 策略"),
        })
}
fn modified_time(path: &Path) -> i64 {
    std::fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
fn choice_for_folder(folder: PathBuf) -> Option<ReportChoice> {
    let execution = ExecutionInfo::load(&folder);
    let report_path = folder.join("report.json");
    if !report_path.is_file() && execution.is_none() {
        return None;
    }
    let mut choice = empty_choice(folder.clone());
    choice.created_at = execution
        .as_ref()
        .map(|e| e.finished_at.unwrap_or(e.started_at))
        .unwrap_or_else(|| modified_time(&report_path));
    if let Some(info) = &execution {
        choice.label = info.script_name.clone();
        choice.status = info.status.clone();
    }
    let valid = execution.as_ref().map_or(true, |e| e.status == "completed");
    if report_path.is_file() && valid {
        let bytes = std::fs::metadata(&report_path)
            .map(|m| m.len())
            .unwrap_or(0);
        let cached = std::fs::read(folder.join("summary.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<SummaryHeader>(&b).ok())
            .filter(|h| h.source_bytes == Some(bytes));
        let header = cached.or_else(|| {
            std::fs::File::open(report_path).ok().and_then(|f| {
                serde_json::from_reader::<_, SummaryHeader>(std::io::BufReader::new(f)).ok()
            })
        });
        if let Some(header) = header {
            choice.label = short_name(
                header.config.strategy.as_deref(),
                &header.config.inst,
                header.config.fast,
                header.config.slow,
            );
            choice.inst = header.config.inst;
            choice.timeframe = header.config.timeframe;
            choice.total_return = header.metrics.total_return;
            choice.max_drawdown = header.metrics.max_drawdown;
            choice.sharpe = header.metrics.sharpe;
        } else {
            choice.status = "invalid_report".into();
        }
    }
    Some(choice)
}
fn report_history(root: &Path) -> Result<Vec<ReportChoice>, String> {
    if !root.is_dir() {
        return Ok(Vec::new());
    }
    let mut choices = Vec::new();
    for item in std::fs::read_dir(root).map_err(|e| e.to_string())? {
        let item = item.map_err(|e| e.to_string())?;
        if !item.file_type().map_err(|e| e.to_string())?.is_dir() {
            continue;
        }
        if let Some(choice) = choice_for_folder(item.path()) {
            choices.push(choice);
        }
    }
    choices.sort_by(|a, b| {
        b.created_at
            .cmp(&a.created_at)
            .then_with(|| b.folder.cmp(&a.folder))
    });
    Ok(choices)
}
fn choice_from_completed(done: &Completed) -> ReportChoice {
    let mut choice = empty_choice(done.folder.clone());
    if let Some(e) = &done.execution {
        choice.label = e.script_name.clone();
        choice.created_at = e.finished_at.unwrap_or(e.started_at);
        choice.status = e.status.clone();
    } else {
        choice.created_at = modified_time(&done.folder.join("report.json"));
    }
    if let Some(r) = &done.report {
        choice.label = short_name(
            r.config.strategy.as_deref(),
            &r.config.inst,
            r.config.fast,
            r.config.slow,
        );
        choice.inst = r.config.inst.clone();
        choice.timeframe = r.config.timeframe.clone();
        choice.total_return = Some(r.metrics.total_return);
        choice.max_drawdown = Some(r.metrics.max_drawdown);
        choice.sharpe = Some(r.metrics.sharpe);
    }
    if done.report_error.is_some() {
        choice.status = "invalid_report".into();
    }
    choice
}
async fn load_report(folder: PathBuf) -> Result<Arc<Completed>, String> {
    tokio::task::spawn_blocking(move || {
        let started = Instant::now();
        let execution = ExecutionInfo::load(&folder);
        let report_path = folder.join("report.json");
        let mut report = None;
        let mut report_error = None;
        let mut source_bytes = 0;
        let mut loaded_bytes = 0;
        let mut details = None;
        if report_path.exists() && execution.as_ref().map_or(true, |e| e.status == "completed") {
            let parsed = result_data::read_report(&folder);
            match parsed {
                Ok((mut r, full, loaded)) if r.schema_version == 1 && !r.equity.is_empty() => {
                    source_bytes = full;
                    loaded_bytes = loaded;
                    r.prepare();
                    if !r.preview {
                        details = Some(Arc::new(Details::new(
                            std::mem::take(&mut r.fills),
                            std::mem::take(&mut r.rejections),
                            0.0,
                        )));
                    }
                    report = Some(r);
                }
                Ok(_) => report_error = Some("报告版本不兼容或没有净值点".into()),
                Err(e) => report_error = Some(format!("报告读取失败：{e}")),
            }
        }
        if execution.is_none() && report.is_none() && report_error.is_none() {
            return Err("找不到本次执行结果".into());
        }
        let curve = report
            .as_ref()
            .map(|r| {
                if r.preview {
                    r.equity.clone()
                } else {
                    sample_curve(&r.equity, 350)
                }
            })
            .unwrap_or_default();
        let stdout = crate::script::read_log(&folder.join("stdout.log"));
        let stderr = crate::script::read_log(&folder.join("stderr.log"));
        let performance = std::fs::read(folder.join("performance.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or(serde_json::Value::Null);
        Ok(Arc::new(Completed {
            report,
            folder,
            curve,
            execution,
            stdout,
            stderr,
            report_error,
            details,
            parse_ms: started.elapsed().as_secs_f64() * 1000.0,
            source_bytes,
            loaded_bytes,
            performance,
        }))
    })
    .await
    .map_err(|e| e.to_string())?
}

fn compact(value: &str) -> String {
    value
        .parse::<f64>()
        .map(|v| format!("{v:.4}"))
        .unwrap_or_else(|_| value.into())
}
fn trim_decimal(value: &str) -> String {
    if value.contains('.') {
        value.trim_end_matches('0').trim_end_matches('.').into()
    } else {
        value.into()
    }
}
fn scrollbar() -> scrollable::Scrollbar {
    scrollable::Scrollbar::default()
        .width(5)
        .scroller_width(5)
        .margin(2)
}
fn report_time(ts: i64, tz: i32) -> String {
    crate::fmt::time(ts, tz, crate::fmt::TimeStyle::Full)
        .chars()
        .take(16)
        .collect()
}

fn fill_row(values: [&str; 7], color: iced::Color, width: f32) -> Element<'static, Message> {
    let widths = [136.0, 36.0, 78.0, 68.0, 66.0, 72.0, 80.0];
    let scale = ((width - 48.0) / widths.iter().sum::<f32>()).max(1.0);
    let mut cells = row![].spacing(8);
    for (value, width) in values.into_iter().zip(widths) {
        cells = cells.push(
            text(value.to_owned())
                .size(11)
                .color(color)
                .width(Length::Fixed(width * scale)),
        );
    }
    cells.into()
}

#[derive(Debug)]
pub struct Completed {
    pub report: Option<Report>,
    pub folder: PathBuf,
    curve: Vec<Equity>,
    execution: Option<ExecutionInfo>,
    stdout: String,
    stderr: String,
    report_error: Option<String>,
    details: Option<Arc<Details>>,
    parse_ms: f64,
    source_bytes: u64,
    loaded_bytes: u64,
    performance: serde_json::Value,
}

#[derive(Debug, Deserialize)]
pub struct Report {
    pub schema_version: u32,
    pub config: Config,
    pub metrics: Metrics,
    pub data: DataInfo,
    pub warnings: Vec<String>,
    pub equity: Vec<Equity>,
    pub fills: Vec<FillDto>,
    pub rejections: Vec<Rejection>,
    #[serde(default)]
    pub analysis: Analysis,
    #[serde(default)]
    pub preview: bool,
    #[serde(default)]
    pub source_bytes: Option<u64>,
}

#[derive(Debug, Deserialize)]
pub struct Config {
    pub inst: String,
    pub timeframe: String,
    pub start: String,
    pub end: String,
    #[serde(default)]
    pub strategy: Option<String>,
    #[serde(default)]
    pub fast: Option<u64>,
    #[serde(default)]
    pub slow: Option<u64>,
    #[serde(flatten)]
    pub extra: std::collections::BTreeMap<String, serde_json::Value>,
}
#[derive(Debug, Deserialize)]
pub struct Metrics {
    pub initial_cash: f64,
    pub final_equity: f64,
    pub total_return: f64,
    pub max_drawdown: f64,
    pub sharpe: f64,
    pub fees: f64,
    pub funding: f64,
    pub win_rate: f64,
    #[serde(flatten)]
    pub extra: std::collections::BTreeMap<String, serde_json::Value>,
}
#[derive(Debug, Deserialize)]
pub struct DataInfo {
    pub bars: usize,
    pub first_ts: i64,
    pub last_ts: i64,
    pub skipped: usize,
    pub funding_records: usize,
    pub tier_records: usize,
}
#[derive(Debug, Default, Clone, Deserialize)]
pub struct Equity {
    pub ts: i64,
    #[serde(deserialize_with = "decimal_float")]
    pub equity: f64,
    pub drawdown: f64,
    #[serde(default, deserialize_with = "result_data::optional_decimal")]
    pub price: Option<f64>,
    #[serde(default, deserialize_with = "result_data::optional_decimal")]
    pub cash: Option<f64>,
    #[serde(default, deserialize_with = "result_data::optional_decimal")]
    pub position: Option<f64>,
}
#[derive(Debug, Deserialize)]
pub struct FillDto {
    pub ts: i64,
    pub side: String,
    pub price: String,
    pub size: String,
    pub fee: String,
    pub realized_pnl: String,
    pub tag: String,
}
#[derive(Debug, Deserialize)]
pub struct Rejection {
    pub reason: String,
    #[serde(default)]
    pub coid: String,
}

fn decimal_float<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<f64, D::Error> {
    let value = String::deserialize(deserializer)?;
    let number: f64 = value.parse().map_err(serde::de::Error::custom)?;
    if !number.is_finite() {
        return Err(serde::de::Error::custom("报告净值不是有限数字"));
    }
    Ok(number)
}

pub async fn execute(request: serde_json::Value) -> Result<Arc<Completed>, String> {
    let root = crate::workspace_root().ok_or("无法定位工作目录")?;
    let python =
        crate::python_path().ok_or("内置 Python 未安装，请先运行 env\\install-runtime.ps1")?;
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let folder = history_root()?.join(format!("{}-{nonce}", std::process::id()));
    std::fs::create_dir_all(&folder).map_err(|e| format!("创建报告目录失败：{e}"))?;
    let config = folder.join("request.json");
    std::fs::write(
        &config,
        serde_json::to_vec_pretty(&request).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let mut cmd = tokio::process::Command::new(python);
    cmd.arg(root.join("python/scripts/desktop_backtest.py"))
        .arg("--config")
        .arg(&config)
        .arg("--output")
        .arg(&folder)
        .current_dir(&root)
        .env("PYTHONPATH", root.join("python"))
        .env("PYTHONUTF8", "1")
        .env("PYTHONNOUSERSITE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .env("BTCQUANT_API", crate::base())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    let output = tokio::time::timeout(Duration::from_secs(600), cmd.output())
        .await
        .map_err(|_| {
            let error = "回测超过 10 分钟，任务已终止；请缩短区间后重试";
            crate::script::append_runtime(&folder, "ERROR", error);
            error.to_string()
        })?
        .map_err(|e| {
            let error = format!("启动回测 Python 失败：{e}");
            crate::script::append_runtime(&folder, "ERROR", &error);
            error
        })?;
    crate::script::append_runtime(
        &folder,
        if output.status.success() {
            "INFO"
        } else {
            "ERROR"
        },
        &format!("任务退出码 {:?}", output.status.code()),
    );
    if !output.status.success() {
        return Err(format!(
            "{}\n任务目录：{}",
            String::from_utf8_lossy(&output.stderr),
            folder.display()
        ));
    }
    load_report(folder).await
}

/// 每个桶保留净值/回撤的极值与首尾，长回测的图形仍保留尖峰。
fn sample_curve(points: &[Equity], buckets: usize) -> Vec<Equity> {
    if points.len() <= buckets.max(1) * 4 {
        return points.to_vec();
    }
    let chunk = points.len().div_ceil(buckets.max(1));
    let mut out = Vec::new();
    for group in points.chunks(chunk) {
        let min = group
            .iter()
            .enumerate()
            .min_by(|a, b| a.1.equity.total_cmp(&b.1.equity))
            .unwrap()
            .0;
        let max = group
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.equity.total_cmp(&b.1.equity))
            .unwrap()
            .0;
        let dd = group
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.drawdown.total_cmp(&b.1.drawdown))
            .unwrap()
            .0;
        let mut indices = vec![0, min, max, dd, group.len() - 1];
        indices.sort_unstable();
        indices.dedup();
        out.extend(indices.into_iter().map(|i| group[i].clone()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn completed_history_reopens_an_editable_strategy_and_can_start_a_fresh_run() {
        let root =
            std::env::temp_dir().join(format!("btcq-history-rerun-{:016x}", rand::random::<u64>()));
        let source = crate::strategy_files::create_blank_into(&root.join("library")).unwrap();
        let old = root.join("old-report");
        std::fs::create_dir_all(&old).unwrap();
        let execution = r#"{"script_name":"strategy.py","started_at":1,"finished_at":2,"duration_secs":1,"status":"completed","exit_code":0}"#;
        std::fs::write(old.join("execution.json"), execution).unwrap();
        let report = ReportChoice {
            folder: old.clone(),
            origin: Some(source.manifest.origin.clone()),
            label: "已完成策略".into(),
            created_at: 1,
            inst: "BTC-USDT".into(),
            timeframe: "1m".into(),
            total_return: Some(0.1),
            max_drawdown: Some(0.02),
            sharpe: None,
            status: "completed".into(),
        };
        let (mut app, _) = crate::App::new();
        let _ = app
            .script
            .update(crate::script::Msg::Imported(Ok(source.clone())));
        let _ = app.update_inner(Message::Backtest(Msg::OpenReportEditor(report)));
        assert_eq!(app.backtest.tab, View::Run);
        assert_eq!(app.script.path, source.path());
        assert!(app.script.ready());
        assert_eq!(app.script.report_folder(), Some(old.as_path()));
        let _ = app.update_inner(Message::Script(crate::script::Msg::Run));
        assert!(app.script.running());
        let fresh = app.script.run_folder().unwrap().to_path_buf();
        assert_ne!(fresh, old);
        assert_eq!(
            std::fs::read_to_string(old.join("execution.json")).unwrap(),
            execution
        );
        drop(app);
        std::fs::remove_dir_all(&fresh).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
    }
    #[test]
    fn returning_from_editor_preserves_search_sort_and_list_position() {
        let mut state = State::default();
        let _ = state.update(Msg::Search("均线".into()));
        let _ = state.update(Msg::Sort(crate::catalog::SortBy::Name));
        let _ = state.update(Msg::HistoryScroll(
            iced::widget::scrollable::AbsoluteOffset { x: 0.0, y: 680.0 },
        ));
        let sort = state.sort;
        let _ = state.update(Msg::Tab(View::Run));
        let _ = state.update(Msg::Tab(View::History));
        assert_eq!(state.search, "均线");
        assert_eq!(state.sort, sort);
        assert_eq!(state.history_scroll.y, 680.0);
    }
    #[test]
    fn mixed_batch_with_a_running_report_is_rejected_before_any_file_moves() {
        let base = std::env::temp_dir().join(format!(
            "btcq-protected-batch-{:016x}",
            rand::random::<u64>()
        ));
        let done = base.join("done");
        let running = base.join("running");
        std::fs::create_dir_all(&done).unwrap();
        std::fs::create_dir_all(&running).unwrap();
        std::fs::write(done.join("stdout.log"), "preserve").unwrap();
        let info: ExecutionInfo = serde_json::from_str(r#"{"script_name":"run.py","started_at":1,"finished_at":null,"duration_secs":0,"status":"running","exit_code":null}"#).unwrap();
        let _live = crate::script::lifecycle::Guard::start(&running, &info).unwrap();
        let mut state = State::default();
        let _ = state.update(Msg::DeleteMany(
            vec![
                DeleteTarget::Report(done.clone()),
                DeleteTarget::Report(running),
            ],
            crate::deletion::Mode::Permanent,
        ));
        assert!(state.error.as_deref().unwrap().contains("停止"));
        assert!(done.join("stdout.log").exists() && state.deleted.is_empty());
        drop(_live);
        assert!(base
            .canonicalize()
            .unwrap()
            .starts_with(std::env::temp_dir().canonicalize().unwrap()));
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn curve_sampling_keeps_extremes_endpoints_and_time_order() {
        let mut points: Vec<_> = (0..10000)
            .map(|i| Equity {
                ts: i,
                equity: 100.0,
                drawdown: 0.0,
                ..Default::default()
            })
            .collect();
        points[3333].equity = 10.0;
        points[4444].equity = 200.0;
        points[5555].drawdown = 0.9;
        let sampled = sample_curve(&points, 100);
        assert_eq!(sampled.first().unwrap().ts, 0);
        assert_eq!(sampled.last().unwrap().ts, 9999);
        assert!(sampled.iter().any(|p| p.equity == 10.0));
        assert!(sampled.iter().any(|p| p.equity == 200.0));
        assert!(sampled.iter().any(|p| p.drawdown == 0.9));
        assert!(sampled.windows(2).all(|w| w[0].ts < w[1].ts));
        assert!(sampled.len() <= 500);
    }

    #[test]
    fn rejects_nonfinite_equity_in_report() {
        assert!(serde_json::from_str::<Equity>(r#"{"ts":1,"equity":"NaN","drawdown":0}"#).is_err());
    }
    #[test]
    fn opening_a_new_strategy_keeps_the_list_and_invalidates_pending_details() {
        let mut state = State::default();
        assert_eq!(state.tab, View::History);
        let _ = state.update(Msg::LoadFolder(PathBuf::from("old-report")));
        let old_generation = state.generation;
        assert!(state.loading);
        state.new_file();
        let _ = state.update(Msg::Loaded(old_generation, Err("old response".into())));
        assert_eq!(state.tab, View::History);
        assert!(
            state.pending.is_none()
                && state.result.is_none()
                && !state.loading
                && state.error.is_none()
        );
    }

    #[test]
    fn custom_strategy_report_does_not_require_ma_parameters() {
        let config: Config = serde_json::from_str(r#"{"inst":"BTC-USDT","timeframe":"1m","start":"2026-01-01","end":"2026-01-02","strategy":"MyStrategy"}"#).unwrap();
        assert_eq!(config.strategy.as_deref(), Some("MyStrategy"));
    }

    #[tokio::test]
    async fn successful_plain_script_is_a_result_and_switches_only_after_loading() {
        let root = std::env::temp_dir().join(format!("btcq-result-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("execution.json"),r#"{"script_name":"plain.py","started_at":1,"finished_at":2,"duration_secs":1,"status":"completed","exit_code":0}"#).unwrap();
        std::fs::write(root.join("stdout.log"), "执行完成").unwrap();
        let mut state = State::default();
        let _ = state.update(Msg::LoadFolder(root.clone()));
        assert_eq!(state.tab, View::History);
        assert!(state.loading);
        let id = state.generation;
        let result = load_report(root).await.unwrap();
        assert!(result.report.is_none());
        assert_eq!(result.stdout, "执行完成");
        let _ = state.update(Msg::Loaded(id, Ok(result)));
        assert_eq!(state.tab, View::Result);
        assert!(state.result.is_some());
        assert_eq!(state.choices.len(), 1);
        assert_eq!(state.choices[0].total_return, None);
    }

    #[test]
    fn history_reads_real_summaries_without_exposing_folder_ids() {
        let root =
            std::env::temp_dir().join(format!("btcq-history-{:016x}", rand::random::<u64>()));
        let folder = root.join("py-long-internal-identifier");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("report.json"),r#"{"config":{"inst":"BTC-USDT","timeframe":"5m","strategy":"趋势策略"},"metrics":{"total_return":0.12,"max_drawdown":0.03,"sharpe":1.5}}"#).unwrap();
        let choices = report_history(&root).unwrap();
        assert_eq!(choices[0].label, "趋势策略");
        assert_eq!(choices[0].total_return, Some(0.12));
        assert_eq!(choices[0].max_drawdown, Some(0.03));
        assert_eq!(choices[0].sharpe, Some(1.5));
        std::fs::write(folder.join("execution.json"),r#"{"script_name":"failed.py","started_at":1,"finished_at":2,"duration_secs":1,"status":"failed","exit_code":1}"#).unwrap();
        let choices = report_history(&root).unwrap();
        assert_eq!(choices[0].status, "failed");
        assert_eq!(choices[0].total_return, None);
    }

    #[test]
    fn history_refresh_preserves_selection_and_ignores_old_requests() {
        let mut state = State::default();
        let mut choice = empty_choice(PathBuf::from("report-a"));
        choice.label = "A".into();
        state.selected = Some(choice.clone());
        state.loading = true;
        state.generation = 3;
        state.history_generation = 3;
        let _ = state.update(Msg::History(2, Ok(vec![])));
        assert!(state
            .selected
            .as_ref()
            .is_some_and(|c| c.folder == choice.folder));
        let renamed = ReportChoice {
            label: "更新名称".into(),
            ..choice.clone()
        };
        let _ = state.update(Msg::History(3, Ok(vec![renamed.clone()])));
        assert_eq!(state.selected, Some(renamed));
        assert_eq!(state.generation, 3);
        let _ = state.update(Msg::Select(empty_choice(PathBuf::from("report-b"))));
        let _ = state.update(Msg::Loaded(3, Err("旧请求失败".into())));
        assert!(state.error.is_none() && state.loading);
    }
}

impl State {
    fn deletion_plan(&self, target: &DeleteTarget) -> Result<crate::deletion::Plan, String> {
        match target {
            DeleteTarget::Source(choice) => {
                if !choice.folder.is_dir() {
                    return Err("策略入口已变化，请刷新后重新选择".into());
                }
                let sources: Vec<_> =
                    crate::strategy_files::library(&crate::strategy_files::library_root()?)?
                        .into_iter()
                        .filter(|c| {
                            crate::paper_store::same_path(
                                &c.manifest.origin,
                                &choice.manifest.origin,
                            )
                        })
                        .collect();
                let mut plan = crate::deletion::source_plan(
                    choice,
                    &sources,
                    &[
                        crate::data::root().join("backtests"),
                        crate::data::simulations(),
                    ],
                )?;
                plan.selected_keys
                    .push(crate::catalog::key(1, &choice.folder));
                Ok(plan)
            }
            DeleteTarget::Report(folder) => {
                if ExecutionInfo::load(folder).is_some_and(|e| e.status == "running") {
                    return Err("请先停止所选回测，再删除".into());
                }
                let label = self
                    .choices
                    .iter()
                    .find(|c| &c.folder == folder)
                    .map(|c| c.label.clone())
                    .unwrap_or_else(|| "回测记录".into());
                Ok(crate::deletion::Plan {
                    label,
                    targets: vec![folder.clone()],
                    selected_keys: vec![crate::catalog::key(2, folder)],
                    ..Default::default()
                })
            }
        }
    }
}
