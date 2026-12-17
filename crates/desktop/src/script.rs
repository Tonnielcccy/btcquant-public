//! 策略工作区：内置编辑、保存、独立执行和实时日志。
use crate::strategy_files::{self as files, Choice};
use crate::Message;
use iced::Task;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
#[path = "strategy_editor_view.rs"]
mod editor_view;
#[path = "execution_lifecycle.rs"]
pub(crate) mod lifecycle;
#[path = "runner_view.rs"]
mod runner_view;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OutputPreferences {
    pub wrap: bool,
    pub preview_kib: usize,
}
impl Default for OutputPreferences {
    fn default() -> Self {
        Self {
            wrap: true,
            preview_kib: 64,
        }
    }
}
impl OutputPreferences {
    pub fn sanitized(mut self) -> Self {
        if ![64, 256, 1024].contains(&self.preview_kib) {
            self.preview_kib = 64;
        }
        self
    }
}
static OUTPUT_WRAP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
static PREVIEW_KIB: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(64);
static OUTPUT_FONT_SIZE: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(13);
pub fn set_output_font_size(size: u16) {
    OUTPUT_FONT_SIZE.store(size.clamp(11, 22), std::sync::atomic::Ordering::Relaxed);
}
pub fn output_font_size() -> u16 {
    OUTPUT_FONT_SIZE.load(std::sync::atomic::Ordering::Relaxed)
}
pub fn set_output_preferences(value: OutputPreferences) {
    let value = value.sanitized();
    OUTPUT_WRAP.store(value.wrap, std::sync::atomic::Ordering::Relaxed);
    PREVIEW_KIB.store(value.preview_kib, std::sync::atomic::Ordering::Relaxed);
}
pub fn output_wrapping() -> iced::widget::text::Wrapping {
    if OUTPUT_WRAP.load(std::sync::atomic::Ordering::Relaxed) {
        iced::widget::text::Wrapping::WordOrGlyph
    } else {
        iced::widget::text::Wrapping::None
    }
}
pub fn output_scroll_direction() -> iced::widget::scrollable::Direction {
    use iced::widget::scrollable::{Direction, Scrollbar};
    if OUTPUT_WRAP.load(std::sync::atomic::Ordering::Relaxed) {
        Direction::Vertical(Scrollbar::default())
    } else {
        Direction::Both {
            vertical: Scrollbar::default(),
            horizontal: Scrollbar::default(),
        }
    }
}

