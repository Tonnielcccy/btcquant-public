//! 界面配置记忆。
//!
//! 桌面软件的"手感"很大程度来自"上次什么样，这次还什么样"：周期、指标开关、
//! 成交量高度、缩放、导航折叠、时区都不该每次重开都回到默认值。
//!
//! 存成 JSON 放在 `BTCqdata/settings/view.json`：出问题可以直接删掉这个文件回到默认，
//! 不需要重装或者翻注册表。

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::model::{Inst, Timeframe};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub last_page: String,
    pub list_density: crate::catalog::Density,
    pub remember_sort: bool,
    pub list_sorts: ListSorts,
    pub output: crate::script::OutputPreferences,
    /// 上一次看的标的（instId）。空串表示"老版本配置"，由 `kind` 推。
    pub inst: String,
    /// 兼容字段：老版本只存 spot/swap，且品种写死是 BTC。
    pub kind: String,
    pub tf: String,
    pub show_volume: bool,
    pub indicators: crate::chart::indicators::Selection,
    pub chart: crate::chart::Appearance,
    pub vol_ratio: f32,
    pub count: usize,
    pub price_zoom: f32,
    pub price_shift: f32,
    pub nav_collapsed: bool,
    pub tz: i32,
    pub editor_font_size: u16,
    pub autosave_secs: u64,
    pub script_timeout_secs: u64,
    pub fills_page_size: usize,
    pub reduced_motion: bool,
    pub oi_unit: String,
    pub startup_page: String,
    pub theme: String,
    pub notebook_dir: Option<PathBuf>,
    pub backtest_py_dir: Option<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            last_page: "行情".into(),
            list_density: crate::catalog::Density::default(),
            remember_sort: true,
            list_sorts: ListSorts::default(),
            output: crate::script::OutputPreferences::default(),
            inst: String::new(),
            kind: "swap".into(),
            tf: "1m".into(),
            show_volume: true,
            indicators: crate::chart::indicators::Selection::default(),
            chart: crate::chart::Appearance::default(),
            vol_ratio: 0.22,
            count: 240,
            price_zoom: 1.0,
            price_shift: 0.0,
            nav_collapsed: false,
            tz: crate::fmt::BEIJING_OFFSET,
            editor_font_size: 13,
            autosave_secs: 15,
            script_timeout_secs: 600,
            fills_page_size: 20,
            reduced_motion: false,
            oi_unit: "USDT".into(),
            startup_page: "行情".into(),
            theme: "dark".into(),
            notebook_dir: None,
            backtest_py_dir: None,
        }
    }
}

impl Settings {
    pub fn directory(&self, directory: SaveDirectory) -> PathBuf {
        let configured = match directory {
            SaveDirectory::Notebook => &self.notebook_dir,
            SaveDirectory::BacktestPy => &self.backtest_py_dir,
        };
        configured
            .clone()
            .unwrap_or_else(|| crate::data::root().join(directory.default_relative()))
    }

    /// 上次看的标的。
    ///
    /// 三种来源按优先级：配置里的 instId → 老版本的 kind（BTC 现货/永续）
    /// → 默认。任何一个坏掉都不该让程序打不开，最多回到 BTC。
    pub fn inst(&self) -> Inst {
        Inst::parse(&self.inst)
            .unwrap_or_else(|| Inst::default().with_kind(self.kind.as_str() != "spot"))
    }

    pub fn tf(&self) -> Timeframe {
        Timeframe::parse(&self.tf).unwrap_or(Timeframe::M1)
    }

    /// 读配置。文件不存在 / 解析失败都退回默认值——
    /// 配置坏了不能变成"程序打不开"。
    pub fn load() -> Self {
        let Ok(text) = std::fs::read_to_string(path()) else {
            return Self::default();
        };
        match serde_json::from_str::<Self>(&text) {
            Ok(s) => s.sanitized(),
            Err(e) => {
                crate::log_line(&format!("配置文件解析失败，用默认值: {e}"));
                Self::default()
            }
        }
    }

