//! 本地 JupyterLab 生命周期；WebView2 在 Iced 主线程中作为子窗口嵌入。

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use iced::widget::{
    button, column, container, horizontal_space, row, text, text_input, tooltip, Space,
};
use iced::{Alignment, Element, Fill, Task};
use rand::RngCore;

use crate::motion::{self, Tone};
use crate::{theme as th, Message};

pub const TOOLBAR_H: f32 = 42.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notebook(String);
impl Notebook {
    fn filename(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Debug)]
pub struct NotebookItem {
    notebook: Notebook,
    modified: i64,
}
fn notebook_items(root: &Path) -> Result<Vec<NotebookItem>, String> {
    if !root.exists() {
        return Ok(vec![]);
    }
    fn walk(base: &Path, path: &Path, out: &mut Vec<NotebookItem>) -> Result<(), String> {
        for item in std::fs::read_dir(path).map_err(|e| e.to_string())? {
            let item = item.map_err(|e| e.to_string())?;
            let meta = std::fs::symlink_metadata(item.path()).map_err(|e| e.to_string())?;
            if meta.file_type().is_symlink() {
                continue;
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if meta.file_attributes() & 0x400 != 0 {
                    continue;
                }
            }
            if meta.is_dir() {
                continue;
            } else if item
                .path()
                .extension()
                .is_some_and(|v| v.eq_ignore_ascii_case("ipynb"))
            {
                let name = item
                    .path()
                    .strip_prefix(base)
                    .map_err(|e| e.to_string())?
                    .to_string_lossy()
                    .replace('\\', "/");
                let modified = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|t| t.as_secs() as i64)
                    .unwrap_or(0);
                out.push(NotebookItem {
                    notebook: Notebook(name),
                    modified,
                });
            }
            if out.len() > 10000 {
                return Err("研究文件过多，请缩小研究保存目录".into());
            }
        }
        Ok(())
    }
    let mut out = vec![];
    walk(root, root, &mut out)?;
    out.sort_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| a.notebook.0.cmp(&b.notebook.0))
    });
    Ok(out)
}
#[path = "research_view.rs"]
mod research_view;

#[derive(Debug, Clone)]
pub enum Msg {
    Search(String),
    OpenDirectory,
    Select(crate::catalog::Select),
    Sort(crate::catalog::SortBy),
    List,
    ListSaved(Result<(), String>),
    Refresh,
    Listed(Result<Vec<NotebookItem>, String>),
    Delete(Notebook),
    DeleteMany(Vec<Notebook>, crate::deletion::Mode),
    Deleted(crate::deletion::Outcome),
    Close,
    CloseSaved(Result<(), String>),
    New,
    Open(Notebook),
    BeginRename,
    RenameText(String),
    Rename,
    CancelRename,
    Renamed(String, String, Result<(), String>),
    Started(u64, Result<Arc<Session>, String>),
    Stop,
    Stopped,
    Embed(Result<(), String>),
    Command(&'static str),
}

#[derive(Default)]
pub struct State {
    pub(crate) deleting: bool,
    viewing: bool,
    closing: bool,
    listing: bool,
    items: Vec<NotebookItem>,
    deleted: Vec<crate::deletion::Entry>,
    pub(crate) sort: crate::catalog::Sort,
    selection: crate::catalog::Selection,
    search: String,
    pub session: Option<Arc<Session>>,
    pub error: Option<String>,
    notebook: Option<Notebook>,
    directory: Option<PathBuf>,
    busy: bool,
    start_job: Option<iced::task::Handle>,
    generation: u64,
    renaming: bool,
    rename_text: String,
    rename_pending: bool,
}

impl State {
    pub fn heading(&self) -> (&'static str, String) {
        if self.viewing {
            (
                "研究",
                self.notebook
                    .as_ref()
                    .map(|n| n.filename().to_owned())
                    .unwrap_or_default(),
            )
        } else {
            ("研究列表", format!("{} 个文档", self.items.len()))
        }
    }
    fn configured_directory() -> PathBuf {
        Self::directory_from_settings(&crate::settings::Settings::load())
    }
    fn directory_from_settings(settings: &crate::settings::Settings) -> PathBuf {
        settings.directory(crate::settings::SaveDirectory::Notebook)
    }
    fn current_directory(&self) -> PathBuf {
        self.directory.clone().unwrap_or_else(|| {
            crate::settings::Settings::load().directory(crate::settings::SaveDirectory::Notebook)
        })
    }

    pub fn directory_pending(&self, configured: &Path) -> bool {
        self.directory
            .as_ref()
            .is_some_and(|current| current != configured)
    }