#[derive(Debug, Clone)]
pub enum Msg {
    EditorResize(iced::widget::pane_grid::ResizeEvent),
    New,
    Save,
    CopyCode,
    EditorAction(iced::widget::text_editor::Action),
    EditorFile(PathBuf),
    EditorEnter,
    EditorIndent(bool),
    EditorUndo(bool),
    ImportReplay(PathBuf),
    ReplayImported(PathBuf, Result<Choice, String>),
    Picked(Option<(PathBuf, Option<PathBuf>)>),
    Imported(Result<Choice, String>),
    Refresh,
    Library(u64, Result<Vec<Choice>, String>),
    Select(Choice),
    Run,
    Cancel,
    Done(u64, Result<Arc<Output>, String>),
    LogChunk(u64, String, String),
    LogTab(bool),
    CopyOutput,
    ToggleOutput,
    ToggleMore,
    EditExternal,
    OpenDirectory,
    OpenRunDirectory,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecutionInfo {
    pub script_name: String,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    pub duration_secs: u64,
    pub status: String,
    pub exit_code: Option<i32>,
}
impl ExecutionInfo {
    pub fn load(folder: &Path) -> Option<Self> {
        lifecycle::reconcile(folder)
    }
    fn load_raw(folder: &Path) -> Option<Self> {
        serde_json::from_slice(&std::fs::read(folder.join("execution.json")).ok()?).ok()
    }
    fn save(&self, folder: &Path) -> Result<(), String> {
        let temporary = folder.join("execution.json.tmp");
        std::fs::write(
            &temporary,
            serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        std::fs::rename(temporary, folder.join("execution.json")).map_err(|e| e.to_string())
    }
}
#[derive(Debug)]
pub struct Output {
    pub folder: PathBuf,
    pub log: String,
    pub stdout: String,
    pub stderr: String,
    pub ok: bool,
    pub has_report: bool,
    pub exit_code: Option<i32>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunStatus {
    Ready,
    Running,
    Completed,
    Failed,
    Cancelled,
    Interrupted,
}
impl RunStatus {
    fn label(self) -> &'static str {
        match self {
            Self::Ready => "就绪",
            Self::Running => "运行中",
            Self::Completed => "完成",
            Self::Failed => "失败",
            Self::Cancelled => "已取消",
            Self::Interrupted => "已中断",
        }
    }
}
pub struct State {
    pub opened: bool,
    pub path: PathBuf,
    pub error: Option<String>,
    pub font_size: u16,
    pub timeout_secs: u64,
    pub paper_run_id: Option<String>,
    pub paper_mode: bool,
    pub paper_execution: String,
    pub paper_profile: Option<String>,
    pub live_confirmed: bool,
    pub catalog_mode: bool,
    editor: Option<crate::strategy_editor::Workspace>,
    previous_report: Option<PathBuf>,
    choices: Vec<Choice>,
    selected: Option<Choice>,
    stdout: String,
    stderr: String,
    show_stderr: bool,
    show_output: bool,
    more_open: bool,
    status: RunStatus,
    started: Option<Instant>,
    elapsed: u64,
    folder: Option<PathBuf>,
    exit_code: Option<i32>,
    has_report: bool,
    importing: bool,
    polling: bool,
    library_generation: u64,
    job: Option<iced::task::Handle>,
    generation: u64,
    panes: iced::widget::pane_grid::State<EditorPane>,
    editor_width: f32,
}
#[derive(Debug, Clone, Copy)]
enum EditorPane {
    Code,
    Output,
}
impl Default for State {
    fn default() -> Self {
        Self {
            opened: false,
            path: PathBuf::new(),
            error: None,
            font_size: 13,
            timeout_secs: 600,
            paper_run_id: None,
            paper_mode: false,
            paper_execution: "local".into(),
            paper_profile: None,
            live_confirmed: false,
            catalog_mode: false,
            editor: None,
            previous_report: None,
            choices: Vec::new(),
            selected: None,
            stdout: String::new(),
            stderr: String::new(),
            show_stderr: false,
            show_output: true,
            more_open: false,
            status: RunStatus::Ready,
            started: None,
            elapsed: 0,
            folder: None,
            exit_code: None,
            has_report: false,
            importing: false,
            polling: false,
            library_generation: 0,
            job: None,
            generation: 0,
            panes: iced::widget::pane_grid::State::with_configuration(
                iced::widget::pane_grid::Configuration::Split {
                    axis: iced::widget::pane_grid::Axis::Vertical,
                    ratio: 0.65,
                    a: Box::new(iced::widget::pane_grid::Configuration::Pane(
                        EditorPane::Code,
                    )),
                    b: Box::new(iced::widget::pane_grid::Configuration::Pane(
                        EditorPane::Output,
                    )),
                },
            ),
            editor_width: 1120.0,
        }
    }
}
impl State {
    pub(crate) fn discard_deleted_sources(&mut self, targets: &[PathBuf]) {
        if self.running()
            || !self.selected.as_ref().is_some_and(|choice| {
                !choice.folder.try_exists().unwrap_or(true)
                    || targets
                        .iter()
                        .any(|p| crate::paper_store::same_path(p, &choice.folder))
            })
        {
            return;
        }
        let generation = self.generation + 1;
        let library_generation = self.library_generation + 1;
        let font_size = self.font_size;
        let timeout_secs = self.timeout_secs;
        let catalog_mode = self.catalog_mode;
        let paper_mode = self.paper_mode;
        *self = Self {
            generation,
            library_generation,
            font_size,
            timeout_secs,
            catalog_mode,
            paper_mode,
            ..Self::default()
        };
    }
    pub fn constrain_editor_width(&mut self, width: f32) {
        self.editor_width = width.max(1.0);
        if let iced::widget::pane_grid::Node::Split { id, ratio, .. } = *self.panes.layout() {
            self.panes.resize(id, self.editor_ratio(ratio));
        }
    }
    fn editor_ratio(&self, ratio: f32) -> f32 {
        let width = (self.editor_width - 6.0).max(1.0);
        let min = (260.0 / width).clamp(0.25, 0.65);
        let max = (1.0 - 200.0 / width).clamp(min, 0.85);
        ratio.clamp(min, max)
    }
    pub fn choices(&self) -> &[Choice] {
        &self.choices
    }
    pub fn selected_choice(&self) -> Option<&Choice> {
        self.selected.as_ref()
    }
    pub fn run_folder(&self) -> Option<&Path> {
        self.folder.as_deref()
    }
    pub fn report_folder(&self) -> Option<&Path> {
        self.folder.as_deref().or(self.previous_report.as_deref())
    }
    pub fn link_report(&mut self, folder: PathBuf) {
        if !self.running() {
            self.stdout = read_log(&folder.join("stdout.log"));
            self.stderr = read_log(&folder.join("stderr.log"));
            self.folder = None;
            if let Some(info) = ExecutionInfo::load(&folder) {
                self.elapsed = info.duration_secs;
                self.status = match info.status.as_str() {
                    "failed" | "timed_out" => RunStatus::Failed,
                    "cancelled" => RunStatus::Cancelled,
                    "interrupted" => RunStatus::Interrupted,
                    "completed" => RunStatus::Completed,
                    _ => RunStatus::Ready,
                };
            }
        }
        self.previous_report = Some(folder);
    }
    pub fn save_editor(&mut self) -> bool {
        if let Some(editor) = &mut self.editor {
            if let Err(error) = editor.save() {
                self.error = Some(error);
                return false;
            }
        }
        true
    }
    pub fn dismiss_menu(&mut self) {
        self.more_open = false;
    }
    pub fn menu_open(&self) -> bool {
        self.more_open
    }
    pub fn running(&self) -> bool {
        self.job.is_some()
    }
    pub fn strategy_name(&self) -> Option<String> {
        self.selected.as_ref().map(|c| c.filename())
    }
    pub fn ready(&self) -> bool {
        self.selected.is_some() && !self.busy()
    }
    pub fn source_running(&self, choice: &Choice) -> bool {
        self.running()
            && self
                .selected
                .as_ref()
                .is_some_and(|s| s.folder == choice.folder)
    }
    pub fn source_status(&self, choice: &Choice) -> &str {
        if self
            .selected
            .as_ref()
            .is_some_and(|s| s.folder == choice.folder)
        {
            self.status.label()
        } else {
            "待运行"
        }
    }
    pub fn accepts(&self, id: u64) -> bool {
        id == self.generation && self.running()
    }
    fn busy(&self) -> bool {
        self.running() || self.importing
    }
    fn duration(&self) -> u64 {
        if self.running() {
            self.started.map(|t| t.elapsed().as_secs()).unwrap_or(0)
        } else {
            self.elapsed
        }
    }
    pub fn poll_output(&mut self) -> Task<Message> {
        if self.paper_mode || !self.running() || self.polling {
            return Task::none();
        }
        let Some(folder) = self.folder.clone() else {
            return Task::none();
        };
        self.polling = true;
        let id = self.generation;
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    (
                        read_log(&folder.join("stdout.log")),
                        read_log(&folder.join("stderr.log")),
                    )
                })
                .await
                .unwrap_or_default()
            },
            move |(out, err)| Message::Script(Msg::LogChunk(id, out, err)),
        )
    }
    pub fn update(&mut self, msg: Msg) -> Task<Message> {
        if matches!(
            &msg,
            Msg::Refresh
                | Msg::Select(_)
                | Msg::Run
                | Msg::Cancel
                | Msg::LogTab(_)
                | Msg::CopyOutput
                | Msg::ToggleOutput
                | Msg::EditExternal
                | Msg::OpenDirectory
                | Msg::OpenRunDirectory
        ) {
            self.more_open = false;
        }
        match msg {
            Msg::EditorResize(event) => self
                .panes
                .resize(event.split, self.editor_ratio(event.ratio)),
            Msg::New if !self.busy() => {
                if !self.save_editor() {
                    return Task::none();
                }
                let result = files::library_root().and_then(|root| files::create_blank_into(&root));
                return self.update(Msg::Imported(result));
            }
            Msg::Save if !self.running() => {
                if self.save_editor() {
                    self.error = None;
                }
            }
            Msg::CopyCode => {
                if let Some(editor) = &self.editor {
                    return iced::clipboard::write(editor.content.text());
                }
            }
            Msg::EditorAction(action) => {
                if !self.running() || !action.is_edit() {
                    if let Some(editor) = &mut self.editor {
                        editor.perform(action);
                    }
                }
            }
            Msg::EditorFile(path) if !self.busy() => {
                if let Some(editor) = &mut self.editor {
                    match editor.open(&path) {
                        Ok(()) => self.error = None,
                        Err(error) => self.error = Some(error),
                    }
                }
            }
            Msg::EditorEnter if !self.running() => {
                if let Some(editor) = &mut self.editor {
                    editor.enter();
                }
            }
            Msg::EditorIndent(outdent) if !self.running() => {
                if let Some(editor) = &mut self.editor {
                    editor.indent(outdent);
                }
            }
            Msg::EditorUndo(redo) if !self.running() => {
                if let Some(editor) = &mut self.editor {
                    editor.undo(redo);
                }
            }
            Msg::ImportReplay(report) if !self.busy() => {
                if !self.save_editor() {
                    return Task::none();
                }
                self.importing = true;
                self.opened = false;
                let original = report.clone();
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            files::editable_replay_into(&files::library_root()?, &report)
                        })
                        .await
                        .map_err(|e| e.to_string())?
                    },
                    move |r| Message::Script(Msg::ReplayImported(original.clone(), r)),
                );
            }
            Msg::ReplayImported(report, result) => {
                let task = self.update(Msg::Imported(result));
                self.opened = self.editor.is_some();
                self.link_report(report);
                return task;
            }
            Msg::ToggleMore => self.more_open = !self.more_open,
            Msg::Picked(result) => {
                let Some((source, bundle)) = result else {
                    return Task::none();
                };
                if self.running() {
                    return Task::none();
                }
                self.importing = true;
                self.library_generation += 1;
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            files::import_into(&files::library_root()?, &source, bundle.as_deref())
                        })
                        .await
                        .map_err(|e| e.to_string())?
                    },
                    |r| Message::Script(Msg::Imported(r)),
                );
            }
            Msg::Imported(result) => {
                self.importing = false;
                match result {
                    Ok(choice) => {
                        self.choices.insert(0, choice.clone());
                        return self.update(Msg::Select(choice));
                    }
                    Err(error) => self.error = Some(format!("加载策略失败：{error}")),
                }
            }
            Msg::Refresh => {
                self.library_generation += 1;
                let id = self.library_generation;
                let area = if self.paper_mode {
                    "simulations"
                } else {
                    "backtests"
                };
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            let mut choices = files::library(&files::library_root()?)?;
                            let hidden = crate::deletion::hidden_sources(area);
                            choices.retain(|c| !hidden.contains(&c.key()));
                            Ok(choices)
                        })
                        .await
                        .map_err(|e| e.to_string())?
                    },
                    move |r| Message::Script(Msg::Library(id, r)),
                );
            }
            Msg::Library(id, result) if id == self.library_generation => match result {
                Ok(choices) => {
                    self.choices = choices;
                    if !self.running()
                        && self
                            .selected
                            .as_ref()
                            .is_some_and(|c| !self.choices.iter().any(|v| v.folder == c.folder))
                    {
                        self.selected = None;
                        self.opened = false;
                        self.path = PathBuf::new();
                    }
                    if self.selected.is_none() && !self.running() && !self.importing {
                        if let Some(choice) = self.choices.first().cloned() {
                            return self.update(Msg::Select(choice));
                        }
                    }
                }
                Err(e) => self.error = Some(format!("读取运行目录失败：{e}")),
            },
            Msg::Select(choice) if !self.busy() => {
                if self
                    .selected
                    .as_ref()
                    .is_some_and(|c| c.folder == choice.folder)
                    && self.opened
                {
                    return Task::none();
                }
                if !self.save_editor() {
                    return Task::none();
                }
                let editor = if self.catalog_mode && !self.paper_mode {
                    match crate::strategy_editor::Workspace::load(&choice) {
                        Ok(editor) => Some(editor),
                        Err(error) => {
                            self.error = Some(error);
                            return Task::none();
                        }
                    }
                } else {
                    None
                };
                self.path = choice.path();
                self.editor = editor;
                self.previous_report = None;
                self.selected = Some(choice);
                self.opened = true;
                self.status = RunStatus::Ready;
                self.error = None;
                self.stdout.clear();
                self.stderr.clear();
                self.show_stderr = false;
                self.show_output = true;
                self.folder = None;
                self.exit_code = None;
                self.has_report = false;
                self.elapsed = 0;
            }
            Msg::Run if !self.busy() => {
                if !self.save_editor() {
                    return Task::none();
                }
                let Some(choice) = self.selected.clone() else {
                    return Task::none();
                };
                let folder = match create_run_folder_for(self.paper_mode) {
                    Ok(p) => p,
                    Err(e) => {
                        self.error = Some(e);
                        return Task::none();
                    }
                };
                self.error = None;
                self.stdout.clear();
                self.stderr.clear();
                self.show_stderr = false;
                self.show_output = true;
                self.status = RunStatus::Running;
                self.started = Some(Instant::now());
                self.exit_code = None;
                self.has_report = false;
                self.folder = Some(folder.clone());
                self.previous_report = None;
                self.polling = false;
                self.generation += 1;
                let id = self.generation;
                let timeout = self.timeout_secs;
                let paper_session = self.paper_run_id.clone().map(|run_id| PaperLaunch {
                    run_id,
                    execution: self.paper_execution.clone(),
                    profile_id: self.paper_profile.clone(),
                    live_confirmed: self.live_confirmed,
                });
                let (task, handle) = Task::perform(
                    execute_imported(choice, folder, timeout, paper_session),
                    move |r| Message::Script(Msg::Done(id, r)),
                )
                .abortable();
                self.job = Some(handle.abort_on_drop());
                return task;
            }
            Msg::Cancel if self.running() => {
                self.elapsed = self.duration();
                // 先写入用户停止的终态，再取消执行器，避免 Drop 恢复与这里同时写状态。
                if let Some(folder) = &self.folder {
                    if let Some(mut info) = ExecutionInfo::load(folder) {
                        info.status = "cancelled".into();
                        info.finished_at = Some(chrono::Utc::now().timestamp());
                        info.duration_secs = self.elapsed;
                        let _ = info.save(folder);
                    }
                }
                self.job.take();
                self.generation += 1;
                self.polling = false;
                self.status = RunStatus::Cancelled;
                self.read_output();
            }
            Msg::LogChunk(id, out, err) if self.accepts(id) => {
                self.polling = false;
                self.stdout = out;
                self.stderr = err;
            }
            Msg::Done(id, result) if self.accepts(id) => {
                self.elapsed = self.duration();
                self.job.take();
                self.polling = false;
                match result {
                    Ok(out) => {
                        self.stdout = out.stdout.clone();
                        self.stderr = out.stderr.clone();
                        self.folder = Some(out.folder.clone());
                        self.exit_code = out.exit_code;
                        self.has_report = out.has_report;
                        self.status = if out.ok {
                            RunStatus::Completed
                        } else {
                            RunStatus::Failed
                        };
                        if !out.ok {
                            self.error = Some(
                                if self.paper_mode {
                                    "运行失败，请打开运行日志查看原因。"
                                } else {
                                    "脚本执行失败，请查看错误输出。"
                                }
                                .into(),
                            );
                            self.show_stderr = true;
                        }
                    }
                    Err(e) => {
                        self.status = match self.folder.as_deref().and_then(ExecutionInfo::load) {
                            Some(info) if info.status == "cancelled" => RunStatus::Cancelled,
                            Some(info) if info.status == "interrupted" => RunStatus::Interrupted,
                            _ => RunStatus::Failed,
                        };
                        self.error = Some(e);
                        self.read_output();
                        self.show_stderr = !self.stderr.is_empty();
                    }
                }
            }
            Msg::LogTab(errors) => self.show_stderr = errors,
            Msg::ToggleOutput => self.show_output = !self.show_output,
            Msg::CopyOutput => {
                return iced::clipboard::write(if self.show_stderr {
                    self.stderr.clone()
                } else {
                    self.stdout.clone()
                })
            }
            Msg::OpenDirectory => {
                let directory = self
                    .selected
                    .as_ref()
                    .map(|c| c.folder.clone())
                    .or_else(|| files::library_root().ok());
                if let Some(path) = directory {
                    if let Err(e) = open_directory(&path) {
                        self.error = Some(e);
                    }
                }
            }
            Msg::OpenRunDirectory => {
                let folder = Some(self.folder.clone().unwrap_or_else(|| {
                    if self.paper_mode {
                        crate::data::simulations()
                    } else {
                        crate::data::root().join("backtests")
                    }
                }));
                if let Some(folder) = folder {
                    if let Err(e) = open_directory(&folder) {
                        self.error = Some(e);
                    }
                }
            }
            Msg::EditExternal if self.opened => {
                if let Err(e) = edit_external(&self.path) {
                    self.error = Some(e);
                }
            }
            _ => {}
        }
        Task::none()
    }
    pub(crate) fn read_output(&mut self) {
        if let Some(folder) = self.folder.as_ref().or(self.previous_report.as_ref()) {
            self.stdout = read_log(&folder.join("stdout.log"));
            self.stderr = read_log(&folder.join("stderr.log"));
        }
    }
}