    /// 夹住明显不合理的值（手改文件、旧版本遗留）。
    fn sanitized(mut self) -> Self {
        self.indicators.params = self.indicators.params.sanitized();
        // inst 是后加的字段：老配置没有它（空串）就走 kind 推导；
        // 手改坏了就清空，同样退回默认，不能让"配置打不开程序"
        if !self.inst.is_empty() && Inst::parse(&self.inst).is_none() {
            self.inst.clear();
        }
        if !["spot", "swap"].contains(&self.kind.as_str()) {
            self.kind = "swap".into();
        }
        self.vol_ratio = self.vol_ratio.clamp(0.05, 0.5);
        self.count = self.count.clamp(2, 2000);
        self.price_zoom = self.price_zoom.clamp(0.05, 20.0);
        self.price_shift = self.price_shift.clamp(-2.0, 2.0);
        self.editor_font_size = self.editor_font_size.clamp(11, 22);
        self.autosave_secs = self.autosave_secs.clamp(5, 120);
        self.script_timeout_secs = self.script_timeout_secs.clamp(60, 7200);
        if ![20, 50, 100].contains(&self.fills_page_size) {
            self.fills_page_size = 20;
        }
        // 持仓量单位：`BTC` 是老写法，现在标的可以是任意币，改成"币"
        if self.oi_unit == "BTC" {
            self.oi_unit = "币".into();
        }
        if !["USDT", "币", "张"].contains(&self.oi_unit.as_str()) {
            self.oi_unit = "USDT".into();
        }
        if self.startup_page == "运行" {
            self.startup_page = "模拟".into();
        }
        if self.last_page == "运行" {
            self.last_page = "模拟".into();
        }
        if !["行情", "研究", "回测", "模拟", "上次工作页面"].contains(&self.startup_page.as_str())
        {
            self.startup_page = "行情".into();
        }
        if !["行情", "研究", "回测", "模拟"].contains(&self.last_page.as_str()) {
            self.last_page = "行情".into();
        }
        self.output = self.output.sanitized();
        self.tz = match crate::fmt::DisplayZone::from_code(self.tz) {
            Some(
                crate::fmt::DisplayZone::Pacific
                | crate::fmt::DisplayZone::Eastern
                | crate::fmt::DisplayZone::Central
                | crate::fmt::DisplayZone::Mountain,
            ) => crate::fmt::DisplayZone::Pacific.code(),
            _ => crate::fmt::BEIJING_OFFSET,
        };
        if !["dark", "light"].contains(&self.theme.as_str()) {
            self.theme = "dark".into();
        }
        for directory in [&mut self.notebook_dir, &mut self.backtest_py_dir] {
            if directory.as_ref().is_some_and(|p| !p.is_absolute()) {
                *directory = None;
            }
        }
        self
    }

    pub fn save(&self) {
        let p = path();
        if let Some(dir) = p.parent() {
            if std::fs::create_dir_all(dir).is_err() {
                return;
            }
        }
        match serde_json::to_string_pretty(self) {
            Ok(text) => {
                // 先写临时文件再改名：中途崩溃不会留下半个 JSON
                let tmp = p.with_extension("json.tmp");
                if std::fs::write(&tmp, text).is_ok() {
                    let _ = std::fs::rename(&tmp, &p);
                }
            }
            Err(e) => crate::log_line(&format!("配置序列化失败: {e}")),
        }
    }