    pub fn shutdown(&mut self) -> Task<()> {
        self.start_job.take();
        self.generation += 1;
        let session = self.session.take();
        Task::perform(
            async move {
                if let Some(session) = session {
                    stop(session).await;
                }
            },
            |_| (),
        )
    }
    pub fn resume(&mut self) -> Task<Message> {
        self.update(Msg::List)
    }
    pub(crate) fn upgrade_busy(&self) -> bool {
        self.running() || self.busy || self.start_job.is_some() || self.closing
    }
    pub fn running(&self) -> bool {
        self.session.is_some()
    }
    pub fn can_embed(&self) -> bool {
        self.viewing && (self.error.is_none() || self.renaming)
    }
    pub fn is_renaming(&self) -> bool {
        self.renaming
    }
    pub fn update(&mut self, msg: Msg) -> Task<Message> {
        match msg {
            Msg::Search(query) => {
                self.search = query;
                self.selection.update(crate::catalog::Select::Clear);
            }
            Msg::OpenDirectory => {
                let directory = Self::configured_directory();
                if let Err(error) = std::fs::create_dir_all(&directory)
                    .map_err(|e| e.to_string())
                    .and_then(|_| crate::script::open_directory(&directory))
                {
                    self.error = Some(format!("打开研究目录失败：{error}"));
                }
            }
            Msg::Select(action) => self.selection.update(action),
            Msg::Sort(by) => self.sort.select(by),
            Msg::List => {
                if self.closing {
                    return Task::none();
                }
                if self.viewing && self.running() {
                    self.closing = true;
                    return save_in_view(
                        self.notebook
                            .as_ref()
                            .map(|n| n.filename().to_owned())
                            .unwrap_or_default(),
                    )
                    .map(|r| Message::Jupyter(Msg::ListSaved(r)));
                }
                self.viewing = false;
                return self.update(Msg::Refresh);
            }
            Msg::ListSaved(r) => {
                self.closing = false;
                match r {
                    Ok(()) => {
                        self.viewing = false;
                        return self.update(Msg::Refresh);
                    }
                    Err(e) => self.error = Some(format!("未离开文档，保存失败：{e}")),
                }
            }
            Msg::Refresh => {
                if self.listing {
                    return Task::none();
                }
                self.listing = true;
                let directory = self.current_directory();
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || notebook_items(&directory))
                            .await
                            .map_err(|e| e.to_string())?
                    },
                    |r| Message::Jupyter(Msg::Listed(r)),
                );
            }
            Msg::Listed(r) => {
                self.listing = false;
                self.deleted = crate::deletion::entries("research");
                match r {
                    Ok(items) => self.items = items,
                    Err(e) => self.error = Some(e),
                }
            }
            Msg::Delete(notebook) => {
                return self.update(Msg::DeleteMany(
                    vec![notebook],
                    crate::deletion::Mode::Recycle,
                ));
            }
            Msg::DeleteMany(notebooks, mode) => {
                if self.deleting {
                    return Task::none();
                }
                if notebooks.iter().any(|n| self.notebook.as_ref() == Some(n)) {
                    self.error = Some("请先保存并关闭该研究文档，再删除".into());
                    return Task::none();
                }
                let root = self.current_directory();
                let plans = notebooks
                    .iter()
                    .map(|notebook| crate::deletion::Plan {
                        label: notebook.filename().to_owned(),
                        targets: vec![root.join(notebook.filename())],
                        selected_keys: vec![crate::catalog::key(0, notebook.filename())],
                        ..Default::default()
                    })
                    .collect();
                self.deleting = true;
                return Task::perform(
                    crate::deletion::execute("research", plans, vec![root], mode),
                    |result| Message::Jupyter(Msg::Deleted(result)),
                );
            }
            Msg::Deleted(result) => {
                self.deleting = false;
                match result {
                    Ok((_, keys)) => {
                        self.items.retain(|i| {
                            !keys.contains(&crate::catalog::key(0, i.notebook.filename()))
                        });
                        for key in keys {
                            self.selection.remove(key);
                        }
                        self.error = None;
                    }
                    Err(e) => self.error = Some(e),
                }
                return self.update(Msg::Refresh);
            }