pub(crate) fn open_directory(path: &Path) -> Result<(), String> {
    std::fs::create_dir_all(path).map_err(|e| e.to_string())?;
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let path = crate::data::user_path(path);
        let wide: Vec<_> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let verb: Vec<_> = "open".encode_utf16().chain(Some(0)).collect();
        let result = unsafe {
            windows_sys::Win32::UI::Shell::ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                wide.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
            )
        } as usize;
        if result <= 32 {
            return Err(format!("打开日志目录失败（{result}）：{}", path.display()));
        }
    }
    Ok(())
}
fn edit_external(path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut candidates = Vec::new();
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            candidates.push(PathBuf::from(local).join("Programs/Microsoft VS Code/Code.exe"));
        }
        if let Some(programs) = std::env::var_os("ProgramFiles") {
            candidates.push(PathBuf::from(programs).join("Microsoft VS Code/Code.exe"));
        }
        for directory in std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()) {
            if directory.join("code.cmd").is_file() {
                if let Some(parent) = directory.parent() {
                    candidates.push(parent.join("Code.exe"));
                }
            }
        }
        if let Some(code) = candidates.into_iter().find(|p| p.is_file()) {
            std::process::Command::new(code)
                .arg("--reuse-window")
                .arg(path)
                .creation_flags(0x08000000)
                .spawn()
                .map_err(|e| format!("打开 VS Code 失败：{e}"))?;
        } else {
            std::process::Command::new("notepad.exe")
                .arg(path)
                .spawn()
                .map_err(|e| format!("打开外部编辑器失败：{e}"))?;
        }
    }
    Ok(())
}
fn create_run_folder() -> Result<PathBuf, String> {
    create_run_folder_for(false)
}
fn create_run_folder_for(paper: bool) -> Result<PathBuf, String> {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    #[cfg(not(test))]
    let base = if paper {
        crate::data::simulations()
    } else {
        crate::data::root().join("backtests")
    };
    #[cfg(test)]
    let base = std::env::temp_dir().join(format!(
        "btcq-script-tests-{}-{}",
        std::process::id(),
        paper
    ));
    let folder = base.join(format!("py-{nonce}"));
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    Ok(folder)
}
#[cfg(test)]
fn log_excerpt(path: &Path) -> String {
    log_excerpt_with_limit(path, 65536)
}
fn log_excerpt_with_limit(path: &Path, limit: u64) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = std::fs::File::open(path) else {
        return String::new();
    };
    let length = file.metadata().map(|m| m.len()).unwrap_or(0);
    let start = length.saturating_sub(limit);
    if file.seek(SeekFrom::Start(start)).is_err() {
        return String::new();
    }
    let mut bytes = Vec::new();
    let _ = file.take(limit).read_to_end(&mut bytes);
    let bytes = if start > 0 {
        bytes.splitn(2, |b| *b == b'\n').nth(1).unwrap_or(&bytes)
    } else {
        &bytes
    };
    let value = String::from_utf8_lossy(bytes).into_owned();
    if start > 0 {
        format!("…较早输出已省略，完整内容保存在日志文件中。\n{value}")
    } else {
        value
    }
}
pub fn read_log(path: &Path) -> String {
    read_log_with_limit(
        path,
        PREVIEW_KIB.load(std::sync::atomic::Ordering::Relaxed) as u64 * 1024,
    )
}
fn read_log_with_limit(path: &Path, limit: u64) -> String {
    let folder = path.parent().unwrap_or(Path::new("."));
    if folder.join("runtime.txt").is_file() {
        let value = log_excerpt_with_limit(&folder.join("runtime.txt"), limit);
        let errors = path.file_name().is_some_and(|n| n == "stderr.log");
        return value
            .lines()
            .filter(|line| (line.contains("[ERROR]") || line.contains("[CRITICAL]")) == errors)
            .collect::<Vec<_>>()
            .join("\n");
    }
    log_excerpt_with_limit(path, limit)
}