    /// 用来避免每次 Tick 都写盘。
    pub fn fingerprint(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    pub fn initial_page(&self) -> crate::model::Page {
        use crate::model::Page;
        let page = if self.startup_page == "上次工作页面" {
            &self.last_page
        } else {
            &self.startup_page
        };
        match page.as_str() {
            "研究" => Page::Research,
            "回测" => Page::Backtest,
            "模拟" | "运行" => Page::Paper,
            _ => Page::Market,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ListSorts {
    pub research: crate::catalog::Sort,
    pub backtest: crate::catalog::Sort,
    pub paper: crate::catalog::Sort,
}

#[path = "settings_backup.rs"]
mod backup;

pub(crate) fn can_restore_preferences() -> bool {
    match std::fs::read(path()) {
        Ok(raw) => serde_json::from_slice::<Settings>(&raw).is_ok(),
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

fn path() -> PathBuf {
    std::env::var_os("BTCQ_VIEW_CONFIG")
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::data::root().join("settings/view.json"))
}

#[path = "settings_view.rs"]
mod view;
pub(crate) use view::{group, setting};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Section {
    #[default]
    General,
    Accounts,
    Chart,
    History,
    Workspace,
    Storage,
    System,
    About,
}

impl Section {
    pub const ALL: [Self; 8] = [
        Self::General,
        Self::Accounts,
        Self::Chart,
        Self::History,
        Self::Workspace,
        Self::Storage,
        Self::System,
        Self::About,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::General => "通用",
            Self::Chart => "行情图表",
            Self::History => "数据管理",
            Self::Accounts => "账户管理",
            Self::Workspace => "研究与运行",
            Self::Storage => "存储与备份",
            Self::System => "连接与诊断",
            Self::About => "关于",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveDirectory {
    Notebook,
    BacktestPy,
}

#[derive(Debug, Clone, Copy)]
pub enum RecordDirectory {
    Data,
    Strategies,
    Backtests,
    System,
}

impl RecordDirectory {
    fn path(self) -> PathBuf {
        match self {
            Self::Data => crate::data::root(),
            Self::Strategies => crate::data::simulations(),
            Self::Backtests => crate::data::root().join("backtests"),
            Self::System => crate::data::root().join("logs/system"),
        }
    }
}

impl SaveDirectory {
    fn default_relative(self) -> &'static str {
        match self {
            Self::Notebook => "notebooks",
            Self::BacktestPy => "strategies",
        }
    }
}

/// 选择后先验证目录可写；失败时继续使用之前的目录。
fn writable_directory(directory: &std::path::Path) -> Result<PathBuf, String> {
    use std::io::Write;
    if !directory.is_absolute() {
        return Err("请选择绝对路径目录".into());
    }
    std::fs::create_dir_all(directory).map_err(|e| format!("无法创建目录：{e}"))?;
    let probe = directory.join(format!(".btcq-write-{:016x}.tmp", rand::random::<u64>()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .map_err(|e| format!("目录不可写：{e}"))?;
    let result = file
        .write_all(b"BTCQuant")
        .map_err(|e| format!("目录不可写：{e}"));
    drop(file);
    let cleanup = std::fs::remove_file(&probe).map_err(|e| format!("无法清理目录检查文件：{e}"));
    result?;
    cleanup?;
    Ok(directory.to_path_buf())
}

#[derive(Debug, Clone)]
pub enum Msg {
    Density(crate::catalog::Density),
    RememberSort(bool),
    OutputWrap(bool),
    PreviewSize(usize),
    ExportPreferences,
    ImportPreferences,
    PreferencesExported(Result<bool, String>),
    PreferencesImported(Result<Option<String>, String>),
    Section(Section),
    Close,
    CandleColors(crate::chart::CandleColors),
    ChartGrid(bool),
    LastPrice(bool),
    FontSize(f32),
    Autosave(f32),
    Timeout(f32),
    FillsPageSize(usize),
    ReducedMotion(bool),
    OiUnit(String),
    Startup(String),
    Theme(String),
    TimeZone(fmt::DisplayZone),
    PickDirectory(SaveDirectory),
    DirectoryPicked(SaveDirectory, Option<PathBuf>),
    ResetDirectory(SaveDirectory),
    OpenSaveDirectory(SaveDirectory),
    OpenRecords(RecordDirectory),
    Check,
    CopyDiagnostics,
}

use crate::{fmt, motion, theme as th, App, Message};
use iced::Task;

impl App {
    pub(crate) fn update_settings(&mut self, msg: Msg) -> Task<Message> {
        self.settings_notice = None;
        match msg {
            Msg::Density(value) => {
                self.preferences.list_density = value;
                crate::catalog::set_density(value);
            }
            Msg::RememberSort(value) => self.preferences.remember_sort = value,
            Msg::OutputWrap(value) => {
                self.preferences.output.wrap = value;
                self.apply_editor_preferences();
            }
            Msg::PreviewSize(value) => {
                self.preferences.output.preview_kib = value;
                self.preferences.output = self.preferences.output.sanitized();
                self.apply_editor_preferences();
                self.settings_notice = Some(
                    "预览上限已更新，已打开的历史报告重新打开后生效。完整日志保持不变。".into(),
                );
            }
            Msg::ExportPreferences => {
                let content = match crate::current_settings(self).export_preferences() {
                    Ok(value) => value,
                    Err(error) => {
                        self.settings_notice = Some(error);
                        return Task::none();
                    }
                };
                return Task::perform(
                    async move {
                        #[cfg(windows)]
                        {
                            let path = rfd::AsyncFileDialog::new()
                                .set_title("导出界面偏好")
                                .set_file_name("BTCQuant-preferences.json")
                                .add_filter("JSON", &["json"])
                                .save_file()
                                .await;
                            match path {
                                Some(path) => std::fs::write(path.path(), content)
                                    .map(|_| true)
                                    .map_err(|e| format!("导出失败：{e}")),
                                None => Ok(false),
                            }
                        }
                        #[cfg(not(windows))]
                        {
                            let _ = content;
                            Err("当前平台不支持文件选择".into())
                        }
                    },
                    |result| Message::Settings(Msg::PreferencesExported(result)),
                );
            }
            Msg::ImportPreferences => {
                return Task::perform(
                    async {
                        #[cfg(windows)]
                        {
                            let path = rfd::AsyncFileDialog::new()
                                .set_title("导入界面偏好")
                                .add_filter("JSON", &["json"])
                                .pick_file()
                                .await;
                            match path {
                                Some(path) => {
                                    let length = std::fs::metadata(path.path())
                                        .map_err(|e| format!("读取失败：{e}"))?
                                        .len();
                                    if length > backup::MAX_BACKUP_BYTES as u64 {
                                        return Err("偏好备份文件不能超过 2 MB".into());
                                    }
                                    std::fs::read_to_string(path.path())
                                        .map(Some)
                                        .map_err(|e| format!("读取失败：{e}"))
                                }
                                None => Ok(None),
                            }
                        }
                        #[cfg(not(windows))]
                        {
                            Err("当前平台不支持文件选择".into())
                        }
                    },
                    |result| Message::Settings(Msg::PreferencesImported(result)),
                )
            }
            Msg::PreferencesExported(Ok(true)) => {
                self.settings_notice = Some("偏好设置已导出。".into())
            }
            Msg::PreferencesImported(Ok(Some(content))) => {
                match crate::current_settings(self).import_preferences(&content) {
                    Ok(preferences) => return self.apply_imported_preferences(preferences),
                    Err(error) => self.settings_notice = Some(error),
                }
            }
            Msg::PreferencesImported(Err(error)) | Msg::PreferencesExported(Err(error)) => {
                self.settings_notice = Some(error)
            }
            Msg::PreferencesExported(Ok(false)) | Msg::PreferencesImported(Ok(None)) => {
                return Task::none()
            }
            Msg::Section(section) => {
                if section == Section::Accounts {
                    let _ = self.paper.update(crate::paper::Msg::AccountsForSettings);
                } else if self.settings_section == Section::Accounts {
                    let _ = self.paper.update(crate::paper::Msg::CloseOkx);
                }
                self.settings_section = section;
                let scroll = iced::widget::scrollable::scroll_to(
                    iced::widget::scrollable::Id::new("settings-content"),
                    iced::widget::scrollable::AbsoluteOffset::default(),
                );
                return if section == Section::History {
                    Task::batch([scroll, self.open_history_settings()])
                } else {
                    scroll
                };
            }
            Msg::Close => {
                let _ = self.paper.update(crate::paper::Msg::CloseOkx);
                return self.update_inner(Message::Page(self.settings_return_page));
            }
            Msg::CandleColors(v) => self.preferences.chart.candle_colors = v,
            Msg::ChartGrid(v) => self.preferences.chart.show_grid = v,
            Msg::LastPrice(v) => self.preferences.chart.show_last_price = v,
            Msg::FontSize(v) => {
                self.preferences.editor_font_size = v as u16;
                self.apply_editor_preferences();
            }
            Msg::Autosave(v) => self.preferences.autosave_secs = v as u64,
            Msg::Timeout(v) => {
                self.preferences.script_timeout_secs = v as u64 * 60;
                self.script.timeout_secs = self.preferences.script_timeout_secs;
            }
            Msg::FillsPageSize(v) => {
                self.preferences.fills_page_size = v;
                self.backtest.page_size = v;
                let _ = self.backtest.update(crate::backtest::Msg::FillsPage(0));
            }
            Msg::ReducedMotion(v) => {
                self.preferences.reduced_motion = v;
                motion::set_reduced(v);
            }
            Msg::OiUnit(v) => self.preferences.oi_unit = v,
            Msg::Startup(v) => self.preferences.startup_page = v,
            Msg::Theme(v) => {
                self.preferences.theme = if v == "浅色" { "light" } else { "dark" }.into();
                th::set_light(self.preferences.theme == "light");
            }
            Msg::TimeZone(zone) => {
                self.tz = zone.code();
                crate::persist_settings(self);
                return self.backtest.set_timezone(self.tz);
            }
            Msg::PickDirectory(directory) => {
                let current = self.preferences.directory(directory);
                return Task::perform(
                    async move {
                        #[cfg(windows)]
                        {
                            rfd::AsyncFileDialog::new()
                                .set_title("选择保存目录")
                                .set_directory(current)
                                .pick_folder()
                                .await
                                .map(|f| f.path().to_path_buf())
                        }
                        #[cfg(not(windows))]
                        {
                            let _ = current;
                            None
                        }
                    },
                    move |path| Message::Settings(Msg::DirectoryPicked(directory, path)),
                );
            }
            Msg::DirectoryPicked(directory, Some(path)) => {
                return self.change_save_directory(directory, Some(path));
            }
            Msg::ResetDirectory(directory) => return self.change_save_directory(directory, None),
            Msg::DirectoryPicked(_, None) => return Task::none(),
            Msg::OpenSaveDirectory(directory) => {
                if let Err(error) =
                    crate::script::open_directory(&self.preferences.directory(directory))
                {
                    self.settings_notice = Some(error);
                }
            }
            Msg::OpenRecords(directory) => {
                if let Err(e) = crate::script::open_directory(&directory.path()) {
                    self.settings_notice = Some(e);
                }
            }
            Msg::Check => {
                if self.market.service_starting {
                    return iced::Task::none();
                }
                self.settings_notice = Some("正在检查本地服务…".into());
                if self
                    .status
                    .as_ref()
                    .map_or(true, |s| !s.server.ok || !s.db.ok)
                {
                    return self.update_inner(crate::Message::RetryBars);
                }
                // 复用定时检查中尚未完成的请求，避免较早的响应覆盖新的连接状态。
                if self.market.status_loading {
                    return Task::none();
                }
                self.market.status_loading = true;
                return crate::load_status();
            }
            Msg::CopyDiagnostics => {
                self.settings_notice = Some("诊断信息已复制。".into());
                return iced::clipboard::write(self.diagnostics());
            }
        }
        crate::persist_settings(self);
        Task::none()
    }

    fn apply_editor_preferences(&mut self) {
        crate::script::set_output_preferences(self.preferences.output);
        crate::script::set_output_font_size(self.preferences.editor_font_size);
        self.script.font_size = self.preferences.editor_font_size;
        self.script.read_output();
        self.paper
            .apply_editor_preferences(self.preferences.editor_font_size);
    }

    fn apply_imported_preferences(&mut self, preferences: Settings) -> Task<Message> {
        self.show_volume = preferences.show_volume;
        self.indicators = preferences.indicators;
        self.vol_ratio = preferences.vol_ratio;
        self.tz = preferences.tz;
        motion::set_reduced(preferences.reduced_motion);
        th::set_light(preferences.theme == "light");
        crate::catalog::set_density(preferences.list_density);
        self.script.timeout_secs = preferences.script_timeout_secs;
        self.backtest.page_size = preferences.fills_page_size;
        if preferences.remember_sort {
            self.jupyter.sort = preferences.list_sorts.research;
            self.backtest.sort = preferences.list_sorts.backtest;
            self.paper.sort = preferences.list_sorts.paper;
        }
        self.preferences = preferences;
        self.apply_editor_preferences();
        crate::persist_settings(self);
        self.settings_notice = Some("偏好设置已导入，账户、目录和运行任务保持不变。".into());
        self.backtest.set_timezone(self.tz)
    }

    fn change_save_directory(
        &mut self,
        directory: SaveDirectory,
        selected: Option<PathBuf>,
    ) -> Task<Message> {
        let target = selected
            .clone()
            .unwrap_or_else(|| Settings::default().directory(directory));
        if let Err(error) = writable_directory(&target) {
            self.settings_notice = Some(error);
            return Task::none();
        }
        match directory {
            SaveDirectory::Notebook => self.preferences.notebook_dir = selected,
            SaveDirectory::BacktestPy => self.preferences.backtest_py_dir = selected,
        }
        crate::persist_settings(self);
        self.settings_notice = Some(
            if directory == SaveDirectory::Notebook && self.jupyter.directory_pending(&target) {
                "Notebook 保存目录已更新，重启软件后生效；当前文档继续保存到原目录。".into()
            } else {
                "保存目录已更新，已有文件保留在原目录。".into()
            },
        );
        if directory == SaveDirectory::BacktestPy {
            self.script.update(crate::script::Msg::Refresh)
        } else {
            Task::none()
        }
    }

    fn diagnostics(&self) -> String {
        let (server, db, okx, age) =
            self.status
                .as_ref()
                .map_or(("未知", "未知", "未知", "未知".into()), |status| {
                    let connected = |ok| if ok { "已连接" } else { "未连接" };
                    (
                        connected(status.server.ok),
                        connected(status.db.ok),
                        connected(status.okx.ws_connected),
                        status
                            .okx
                            .last_tick_age_secs
                            .map_or_else(|| "无数据".into(), |s| format!("{s} 秒")),
                    )
                });
        format!("BTCQuant {}\n服务地址：{}\n工作目录：{}\n数据目录：{}\nPython：{}\n时区：{}\n本地服务：{server}\n历史数据库：{db}\nOKX 行情：{okx}\n最后行情距今：{age}\n状态：{}\n桌面行情推送：{}\nJupyter：{}\n", env!("CARGO_PKG_VERSION"), crate::base(),
            crate::workspace_root().unwrap_or_default().display(),
            crate::data::root().display(),
            crate::python_path().map(|p| p.display().to_string()).unwrap_or_else(|| "未安装".into()),
            fmt::tz_label(self.tz), self.status_line, if self.ws_online { "已连接" } else { "未连接" },
            if self.jupyter.running() { "运行中" } else { "未启动" })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_through_json() {
        let s = Settings {
            inst: "XAUT-USDT".into(),
            kind: "spot".into(),
            tf: "15m".into(),
            count: 500,
            vol_ratio: 0.3,
            show_volume: false,
            chart: crate::chart::Appearance {
                candle_colors: crate::chart::CandleColors::RedUp,
                show_grid: false,
                show_last_price: false,
            },
            theme: "light".into(),
            notebook_dir: Some(std::env::temp_dir().join("研究 notebooks")),
            backtest_py_dir: Some(std::env::temp_dir().join("回测 scripts")),
            ..Default::default()
        };
        let text = serde_json::to_string(&s).unwrap();
        let back: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(back.inst().id(), "XAUT-USDT");
        assert_eq!(back.kind, "spot");
        assert_eq!(back.tf(), Timeframe::M15);
        assert_eq!(back.count, 500);
        assert_eq!(back.theme, "light");
        assert_eq!(back.chart, s.chart);
        assert!(!back.show_volume);
        assert_eq!(back.vol_ratio, 0.3);
        assert_eq!(back.notebook_dir, s.notebook_dir);
        assert_eq!(back.backtest_py_dir, s.backtest_py_dir);
    }

    #[test]
    fn saved_run_startup_survives_reload_and_opens_the_run_list() {
        let saved: Settings = serde_json::from_str(r#"{"startup_page":"运行"}"#).unwrap();
        let loaded: Settings =
            serde_json::from_str(&serde_json::to_string(&saved.sanitized()).unwrap()).unwrap();
        assert_eq!(loaded.startup_page, "模拟");
        assert_eq!(loaded.initial_page(), crate::model::Page::Paper);
        assert_eq!(
            Settings::default().initial_page(),
            crate::model::Page::Market
        );
    }

    #[test]
    fn reopening_the_last_workspace_uses_a_page_and_never_restarts_a_strategy() {
        let saved: Settings = serde_json::from_str(r#"{"startup_page":"上次工作页面","last_page":"运行","list_density":"spacious","output":{"wrap":false,"preview_kib":256}}"#).unwrap();
        let restored: Settings =
            serde_json::from_str(&serde_json::to_string(&saved.sanitized()).unwrap()).unwrap();
        assert_eq!(restored.initial_page(), crate::model::Page::Paper);
        assert_eq!(restored.list_density, crate::catalog::Density::Spacious);
        assert_eq!(
            restored.output,
            crate::script::OutputPreferences {
                wrap: false,
                preview_kib: 256
            }
        );
        let invalid: Settings = serde_json::from_str(
            r#"{"startup_page":"上次工作页面","last_page":"设置","output":{"preview_kib":999999}}"#,
        )
        .unwrap();
        let restored = invalid.sanitized();
        assert_eq!(restored.initial_page(), crate::model::Page::Market);
        assert_eq!(restored.output.preview_kib, 64);
    }

    #[test]
    fn legacy_kind_without_inst_falls_back_to_btc() {
        // 老配置里只有 kind，没有 inst：不能因为少一个字段就把品种丢了
        let back: Settings = serde_json::from_str(r#"{"kind":"spot","count":300}"#).unwrap();
        assert_eq!(back.inst().id(), "BTC-USDT");
        assert!(!back.inst().is_perp());

        let perp: Settings = serde_json::from_str(r#"{"kind":"swap"}"#).unwrap();
        assert_eq!(perp.inst().id(), "BTC-USDT-SWAP");

        // 手改坏了 inst：退回默认，而不是让程序打不开
        let broken = serde_json::from_str::<Settings>(r#"{"inst":"???"}"#)
            .unwrap()
            .sanitized();
        assert_eq!(broken.inst(), Inst::default());
    }

    #[test]
    fn legacy_coin_oi_unit_migrates_to_the_generic_label() {
        let s = Settings {
            oi_unit: "BTC".into(),
            ..Default::default()
        }
        .sanitized();
        assert_eq!(s.oi_unit, "币");
    }

    #[test]
    fn bad_values_are_clamped_on_load() {
        let s = Settings {
            vol_ratio: 9.0,
            count: 1,
            price_zoom: 999.0,
            price_shift: -7.0,
            ..Default::default()
        }
        .sanitized();
        assert_eq!(s.vol_ratio, 0.5);
        assert_eq!(s.count, 2);
        assert_eq!(s.price_zoom, 20.0);
        assert_eq!(s.price_shift, -2.0);
    }

    #[test]
    fn unknown_tf_falls_back_to_one_minute() {
        let s = Settings {
            tf: "7秒".into(),
            ..Default::default()
        };
        assert_eq!(s.tf(), Timeframe::M1);
    }

    #[test]
    fn missing_fields_use_defaults() {
        // 旧版本可能只写了部分字段：不能因为少一个 key 就重置整份配置
        let back: Settings = serde_json::from_str("{\"count\": 300}").unwrap();
        assert_eq!(back.count, 300);
        assert!(back.show_volume, "缺省字段应取默认值");
        assert_eq!(back.script_timeout_secs, 600);
        assert_eq!(back.oi_unit, "USDT");
        assert_eq!(back.theme, "dark");
        assert_eq!(back.notebook_dir, None);
        assert_eq!(back.backtest_py_dir, None);
        assert_eq!(back.chart, crate::chart::Appearance::default());
    }

    #[test]
    fn chart_preferences_preserve_legacy_volume_and_allow_partial_updates() {
        let legacy: Settings = serde_json::from_str(
            r#"{"count":360,"show_volume":false,"vol_ratio":0.11,"indicators":{"ma":true}}"#,
        )
        .unwrap();
        let mut loaded = legacy.sanitized();
        loaded.chart = serde_json::from_str(r#"{"show_grid":false}"#).unwrap();
        let reloaded: Settings =
            serde_json::from_str(&serde_json::to_string(&loaded).unwrap()).unwrap();
        assert_eq!(reloaded.count, 360);
        assert!(!reloaded.show_volume);
        assert_eq!(reloaded.vol_ratio, 0.11);
        assert!(reloaded.indicators.ma);
        assert!(!reloaded.chart.show_grid);
        assert!(reloaded.chart.show_last_price);
        assert_eq!(
            reloaded.chart.candle_colors,
            crate::chart::CandleColors::GreenUp
        );
    }

    #[test]
    fn us_timezone_selection_persists_and_legacy_offsets_still_load() {
        assert_eq!(
            fmt::DisplayZone::CHOICES,
            [fmt::DisplayZone::Beijing, fmt::DisplayZone::Pacific]
        );
        for zone in fmt::DisplayZone::CHOICES {
            let settings = Settings {
                tz: zone.code(),
                ..Settings::default()
            };
            let loaded: Settings =
                serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
            assert_eq!(loaded.sanitized().tz, zone.code());
        }
        assert_eq!(
            Settings {
                tz: 123,
                ..Settings::default()
            }
            .sanitized()
            .tz,
            fmt::BEIJING_OFFSET
        );
        assert_eq!(
            Settings {
                tz: fmt::DisplayZone::Eastern.code(),
                ..Settings::default()
            }
            .sanitized()
            .tz,
            fmt::DisplayZone::Pacific.code()
        );
    }

    #[test]
    fn invalid_execution_and_display_preferences_are_sanitized() {
        let s = Settings {
            editor_font_size: 0,
            autosave_secs: 0,
            script_timeout_secs: u64::MAX,
            fills_page_size: 0,
            oi_unit: "invalid".into(),
            startup_page: "invalid".into(),
            theme: "invalid".into(),
            notebook_dir: Some(PathBuf::from("relative/notebooks")),
            backtest_py_dir: Some(PathBuf::new()),
            ..Default::default()
        }
        .sanitized();
        assert_eq!(
            (s.editor_font_size, s.autosave_secs, s.script_timeout_secs),
            (11, 5, 7200)
        );
        assert_eq!(s.fills_page_size, 20);
        assert_eq!(s.oi_unit, "USDT");
        assert_eq!(s.startup_page, "行情");
        assert_eq!(s.theme, "dark");
        assert_eq!(s.notebook_dir, None);
        assert_eq!(s.backtest_py_dir, None);
    }

    #[test]
    fn directories_use_custom_paths_and_preserve_legacy_defaults() {
        let mut settings = Settings::default();
        let root = crate::data::root();
        assert_eq!(
            settings.directory(SaveDirectory::Notebook),
            root.join("notebooks")
        );
        assert_eq!(
            settings.directory(SaveDirectory::BacktestPy),
            root.join("strategies")
        );
        let custom = std::env::temp_dir().join("custom 中文");
        settings.notebook_dir = Some(custom.clone());
        settings.backtest_py_dir = Some(custom.clone());
        assert_eq!(settings.directory(SaveDirectory::Notebook), custom);
        assert_eq!(settings.directory(SaveDirectory::BacktestPy), custom);
    }

    #[test]
    fn directory_validation_leaves_existing_files_untouched() {
        let root =
            std::env::temp_dir().join(format!("btcq-settings-{:016x}", rand::random::<u64>()));
        std::fs::create_dir(&root).unwrap();
        let notebook = root.join("已有文件.ipynb");
        std::fs::write(&notebook, b"original").unwrap();
        assert_eq!(writable_directory(&root).unwrap(), root);
        assert!(writable_directory(&notebook).is_err());
        assert!(writable_directory(std::path::Path::new("relative")).is_err());
        assert_eq!(std::fs::read(&notebook).unwrap(), b"original");
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
        std::fs::remove_file(notebook).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
}