            Msg::Close if !self.closing && !self.rename_pending => {
                if self.running() {
                    self.closing = true;
                    return save_in_view(
                        self.notebook
                            .as_ref()
                            .map(|n| n.filename().to_owned())
                            .unwrap_or_default(),
                    )
                    .map(|r| Message::Jupyter(Msg::CloseSaved(r)));
                }
                self.notebook = None;
                self.viewing = false;
                return self.update(Msg::Refresh);
            }
            Msg::CloseSaved(r) => {
                self.closing = false;
                match r {
                    Ok(()) => {
                        self.viewing = false;
                        self.notebook = None;
                        let stop = self.update(Msg::Stop);
                        let refresh = self.update(Msg::Refresh);
                        return Task::batch([stop, refresh]);
                    }
                    Err(e) => self.error = Some(format!("文档未关闭，保存失败：{e}")),
                }
            }
            Msg::Command(command) if self.running() => {
                return command_in_view(
                    command,
                    self.notebook
                        .as_ref()
                        .map(|n| n.filename().to_owned())
                        .unwrap_or_default(),
                )
            }
            Msg::BeginRename if self.running() && !self.rename_pending => {
                if let Some(notebook) = &self.notebook {
                    self.rename_text = notebook.filename().trim_end_matches(".ipynb").to_owned();
                    self.renaming = true;
                    self.error = None;
                    return focus_rename_input();
                }
            }
            Msg::RenameText(value) if !self.rename_pending => self.rename_text = value,
            Msg::CancelRename if !self.rename_pending => {
                self.renaming = false;
                self.error = None;
            }
            Msg::Rename if self.renaming && !self.rename_pending => {
                let name = match notebook_name(&self.rename_text) {
                    Ok(name) => name,
                    Err(e) => {
                        self.error = Some(e);
                        return Task::none();
                    }
                };
                if let Some(notebook) = &self.notebook {
                    let old = notebook.filename().to_owned();
                    if name == old {
                        self.renaming = false;
                        return Task::none();
                    }
                    self.rename_pending = true;
                    self.error = None;
                    let target = name.clone();
                    return rename_in_view(old.clone(), name).map(move |result| {
                        Message::Jupyter(Msg::Renamed(old.clone(), target.clone(), result))
                    });
                }
            }
            Msg::Renamed(old, name, result)
                if self.notebook.as_ref().is_some_and(|n| n.filename() == old) =>
            {
                self.rename_pending = false;
                match result {
                    Ok(()) => {
                        self.notebook = Some(Notebook(name));
                        self.renaming = false;
                        self.error = None;
                    }
                    Err(e) => self.error = Some(format!("重命名失败：{e}")),
                }
            }
            Msg::New => {
                let name = format!("未命名-{:08x}.ipynb", rand::random::<u32>());
                if crate::workspace_root().is_some() {
                    let nb = serde_json::json!({"nbformat":4,"nbformat_minor":5,"metadata":{
                        "kernelspec":{"name":"btcquant-python","display_name":"BTCQuant Python 3.12","language":"python"}},
                        "cells":[{"cell_type":"code","id":"start","metadata":{},"execution_count":null,"outputs":[],"source":[]}]});
                    let directory = self.current_directory();
                    let path = directory.join(&name);
                    if let Err(e) =
                        create_once(&path, serde_json::to_string(&nb).unwrap().as_bytes())
                    {
                        self.error = Some(e);
                        return Task::none();
                    }
                    self.directory = Some(directory);
                    return self.update(Msg::Open(Notebook(name)));
                }
            }
            Msg::Open(notebook) => {
                self.viewing = true;
                let directory = self.current_directory();
                self.directory = Some(directory.clone());
                self.notebook = Some(notebook);
                self.renaming = false;
                self.error = None;
                if self.session.is_none() && !self.busy {
                    self.busy = true;
                    self.error = None;
                    self.generation += 1;
                    let id = self.generation;
                    let (task, handle) = Task::perform(start(directory), move |r| {
                        Message::Jupyter(Msg::Started(id, r))
                    })
                    .abortable();
                    self.start_job = Some(handle.abort_on_drop());
                    return task;
                }
            }
            Msg::Started(id, result) if id == self.generation => {
                self.start_job.take();
                self.busy = false;
                match result {
                    Ok(session) => self.session = Some(session),
                    Err(e) => self.error = Some(e),
                }
            }
            Msg::Stop => {
                self.generation += 1;
                self.start_job.take();
                if let Some(session) = self.session.take() {
                    self.busy = true;
                    return Task::perform(stop(session), |_| Message::Jupyter(Msg::Stopped));
                }
                self.busy = false;
            }
            Msg::Stopped => self.busy = false,
            Msg::Embed(Err(error)) => self.error = Some(format!("Notebook 界面加载失败：{error}")),
            _ => {}
        }
        Task::none()
    }
    pub fn poll(&mut self) {
        let exited = self.session.as_ref().is_some_and(|s| {
            s.child
                .lock()
                .ok()
                .and_then(|mut c| c.try_wait().ok())
                .flatten()
                .is_some()
        });
        if exited {
            self.session = None;
            self.error = Some("Jupyter 已退出，可重新启动。".into());
        }
    }
    pub fn url(&self) -> Option<String> {
        // 列表只隐藏 WebView，保留文档上下文供保存并关闭；关闭会移除 session。
        let notebook = self.notebook.as_ref()?;
        self.session.as_ref().map(|s| {
            let mut url = reqwest::Url::parse(&s.base).expect("本地 Jupyter URL");
            url.path_segments_mut()
                .unwrap()
                .extend(["doc", "tree", notebook.filename()]);
            url.query_pairs_mut().append_pair("token", &s.token);
            url.to_string()
        })
    }
    pub fn view(&self, tz: i32, width: f32) -> Element<'_, Message> {
        if !self.viewing {
            return self.list_view(tz, width);
        }
        let Some(notebook) = self.notebook.as_ref() else {
            return crate::ui::file_start(
                "Notebook · .ipynb",
                Message::Jupyter(Msg::New),
                Message::Jupyter(Msg::OpenDirectory),
                self.error.as_deref(),
            );
        };
        let file: Element<Message> = if self.renaming {
            row![
                text_input("文件名", &self.rename_text)
                    .id(text_input::Id::new("notebook-filename"))
                    .size(12)
                    .padding([3, 6])
                    .style(|theme, status| {
                        let mut style = text_input::default(theme, status);
                        style.background = th::bg().into();
                        style.border.color = if matches!(status, text_input::Status::Focused) {
                            th::accent()
                        } else {
                            th::border()
                        };
                        style.border.radius = 4.0.into();
                        style.value = th::text();
                        style
                    })
                    .on_input_maybe(
                        (!self.rename_pending).then_some(|s| Message::Jupyter(Msg::RenameText(s)))
                    )
                    .on_submit(Message::Jupyter(Msg::Rename))
                    .width(240),
                motion::button(
                    text(if self.rename_pending {
                        "保存中…"
                    } else {
                        "确定"
                    })
                    .size(11),
                    Tone::Primary,
                )
                .on_press_maybe((!self.rename_pending).then_some(Message::Jupyter(Msg::Rename))),
                motion::button(text("取消").size(11), Tone::Ghost).on_press_maybe(
                    (!self.rename_pending).then_some(Message::Jupyter(Msg::CancelRename))
                ),
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .into()
        } else {
            tooltip(
                motion::button(text(notebook.filename()).size(12), Tone::Ghost)
                    .padding([3, 0])
                    .on_press(Message::Jupyter(Msg::BeginRename)),
                text("点击重命名").size(11),
                tooltip::Position::Bottom,
            )
            .into()
        };
        let error_badge: Element<Message> =
            if let Some(error) = self.error.as_ref().filter(|_| self.renaming) {
                tooltip(
                    text("重命名失败").size(11).color(th::down()),
                    text(error).size(11).width(360),
                    tooltip::Position::Bottom,
                )
                .into()
            } else {
                Space::new(0, 0).into()
            };
        let toolbar = row![
            crate::catalog::back("返回研究列表", Message::Jupyter(Msg::List)),
            file,
            error_badge,
            horizontal_space(),
            motion::button(text("新建").size(11), Tone::Ghost)
                .on_press_maybe((!self.rename_pending).then_some(Message::Jupyter(Msg::New))),
            text(if self.busy {
                "启动中…"
            } else if self.running() {
                "Python 已就绪"
            } else {
                "环境未启动"
            })
            .size(10)
            .color(if self.running() { th::up() } else { th::dim() }),
            motion::button(text("保存").size(11), Tone::Ghost).on_press_maybe(
                self.running()
                    .then_some(Message::Jupyter(Msg::Command("docmanager:save")))
            ),
            motion::button(text("运行单元").size(11), Tone::Primary).on_press_maybe(
                self.running().then_some(Message::Jupyter(Msg::Command(
                    "notebook:run-cell-and-select-next"
                )))
            ),
            motion::button(text("中断").size(11), Tone::Ghost).on_press_maybe(
                self.running()
                    .then_some(Message::Jupyter(Msg::Command("notebook:interrupt-kernel")))
            ),
        ]
        .spacing(10)
        .align_y(Alignment::Center);
        let header = container(toolbar)
            .padding([4, 12])
            .width(Fill)
            .height(TOOLBAR_H)
            .style(|_| container::Style {
                background: Some(th::panel().into()),
                ..Default::default()
            });
        let body: Element<Message> =
            if let Some(error) = self.error.as_ref().filter(|_| !self.renaming) {
                container(
                    column![
                        text(error).size(12).color(th::down()),
                        text("依赖安装 / 修复：.\\env\\install-runtime.ps1")
                            .size(12)
                            .color(th::dim()),
                        button("重试").on_press(Message::Jupyter(Msg::Open(notebook.clone())))
                    ]
                    .spacing(12),
                )
                .padding(24)
                .into()
            } else if !self.running() {
                let status: Element<Message> = if self.busy {
                    row![
                        motion::spinner(),
                        text("正在打开…").size(12).color(th::dim())
                    ]
                    .spacing(10)
                    .align_y(Alignment::Center)
                    .into()
                } else {
                    motion::button(text("启动研究环境").size(12), Tone::Primary)
                        .on_press(Message::Jupyter(Msg::Open(notebook.clone())))
                        .into()
                };
                container(status).padding(24).into()
            } else {
                Space::new(Fill, Fill).into()
            };
        column![header, body].width(Fill).height(Fill).into()
    }
}