pub(crate) fn append_runtime(folder: &Path, level: &str, message: &str) {
    use std::io::Write;
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(folder.join("runtime.txt"))
    {
        let _ = writeln!(
            file,
            "{} [{level}] {message}",
            chrono::Utc::now().to_rfc3339()
        );
    }
}
pub async fn execute(path: PathBuf, source: String) -> Result<Arc<Output>, String> {
    let folder = create_run_folder()?;
    let snapshot = folder.join("script.py");
    std::fs::write(&snapshot, source).map_err(|e| e.to_string())?;
    let parent = path.parent().ok_or("脚本缺少父目录")?.to_path_buf();
    execute_process(snapshot, parent, folder, 600, None).await
}
#[derive(Clone)]
struct PaperLaunch {
    run_id: String,
    execution: String,
    profile_id: Option<String>,
    live_confirmed: bool,
}
async fn execute_imported(
    choice: Choice,
    folder: PathBuf,
    timeout: u64,
    paper_session: Option<PaperLaunch>,
) -> Result<Arc<Output>, String> {
    let work = folder.join("workspace");
    let copy_folder = folder.clone();
    let work_copy = work.clone();
    let paper_manifest = paper_session
        .as_ref()
        .map(|p| serde_json::json!({"run_id":p.run_id,"execution":p.execution,"profile_id":p.profile_id,"live_confirmed":p.live_confirmed}));
    let entry = tokio::task::spawn_blocking(move || -> Result<PathBuf, String> {
        files::copy_workspace(&choice.folder, &work_copy)?;
        let entry = work_copy.join(&choice.manifest.entry); let source = files::read_source(&entry)?;
        std::fs::write(copy_folder.join("script.py"), source).map_err(|e| e.to_string())?;
        let manifest = serde_json::json!({"entry":choice.manifest.entry,"imported_from":choice.folder,"origin":choice.manifest.origin,"timeout_secs":if paper_manifest.is_some(){None}else{Some(timeout)},"mode":if paper_manifest.is_some(){"paper_script"}else{"script"},"simulation":paper_manifest});
        std::fs::write(copy_folder.join("run.json"), serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?; Ok(entry)
    }).await.map_err(|e| e.to_string())??;
    execute_process(entry, work, folder, timeout, paper_session).await
}
async fn execute_process(
    entry: PathBuf,
    cwd: PathBuf,
    folder: PathBuf,
    timeout: u64,
    paper_session: Option<PaperLaunch>,
) -> Result<Arc<Output>, String> {
    use std::process::Stdio;
    let root = crate::workspace_root().ok_or("无法定位工作目录")?;
    let python = crate::python_path().ok_or("内置 Python 未安装")?;
    let stdout = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(folder.join("runtime.txt"))
        .map_err(|e| e.to_string())?;
    let stderr = stdout.try_clone().map_err(|e| e.to_string())?;
    append_runtime(&folder, "INFO", "启动 Python 任务");
    let mut paths = vec![cwd.clone()];
    if let Some(parent) = entry.parent() {
        paths.push(parent.to_path_buf());
    }
    paths.push(root.join("python"));
    let python_path = std::env::join_paths(paths).map_err(|e| e.to_string())?;
    let started = Instant::now();
    let mut info = ExecutionInfo {
        script_name: entry
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        started_at: chrono::Utc::now().timestamp(),
        finished_at: None,
        duration_secs: 0,
        status: "running".into(),
        exit_code: None,
    };
    let _execution = lifecycle::Guard::start(&folder, &info)?;
    let mut command = tokio::process::Command::new(python);
    command
        .args([
            "-m",
            if paper_session.is_some() {
                "btcquant.paper_script"
            } else {
                "btcquant.desktop_runner"
            },
        ])
        .arg(&entry)
        .arg(&folder)
        .current_dir(cwd)
        .env("PYTHONPATH", python_path)
        .env("PYTHONNOUSERSITE", "1")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUNBUFFERED", "1")
        .env("BTCQUANT_API", crate::base())
        .env("BTCQ_DATA_DIR", crate::data::root())
        .env("BTCQUANT_REPORT_DIR", &folder)
        .env("BTCQUANT_LOG_CAPTURED", "1")
        .stdout(stdout)
        .stderr(stderr)
        .stdin(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    let is_paper = paper_session.is_some();
    if let Some(session) = paper_session {
        command.env("BTCQUANT_PAPER_RUN_ID", session.run_id);
        command.env("BTCQUANT_EXECUTION", session.execution);
        command.env(
            "BTCQUANT_OKX_PROFILE",
            session.profile_id.unwrap_or_default(),
        );
        command.env(
            "BTCQUANT_LIVE_CONFIRMED",
            if session.live_confirmed { "1" } else { "0" },
        );
    } else {
        command.env_remove("BTCQUANT_EXECUTION");
        command.env_remove("BTCQUANT_OKX_PROFILE");
        command.env_remove("BTCQUANT_LIVE_CONFIRMED");
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            info.status = "failed".into();
            info.finished_at = Some(chrono::Utc::now().timestamp());
            info.duration_secs = started.elapsed().as_secs();
            info.save(&folder)?;
            append_runtime(&folder, "ERROR", &format!("启动 Python 失败：{error}"));
            return Err(format!("启动 Python 失败：{error}"));
        }
    };
    #[cfg(windows)]
    let _process_tree = match lifecycle::ProcessTree::attach(&child) {
        Ok(tree) => tree,
        Err(error) => {
            let _ = child.kill().await;
            info.status = "failed".into();
            info.finished_at = Some(chrono::Utc::now().timestamp());
            info.save(&folder)?;
            append_runtime(&folder, "ERROR", &format!("创建任务进程组失败：{error}"));
            return Err(format!("创建任务进程组失败：{error}"));
        }
    };
    let deadline = tokio::time::sleep(Duration::from_secs(timeout));
    tokio::pin!(deadline);
    let waited = tokio::select! {
        status = child.wait() => Some(status),
        _ = &mut deadline, if !is_paper => None,
        _ = lifecycle::wait_for_stop(&folder) => {
            let _ = child.kill().await;
            info.status = "cancelled".into();
            info.finished_at = Some(chrono::Utc::now().timestamp());
            info.duration_secs = started.elapsed().as_secs();
            info.save(&folder)?;
            append_runtime(&folder, "INFO", "用户停止任务；已保存此前的交易记录");
            return Err("回测已停止".into());
        }
    };
    info.finished_at = Some(chrono::Utc::now().timestamp());
    info.duration_secs = started.elapsed().as_secs();
    let status = match waited {
        Some(Ok(status)) => status,
        Some(Err(error)) => {
            info.status = "failed".into();
            info.save(&folder)?;
            append_runtime(&folder, "ERROR", &format!("等待任务退出失败：{error}"));
            return Err(error.to_string());
        }
        None => {
            let _ = child.kill().await;
            info.status = "timed_out".into();
            info.save(&folder)?;
            append_runtime(
                &folder,
                "ERROR",
                &format!("任务超过运行时限 {timeout} 秒，已终止"),
            );
            return Err(format!(
                "脚本超过 {} 分钟，已终止；可在设置中调整运行时限",
                timeout / 60
            ));
        }
    };
    info.status = if status.success() {
        "completed"
    } else {
        "failed"
    }
    .into();
    info.exit_code = status.code();
    info.save(&folder)?;
    append_runtime(
        &folder,
        if status.success() { "INFO" } else { "ERROR" },
        &format!(
            "任务状态 {} · 退出码 {:?} · 耗时 {} 秒",
            info.status, info.exit_code, info.duration_secs
        ),
    );
    let stdout = read_log(&folder.join("stdout.log"));
    let stderr = read_log(&folder.join("stderr.log"));
    let has_report = folder.join("report.json").exists();
    let log = format!("{stdout}\n{stderr}\n任务目录：{}", folder.display());
    Ok(Arc::new(Output {
        folder,
        log,
        stdout,
        stderr,
        ok: status.success(),
        has_report,
        exit_code: status.code(),
    }))
}

pub fn request_stop(folder: &Path) -> Result<(), String> {
    lifecycle::request_stop(folder)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deleted_cached_source_cannot_be_recreated_by_a_later_editor_save() {
        let root =
            std::env::temp_dir().join(format!("btcq-delete-cache-{:016x}", rand::random::<u64>()));
        let choice = files::create_blank_into(&root).unwrap();
        let mut state = State::default();
        state.catalog_mode = true;
        let _ = state.update(Msg::Select(choice.clone()));
        let generation = state.generation;
        let target = choice.folder.canonicalize().unwrap();
        assert!(target.starts_with(root.canonicalize().unwrap()));
        std::fs::remove_dir_all(target).unwrap();
        state.discard_deleted_sources(&[]);
        assert!(state.selected.is_none() && state.editor.is_none());
        assert!(state.generation > generation);
        let _ = state.update(Msg::Save);
        assert!(!choice.folder.exists());
        std::fs::remove_dir(root).unwrap();
    }
    #[test]
    fn unified_runtime_log_keeps_output_and_error_tabs_and_reads_old_logs() {
        let root = std::env::temp_dir().join(format!("btcq-runtime-log-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("stdout.log"), "legacy output").unwrap();
        assert_eq!(read_log(&root.join("stdout.log")), "legacy output");
        std::fs::write(root.join("runtime.txt"),
            "2026-12-01T00:00:00Z [INFO] strategy output\n2026-12-01T00:00:01Z [ERROR] failure\n2026-12-01T00:00:01Z [ERROR] traceback line\n").unwrap();
        let output = read_log(&root.join("stdout.log"));
        let errors = read_log(&root.join("stderr.log"));
        assert!(output.contains("strategy output") && !output.contains("failure"));
        assert!(errors.contains("failure") && errors.contains("traceback line"));
        assert!(!errors.contains("strategy output"));
    }

    #[tokio::test]
    async fn ide_saves_the_edited_code_and_executes_that_copy_without_changing_the_original() {
        use iced::widget::text_editor::{Action, Edit};
        let root = std::env::temp_dir().join(format!("btcq-ide-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&root).unwrap();
        let original = root.join("main.py");
        std::fs::write(&original, "print('original')\n").unwrap();
        let choice = files::import_into(&root.join("library"), &original, None).unwrap();
        let mut state = State::default();
        state.catalog_mode = true;
        let _ = state.update(Msg::Select(choice.clone()));
        let _ = state.update(Msg::EditorAction(Action::SelectAll));
        let _ = state.update(Msg::EditorAction(Action::Edit(Edit::Paste(Arc::new(
            "print('edited-in-ide')\n".into(),
        )))));
        let _ = state.update(Msg::Save);
        assert!(state.error.is_none());
        let out = execute_imported(choice, create_run_folder().unwrap(), 20, None)
            .await
            .unwrap();
        assert!(
            out.ok && out.stdout.contains("edited-in-ide"),
            "{}",
            out.stderr
        );
        assert_eq!(
            std::fs::read_to_string(original).unwrap(),
            "print('original')\n"
        );
        let (_, handle) = Task::<Message>::none().abortable();
        state.job = Some(handle);
        let before = state.editor.as_ref().unwrap().content.text();
        let _ = state.update(Msg::EditorAction(Action::Edit(Edit::Insert('x'))));
        assert_eq!(state.editor.as_ref().unwrap().content.text(), before);
    }
    #[test]
    fn old_run_messages_cannot_replace_another_scripts_output() {
        let mut state = State::default();
        state.generation = 4;
        let _ = state.update(Msg::LogChunk(3, "old output".into(), "old errors".into()));
        let _ = state.update(Msg::Done(3, Err("old failure".into())));
        assert!(state.stdout.is_empty() && state.stderr.is_empty() && state.error.is_none());
        assert_eq!(state.status, RunStatus::Ready);
    }
    #[test]
    fn log_tail_is_bounded_and_preserves_chinese_characters() {
        let path =
            std::env::temp_dir().join(format!("btcq-log-{:016x}.txt", rand::random::<u64>()));
        std::fs::write(&path, format!("{}最新一行\n", "中文日志\n".repeat(20_000))).unwrap();
        let tail = log_excerpt(&path);
        assert!(tail.ends_with("最新一行\n"));
        assert!(!tail.contains('\u{fffd}'));
        assert!(tail.len() < 66000);
        std::fs::remove_file(path).unwrap();
    }
    #[tokio::test]
    async fn archived_strategy_runs_again_with_its_modules_and_preserves_the_old_run() {
        let root =
            std::env::temp_dir().join(format!("btcq-replay-run-{:016x}", rand::random::<u64>()));
        let old = root.join("old");
        std::fs::create_dir_all(old.join("workspace/data")).unwrap();
        let source = "from pathlib import Path\nimport helper\nprint('历史重跑', helper.value, Path('data/input.txt').read_text())\n";
        std::fs::write(old.join("workspace/main.py"), source).unwrap();
        std::fs::write(old.join("workspace/helper.py"), "value = 42\n").unwrap();
        std::fs::write(old.join("workspace/data/input.txt"), "payload").unwrap();
        let manifest = br#"{"entry":"main.py","origin":"missing-original.py"}"#;
        std::fs::write(old.join("run.json"), manifest).unwrap();
        let choice = files::editable_replay_into(&root.join("library"), &old).unwrap();
        let fresh = root.join("fresh");
        std::fs::create_dir_all(&fresh).unwrap();
        let out = execute_imported(choice, fresh.clone(), 20, None)
            .await
            .unwrap();
        assert!(out.ok, "{}", out.stderr);
        assert!(out.stdout.contains("历史重跑 42 payload"), "{}", out.stdout);
        assert_eq!(std::fs::read(old.join("run.json")).unwrap(), manifest);
        assert_eq!(
            std::fs::read_to_string(old.join("workspace/main.py")).unwrap(),
            source
        );
        assert!(fresh.join("workspace/helper.py").is_file());
        assert_eq!(ExecutionInfo::load(&fresh).unwrap().status, "completed");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn imported_runs_use_fresh_code_modules_and_data_without_changing_sources() {
        let root = std::env::temp_dir().join(format!("btcq-run-{:016x}", rand::random::<u64>()));
        let bundle = root.join("source");
        std::fs::create_dir_all(bundle.join("data")).unwrap();
        let entry = bundle.join("main.py");
        std::fs::write(&entry,"from pathlib import Path\nimport helper\nprint('原始', helper.value, Path(__file__).parent.joinpath('data/input.txt').read_text())\n").unwrap();
        std::fs::write(bundle.join("helper.py"), "value = 42\n").unwrap();
        std::fs::write(bundle.join("data/input.txt"), "payload").unwrap();
        let choice = files::import_into(&root.join("library"), &entry, Some(&bundle)).unwrap();
        std::fs::write(choice.path(), "from pathlib import Path\nimport helper, sys\nprint('修改副本', helper.value, Path(__file__).parent.joinpath('data/input.txt').read_text())\nprint('中文输出 🧪')\nprint('中文错误 ⚠', file=sys.stderr)\n").unwrap();
        let folder = create_run_folder().unwrap();
        let out = execute_imported(choice, folder, 20, None).await.unwrap();
        assert!(out.ok, "{}", out.stderr);
        assert!(out.stdout.contains("修改副本 42 payload"));
        assert!(std::fs::read_to_string(entry).unwrap().contains("原始"));
        assert!(out.folder.join("workspace/helper.py").is_file());
        assert!(out.folder.join("run.json").is_file());
        let runtime = String::from_utf8(std::fs::read(out.folder.join("runtime.txt")).unwrap())
            .expect("桌面 TXT 日志必须为 UTF-8");
        assert!(runtime.contains("中文输出 🧪") && runtime.contains("中文错误 ⚠"));
        assert!(!runtime.starts_with('\u{feff}'));
        assert!(!out.folder.join("workspace/__pycache__").exists());
        let mut files: Vec<_> = std::fs::read_dir(&out.folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        files.sort();
        assert_eq!(
            files,
            vec![
                "execution.json",
                "execution.lock",
                "run.json",
                "runtime.txt",
                "script.py",
                "trades.json",
                "workspace"
            ]
        );
    }

    #[test]
    fn adjustable_log_previews_keep_utf8_and_the_complete_file() {
        let root = std::env::temp_dir().join(format!(
            "btcq-preview-budget-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("runtime.txt");
        let original = format!("起点\n{}[ERROR]最后错误\n", "中文日志\n".repeat(10000));
        std::fs::write(&path, &original).unwrap();
        let small = read_log_with_limit(&root.join("stdout.log"), 64 * 1024);
        let large = read_log_with_limit(&root.join("stdout.log"), 256 * 1024);
        assert!(!small.contains("起点") && large.contains("起点"));
        assert!(!small.contains('\u{fffd}'));
        assert!(small.len() < 66000 && large.len() > small.len());
        let errors = read_log_with_limit(&root.join("stderr.log"), 64 * 1024);
        assert_eq!(errors, "[ERROR]最后错误");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
    #[tokio::test]
    async fn failure_and_timeout_are_reported_without_a_false_success() {
        let root = crate::workspace_root().unwrap();
        let out = execute(
            root.join("python/scripts/qa.py"),
            "raise RuntimeError('中文错误')".into(),
        )
        .await
        .unwrap();
        assert!(!out.ok && !out.has_report);
        assert!(out.stderr.contains("中文错误"));
        assert_eq!(out.exit_code, Some(1));
        let folder = create_run_folder().unwrap();
        let entry = folder.join("script.py");
        std::fs::write(&entry, "import time\ntime.sleep(20)\n").unwrap();
        let error = execute_process(entry, root, folder, 1, None)
            .await
            .unwrap_err();
        assert!(error.contains("已终止"));
    }
    #[tokio::test]
    async fn cancelling_a_script_terminates_its_python_process() {
        verify_stopping_process(false).await;
    }
    #[tokio::test]
    async fn stopping_from_another_window_terminates_the_process_and_records_cancellation() {
        verify_stopping_process(true).await;
    }
    async fn verify_stopping_process(via_request: bool) {
        let Some(python) = crate::python_path() else {
            return;
        };
        let root = crate::workspace_root().unwrap();
        let folder = create_run_folder().unwrap();
        let marker = folder.join("processes.txt");
        let encoded = serde_json::to_string(&marker.to_string_lossy()).unwrap();
        let source = format!("import os,time,subprocess,sys,json\nfrom pathlib import Path\np=subprocess.Popen([sys.executable,'-c','import time; time.sleep(30)']) if sys.platform=='win32' else None\nPath({encoded}).write_text(json.dumps([os.getpid()]+([p.pid] if p else [])))\ntime.sleep(30)\n");
        let entry = folder.join("script.py");
        std::fs::write(&entry, source).unwrap();
        let task = tokio::spawn(execute_process(entry, root, folder.clone(), 60, None));
        for _ in 0..50 {
            if marker.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let pids = std::fs::read_to_string(&marker).expect("测试脚本应启动");
        assert_eq!(ExecutionInfo::load(&folder).unwrap().status, "running");
        if via_request {
            request_stop(&folder).unwrap();
            assert!(task.await.unwrap().unwrap_err().contains("已停止"));
        } else {
            task.abort();
            let _ = task.await;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
        let mut probe = std::process::Command::new(python);
        probe.args([
            "-s",
            "-c",
            &format!("import psutil;print([psutil.pid_exists(p) for p in {pids}])"),
        ]);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            probe.creation_flags(0x08000000);
        }
        assert_eq!(
            String::from_utf8_lossy(&probe.output().unwrap().stdout).trim(),
            if cfg!(windows) {
                "[False, False]"
            } else {
                "[False]"
            }
        );
        assert_eq!(
            ExecutionInfo::load(&folder).unwrap().status,
            if via_request {
                "cancelled"
            } else {
                "interrupted"
            }
        );
        std::fs::remove_dir_all(folder).unwrap();
    }
}