pub struct Session {
    child: Mutex<Child>,
    base: String,
    token: String,
}
impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JupyterSession")
            .field("base", &self.base)
            .finish_non_exhaustive()
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        if let Ok(child) = self.child.get_mut() {
            if matches!(child.try_wait(), Ok(None)) {
                #[cfg(windows)]
                {
                    use std::os::windows::process::CommandExt;
                    let _ = Command::new("taskkill.exe")
                        .args(["/PID", &child.id().to_string(), "/T", "/F"])
                        .creation_flags(0x08000000)
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                }
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

fn create_once(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    std::fs::create_dir_all(path.parent().ok_or("文件缺少父目录")?).map_err(|e| e.to_string())?;
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(mut file) => file.write_all(bytes).map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

pub fn prepare(root: &Path, python: &Path) -> Result<(), String> {
    let kernel = serde_json::json!({
        "argv": [python, "-m", "ipykernel_launcher", "-f", "{connection_file}"],
        "display_name": "BTCQuant Python 3.12", "language": "python",
    });
    let kernel_path = root.join("runtime/jupyter/data/kernels/btcquant-python/kernel.json");
    std::fs::create_dir_all(kernel_path.parent().unwrap()).map_err(|e| e.to_string())?;
    std::fs::write(kernel_path, serde_json::to_vec_pretty(&kernel).unwrap())
        .map_err(|e| e.to_string())?;
    create_once(&root.join("runtime/jupyter/lab-settings/@jupyterlab/apputils-extension/themes.jupyterlab-settings"),
        br#"{"theme":"JupyterLab Dark"}"#)?;
    create_once(&root.join("runtime/jupyter/lab-settings/@jupyterlab/apputils-extension/notification.jupyterlab-settings"),
        br#"{"fetchNews":"false","checkForUpdates":false}"#)?;
    for folder in [
        "runtime/jupyter/config",
        "runtime/jupyter/runtime",
        "runtime/backtests",
        "runtime/jupyter/lab-workspaces",
        "logs",
    ] {
        std::fs::create_dir_all(root.join(folder)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn available_port() -> Result<u16, String> {
    // Windows 的动态端口范围可被系统配置为包含 6000 等浏览器禁用端口。
    // 使用私有动态端口范围，避免服务已启动却被 WebView2 拒绝访问。
    for _ in 0..32 {
        let port = 49152 + rand::random::<u16>() % 16384;
        if let Ok(listener) = std::net::TcpListener::bind(("127.0.0.1", port)) {
            return listener
                .local_addr()
                .map(|a| a.port())
                .map_err(|e| e.to_string());
        }
    }
    Err("没有可用于 Notebook 的本地端口，请稍后重试".into())
}

pub async fn start(directory: PathBuf) -> Result<Arc<Session>, String> {
    let root = crate::workspace_root().ok_or("无法定位工作目录")?;
    let python = crate::python_path().ok_or("内置 Python 未安装")?;
    prepare(&root, &python)?;
    std::fs::create_dir_all(&directory).map_err(|e| format!("无法创建 Notebook 目录：{e}"))?;
    let port = available_port()?;
    let mut random = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut random);
    let token: String = random.iter().map(|b| format!("{b:02x}")).collect();
    let log = std::fs::File::create(crate::data::root().join("logs/system/jupyter.log"))
        .map_err(|e| e.to_string())?;
    let mut command = Command::new(python);
    command
        .args([
            "-m",
            "jupyterlab",
            "--no-browser",
            "--ServerApp.ip=127.0.0.1",
            "--ServerApp.port_retries=0",
            "--LabApp.expose_app_in_browser=True",
        ])
        .arg(format!("--ServerApp.port={port}"))
        .arg(format!("--ServerApp.root_dir={}", directory.display()))
        .current_dir(&directory)
        .env("JUPYTER_TOKEN", &token)
        .env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONPATH", root.join("python"))
        .env("PYTHONNOUSERSITE", "1")
        .env("BTCQUANT_API", crate::base())
        .env("BTCQUANT_REPORTS", crate::data::root().join("backtests"))
        .env("BTCQ_DATA_DIR", crate::data::root())
        .env("JUPYTER_CONFIG_DIR", root.join("runtime/jupyter/config"))
        .env("JUPYTER_DATA_DIR", root.join("runtime/jupyter/data"))
        .env("JUPYTER_RUNTIME_DIR", root.join("runtime/jupyter/runtime"))
        .env(
            "JUPYTERLAB_SETTINGS_DIR",
            root.join("runtime/jupyter/lab-settings"),
        )
        .env(
            "JUPYTERLAB_WORKSPACES_DIR",
            root.join("runtime/jupyter/lab-workspaces"),
        )
        .stdin(Stdio::null())
        .stderr(log.try_clone().map_err(|e| e.to_string())?)
        .stdout(log);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let session = Arc::new(Session {
        child: Mutex::new(
            command
                .spawn()
                .map_err(|e| format!("启动 Jupyter 失败：{e}"))?,
        ),
        base: format!("http://127.0.0.1:{port}"),
        token,
    });
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(1))
        .build()
        .map_err(|e| e.to_string())?;
    for _ in 0..120 {
        if session
            .child
            .lock()
            .map_err(|e| e.to_string())?
            .try_wait()
            .map_err(|e| e.to_string())?
            .is_some()
        {
            return Err("Jupyter 启动失败，请检查 logs/jupyter.log 或运行 env\\install-runtime.ps1 修复依赖。".into());
        }
        if let Ok(response) = client
            .get(format!("{}/api", session.base))
            .bearer_auth(&session.token)
            .send()
            .await
        {
            if response.status().is_success() {
                return Ok(session);
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    Err("Jupyter 启动超时，请检查 logs/jupyter.log。".into())
}

async fn stop(session: Arc<Session>) {
    if let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(2))
        .build()
    {
        let _ = client
            .post(format!("{}/api/shutdown", session.base))
            .bearer_auth(&session.token)
            .send()
            .await;
    }
    for _ in 0..20 {
        if session
            .child
            .lock()
            .ok()
            .and_then(|mut c| c.try_wait().ok())
            .flatten()
            .is_some()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

pub fn save_selection(selection: &crate::model::Selection) -> Result<(), String> {
    let path = crate::data::root().join("research/chart_selection.json");
    std::fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
    std::fs::write(path, serde_json::to_vec_pretty(&serde_json::json!({
        "inst": selection.inst, "timeframe": selection.tf, "start": crate::fmt::iso8601(selection.from), "end": crate::fmt::iso8601(selection.to),
    })).unwrap()).map_err(|e| e.to_string())
}

#[derive(Clone)]
pub struct Embed {
    pub visible: bool,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub url: Option<String>,
    pub profile: PathBuf,
    pub font_size: u16,
    pub autosave_secs: u64,
    pub light: bool,
}

fn notebook_name(input: &str) -> Result<String, String> {
    let name = input.trim();
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.ends_with('.')
        || name
            .chars()
            .any(|c| c.is_control() || "/\\:*?\"<>|".contains(c))
    {
        return Err("文件名不能为空，也不能包含路径或特殊字符".into());
    }
    let base = if name.to_ascii_lowercase().ends_with(".ipynb") {
        &name[..name.len() - 6]
    } else {
        name
    };
    let prefix = base.split('.').next().unwrap_or("").to_ascii_uppercase();
    if base.is_empty()
        || ["CON", "PRN", "AUX", "NUL"].contains(&prefix.as_str())
        || ((prefix.starts_with("COM") || prefix.starts_with("LPT"))
            && prefix.len() == 4
            && matches!(prefix.as_bytes()[3], b'1'..=b'9'))
    {
        return Err("此文件名是 Windows 保留名称，请换一个名称".into());
    }
    Ok(format!("{base}.ipynb"))
}

#[cfg(windows)]
struct Embedded {
    webview: wry::WebView,
    _context: wry::WebContext,
    url: String,
}
#[cfg(windows)]
struct RenameRequest {
    nonce: String,
    reply: tokio::sync::oneshot::Sender<Result<(), String>>,
}
#[cfg(windows)]
thread_local! {
    static VIEW: std::cell::RefCell<Option<Embedded>> = const { std::cell::RefCell::new(None) };
    static RENAME: std::cell::RefCell<Option<RenameRequest>> = const { std::cell::RefCell::new(None) };
    static SAVE: std::cell::RefCell<Option<RenameRequest>> = const { std::cell::RefCell::new(None) };
}

#[cfg(windows)]
fn focus_rename_input() -> Task<Message> {
    iced::window::get_oldest()
        .and_then(|id| {
            iced::window::run_with_handle(id, |_| {
                VIEW.with(|view| {
                    if let Some(view) = view.borrow().as_ref() {
                        // WebView2 保留键盘焦点；编辑原生文件名时交还给 Iced。
                        let _ = view.webview.focus_parent();
                    }
                });
            })
        })
        .then(|_| {
            text_input::focus(text_input::Id::new("notebook-filename")).chain(
                text_input::select_all(text_input::Id::new("notebook-filename")),
            )
        })
}

#[cfg(not(windows))]
fn focus_rename_input() -> Task<Message> {
    text_input::focus(text_input::Id::new("notebook-filename")).chain(text_input::select_all(
        text_input::Id::new("notebook-filename"),
    ))
}

#[cfg(windows)]
fn rename_in_view(old: String, name: String) -> Task<Result<(), String>> {
    iced::window::get_oldest().and_then(move |id| {
        let old = old.clone();
        let name = name.clone();
        iced::window::run_with_handle(id, move |_| {
            let (reply, receive) = tokio::sync::oneshot::channel();
            let nonce = format!("{:016x}", rand::random::<u64>());
            RENAME.with(|pending| *pending.borrow_mut() = Some(RenameRequest { nonce: nonce.clone(), reply }));
            let name_json = serde_json::to_string(&name).unwrap();
            let path_json = serde_json::to_string(&old).unwrap();
            let nonce_json = serde_json::to_string(&nonce).unwrap();
            let javascript = format!(r#"
                (async () => {{
                    const nonce = {nonce_json}, name = {name_json}, path = {path_json};
                    try {{
                        const shell = window.jupyterapp?.shell;
                        // 刚打开文件、尚未点击单元格时 currentWidget 可能为空。
                        const panel = Array.from(shell?.widgets('main') ?? [])
                            .find(widget => widget.context?.path === path);
                        const context = panel?.context;
                        if (!context) throw new Error('没有打开的 Notebook');
                        await context.ready;
                        await context.save();
                        await context.rename(name);
                        const url = new URL(window.location.href);
                        const parts = url.pathname.split('/');
                        parts[parts.length-1] = encodeURIComponent(name);
                        url.pathname = parts.join('/');
                        window.history.replaceState(null, '', url.toString());
                        window.ipc.postMessage(JSON.stringify({{ kind:'rename', nonce, ok:true, name }}));
                    }} catch (error) {{
                        window.ipc.postMessage(JSON.stringify({{ kind:'rename', nonce, ok:false, error:String(error.message || error) }}));
                    }}
                }})();
            "#);
            let result = VIEW.with(|view| match view.borrow().as_ref() {
                Some(view) => view.webview.evaluate_script(&javascript).map_err(|e| e.to_string()),
                None => Err("Notebook 尚未就绪".into()),
            });
            if let Err(error) = result { RENAME.with(|pending| { if let Some(pending) = pending.borrow_mut().take() { let _ = pending.reply.send(Err(error)); } }); }
            receive
        })
    }).then(|receive| Task::perform(async move {
        tokio::time::timeout(Duration::from_secs(30), receive).await
            .map_err(|_| "重命名超时，请确认 Notebook 已保存后重试".to_string())?
            .map_err(|_| "Notebook 已关闭".to_string())?
    }, |result| result))
}

#[cfg(windows)]
fn save_in_view(old: String) -> Task<Result<(), String>> {
    iced::window::get_oldest().and_then(move |id| {
        let old = old.clone();
        iced::window::run_with_handle(id, move |_| {
            let (reply, receive) = tokio::sync::oneshot::channel();
            let nonce = format!("{:016x}", rand::random::<u64>());
            SAVE.with(|pending| *pending.borrow_mut() = Some(RenameRequest { nonce: nonce.clone(), reply }));
            let path_json = serde_json::to_string(&old).unwrap();
            let nonce_json = serde_json::to_string(&nonce).unwrap();
            let javascript = format!(r#"
                (async () => {{
                    const nonce = {nonce_json}, path = {path_json};
                    try {{
                        const shell = window.jupyterapp?.shell;
                        // 刚打开文件、尚未点击单元格时 currentWidget 可能为空。
                        const panel = Array.from(shell?.widgets('main') ?? [])
                            .find(widget => widget.context?.path === path);
                        const context = panel?.context;
                        if (!context) throw new Error('没有打开的 Notebook');
                        await context.ready;
                        await context.save();
                        window.ipc.postMessage(JSON.stringify({{ kind:'save', nonce, ok:true }}));
                    }} catch (error) {{
                        window.ipc.postMessage(JSON.stringify({{ kind:'save', nonce, ok:false, error:String(error.message || error) }}));
                    }}
                }})();
            "#);
            let result = VIEW.with(|view| match view.borrow().as_ref() {
                Some(view) => view.webview.evaluate_script(&javascript).map_err(|e| e.to_string()),
                None => Err("Notebook 尚未就绪".into()),
            });
            if let Err(error) = result { SAVE.with(|pending| { if let Some(pending) = pending.borrow_mut().take() { let _ = pending.reply.send(Err(error)); } }); }
            receive
        })
    }).then(|receive| Task::perform(async move {
        tokio::time::timeout(Duration::from_secs(30), receive).await
            .map_err(|_| "保存超时，文档保持打开，请重试".to_string())?
            .map_err(|_| "Notebook 已关闭".to_string())?
    }, |result| result))
}

#[cfg(not(windows))]
fn save_in_view(_: String) -> Task<Result<(), String>> {
    Task::done(Err("当前平台暂不支持".into()))
}

#[cfg(not(windows))]
fn rename_in_view(_: String, _: String) -> Task<Result<(), String>> {
    Task::done(Err("当前平台暂不支持".into()))
}

#[cfg(windows)]
fn frontend_message(body: &str) {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(body) else {
        return;
    };
    if value["kind"] == "save" {
        SAVE.with(|slot| {
            let mut slot = slot.borrow_mut();
            if !slot
                .as_ref()
                .is_some_and(|r| Some(r.nonce.as_str()) == value["nonce"].as_str())
            {
                return;
            }
            if let Some(request) = slot.take() {
                let result = if value["ok"] == true {
                    Ok(())
                } else {
                    Err(value["error"].as_str().unwrap_or("保存失败").into())
                };
                let _ = request.reply.send(result);
            }
        });
        return;
    }
    if value["kind"] != "rename" {
        return;
    }
    RENAME.with(|slot| {
        let mut slot = slot.borrow_mut();
        if !slot
            .as_ref()
            .is_some_and(|pending| Some(pending.nonce.as_str()) == value["nonce"].as_str())
        {
            return;
        }
        let Some(pending) = slot.take() else {
            return;
        };
        let result = if value["ok"].as_bool() == Some(true) {
            if let Some(name) = value["name"].as_str() {
                VIEW.with(|view| {
                    if let Some(view) = view.borrow_mut().as_mut() {
                        if let Ok(mut url) = reqwest::Url::parse(&view.url) {
                            if let Ok(mut segments) = url.path_segments_mut() {
                                segments.pop().push(name);
                            }
                            view.url = url.to_string();
                        }
                    }
                });
            }
            Ok(())
        } else {
            Err(value["error"].as_str().unwrap_or("重命名失败").to_owned())
        };
        let _ = pending.reply.send(result);
    });
}

pub fn embed(request: Embed) -> Task<Message> {
    iced::window::get_oldest().and_then(move |id| {
        let request = request.clone();
        iced::window::run_with_handle(id, move |handle| embed_on_main(handle, request))
            .map(|result| Message::Jupyter(Msg::Embed(result)))
    })
}

fn command_in_view(command: &'static str, path: String) -> Task<Message> {
    iced::window::get_oldest().and_then(move |id| {
        let path = path.clone();
        iced::window::run_with_handle(id, move |_| {
        #[cfg(windows)] {
            let command = serde_json::to_string(command).unwrap();
            let path = serde_json::to_string(&path).unwrap();
            VIEW.with(|view| match view.borrow().as_ref() {
                Some(v) => v.webview.evaluate_script(&format!("void (async () => {{ const app = window.jupyterapp; await app?.restored; const panel = Array.from(app?.shell?.widgets('main') ?? []).find(w => w.context?.path === {path}); if (panel) app.shell.activateById(panel.id); await app?.commands.execute({command}); }})().catch(console.error);")).map_err(|e| e.to_string()),
                None => Err("Notebook 尚未就绪".into()),
            })
        }
        #[cfg(not(windows))] { let _ = (command, path); Err("当前平台暂不支持".into()) }
    }).map(|r| Message::Jupyter(Msg::Embed(r))) })
}

#[cfg(windows)]
fn embed_on_main(
    handle: iced::window::raw_window_handle::WindowHandle<'_>,
    request: Embed,
) -> Result<(), String> {
    use wry::{
        dpi::{LogicalPosition, LogicalSize},
        Rect, WebContext, WebViewBuilder,
    };
    VIEW.with(|slot| {
        let mut view = slot.borrow_mut();
        let preferences = serde_json::json!({
            "fontSize": request.font_size, "autosave": request.autosave_secs,
            "theme": if request.light { "JupyterLab Light" } else { "JupyterLab Dark" },
        });
        let bounds = Rect {
            position: LogicalPosition::new(request.x, request.y).into(),
            size: LogicalSize::new(request.width.max(1.0), request.height.max(1.0)).into(),
        };
        if !request.visible {
            if let Some(v) = view.as_ref() {
                v.webview.set_visible(false).map_err(|e| e.to_string())?;
            }
            if request.url.is_none() {
                *view = None;
            }
            return Ok(());
        }
        let url = request.url.ok_or("Jupyter 尚未启动")?;
        if view.is_none() {
            let mut context = WebContext::new(Some(request.profile));
            let origin = reqwest::Url::parse(&url).map_err(|e| e.to_string())?.origin().ascii_serialization() + "/";
            let webview = WebViewBuilder::new_with_web_context(&mut context)
                .with_url(&url)
                .with_ipc_handler(|request| frontend_message(request.body()))
                .with_bounds(bounds)
                .with_initialization_script(&format!("window.__btcquantPreferences = {preferences};\n{}", include_str!("notebook.js")))
                .with_navigation_handler(move |target| {
                    target.starts_with(&origin) || target == "about:blank"
                })
                .build_as_child(&handle)
                .map_err(|e| e.to_string())?;
            *view = Some(Embedded {
                webview,
                _context: context,
                url,
            });
        } else if let Some(v) = view.as_mut() {
            v.webview.set_bounds(bounds).map_err(|e| e.to_string())?;
            v.webview.set_visible(true).map_err(|e| e.to_string())?;
            if v.url != url {
                v.webview.load_url(&url).map_err(|e| e.to_string())?;
                v.url = url;
            }
        }
        if let Some(v) = view.as_ref() {
            v.webview.evaluate_script(&format!("window.__btcquantPreferences = {preferences}; window.__btcquantApplyPreferences?.();")).map_err(|e| e.to_string())?;
        }
        Ok(())
    })
}

#[cfg(not(windows))]
fn embed_on_main(
    _: iced::window::raw_window_handle::WindowHandle<'_>,
    _: Embed,
) -> Result<(), String> {
    Err("内嵌 Notebook 当前支持 Windows。".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn research_search_clears_hidden_selection_and_directory_button_uses_settings() {
        let mut state = State::default();
        state.directory = Some(PathBuf::from("old-session-directory"));
        state.selection.update(crate::catalog::Select::Toggle(42));
        let _ = state.update(Msg::Search("研究".into()));
        assert!(!state.selection.has(42));
        assert_eq!(state.search, "研究");
        let mut settings = crate::settings::Settings::default();
        settings.notebook_dir = Some(PathBuf::from("configured-directory"));
        assert_eq!(
            State::directory_from_settings(&settings),
            PathBuf::from("configured-directory")
        );
        assert_eq!(
            state.directory,
            Some(PathBuf::from("old-session-directory"))
        );
    }

    #[test]
    fn notebook_ports_are_in_the_browser_safe_dynamic_range() {
        for _ in 0..8 {
            assert!(available_port().unwrap() >= 49152);
        }
    }

    #[test]
    fn new_and_existing_notebooks_use_bound_directory_without_copying_files() {
        let root =
            std::env::temp_dir().join(format!("btcq-notebooks-{:016x}", rand::random::<u64>()));
        let directory = root.join("研究 notebook");
        let mut state = State {
            directory: Some(directory.clone()),
            ..State::default()
        };
        let _ = state.update(Msg::New);
        let first = directory.join(state.notebook.as_ref().unwrap().filename());
        let bytes = std::fs::read(&first).unwrap();
        let notebook: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(notebook["nbformat"], 4);
        let existing = directory.join("已有研究.ipynb");
        std::fs::write(&existing, &bytes).unwrap();
        let external = root.join("外部原文件.ipynb");
        std::fs::write(&external, &bytes).unwrap();
        let _ = state.update(Msg::Open(Notebook("已有研究.ipynb".into())));
        assert_eq!(
            state.notebook.as_ref().unwrap().filename(),
            "已有研究.ipynb"
        );
        assert_eq!(std::fs::read(&existing).unwrap(), bytes);
        assert_eq!(std::fs::read(&external).unwrap(), bytes);
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 2);
        assert!(state.directory_pending(&root.join("新目录")));
        assert!(!state.directory_pending(&directory));
        drop(state);
        assert!(root
            .canonicalize()
            .unwrap()
            .starts_with(std::env::temp_dir().canonicalize().unwrap()));
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn rename_names_are_valid_windows_notebook_filenames() {
        assert_eq!(
            notebook_name("  趋势研究 v2  ").unwrap(),
            "趋势研究 v2.ipynb"
        );
        assert_eq!(notebook_name("Study.IPYNB").unwrap(), "Study.ipynb");
        for invalid in [
            "",
            ".",
            "..",
            ".ipynb",
            "../other",
            "a/b",
            "a\\b",
            "a:b",
            "a?",
            "CON",
            "con.ipynb",
            "LPT1",
            "COM9.ipynb",
            "trailing.",
        ] {
            assert!(notebook_name(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn rename_failure_keeps_the_original_document() {
        let mut state = State::default();
        state.notebook = Some(Notebook("old.ipynb".into()));
        state.renaming = true;
        state.rename_pending = true;
        let _ = state.update(Msg::Renamed(
            "old.ipynb".into(),
            "new.ipynb".into(),
            Err("already exists".into()),
        ));
        assert_eq!(state.notebook.as_ref().unwrap().filename(), "old.ipynb");
        assert!(!state.rename_pending);
        let _ = state.update(Msg::Renamed("old.ipynb".into(), "new.ipynb".into(), Ok(())));
        assert_eq!(state.notebook.as_ref().unwrap().filename(), "new.ipynb");
        assert!(!state.renaming);
    }
    #[test]
    fn entering_an_empty_workspace_does_not_start_jupyter() {
        let mut state = State::default();
        let _ = state.resume();
        assert!(state.notebook.is_none());
        assert!(state.session.is_none());
        assert!(state.start_job.is_none());
        assert!(!state.busy);
        assert!(state.url().is_none());
    }
    #[test]
    fn list_and_close_wait_for_save_and_preserve_the_document_on_failure() {
        let mut state = State::default();
        state.viewing = true;
        state.notebook = Some(Notebook("edited.ipynb".into()));
        state.closing = true;
        let _ = state.update(Msg::ListSaved(Err("disk full".into())));
        assert!(state.viewing && state.notebook.is_some() && !state.closing);
        assert!(state.error.as_deref().unwrap().contains("disk full"));
        state.closing = true;
        let _ = state.update(Msg::ListSaved(Ok(())));
        assert!(!state.viewing && !state.can_embed());
        assert_eq!(state.notebook.as_ref().unwrap().filename(), "edited.ipynb");
        state.closing = true;
        let _ = state.update(Msg::CloseSaved(Err("save failed".into())));
        assert!(state.notebook.is_some() && !state.closing);
        state.closing = true;
        let _ = state.update(Msg::CloseSaved(Ok(())));
        assert!(state.notebook.is_none() && !state.viewing && state.url().is_none());
    }
    #[cfg(windows)]
    #[test]
    fn save_acknowledgement_must_match_the_current_request() {
        let (reply, mut receive) = tokio::sync::oneshot::channel();
        SAVE.with(|slot| {
            *slot.borrow_mut() = Some(RenameRequest {
                nonce: "current".into(),
                reply,
            })
        });
        frontend_message(r#"{"kind":"save","nonce":"old","ok":true}"#);
        assert!(matches!(
            receive.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        ));
        frontend_message(r#"{"kind":"save","nonce":"current","ok":false,"error":"disk full"}"#);
        assert_eq!(receive.try_recv().unwrap(), Err("disk full".into()));
        SAVE.with(|slot| assert!(slot.borrow().is_none()));
    }
    #[test]
    fn template_copy_never_overwrites_user_notebook() {
        let root = std::env::temp_dir().join(format!("btcq-notebook-{}", rand::random::<u64>()));
        let path = root.join("edited.ipynb");
        create_once(&path, b"original").unwrap();
        create_once(&path, b"replacement").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"original");
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn cancelled_start_cannot_restore_an_old_status() {
        let mut state = State::default();
        state.generation = 2;
        let _ = state.update(Msg::Started(1, Err("old failure".into())));
        assert!(state.error.is_none());
    }
}
