//! Prepare while the app is open. Only hand the installation to the independent
//! worker after an explicit restart and the normal editor / shutdown checks.
use super::{Version, CURRENT};
use std::{
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicU8, Ordering},
        Arc,
    },
};

fn installed() -> Option<PathBuf> {
    if !cfg!(windows) || cfg!(debug_assertions) {
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    let root = exe.parent()?;
    if ![
        "env/installation.json",
        "manifest.json",
        "env/upgrade.py",
        "runtime/python312/python.exe",
    ]
    .iter()
    .all(|p| root.join(p).is_file())
        || std::fs::read_to_string(root.join("VERSION")).ok()?.trim() != CURRENT
    {
        return None;
    }
    Some(root.to_owned())
}

pub(crate) fn supported(v: Version) -> bool {
    installed().is_some() && Version::parse(CURRENT).is_some_and(|old| v > old)
}

fn helper(python: &Path, script: &Path, cwd: &Path) -> Command {
    let mut cmd = Command::new(python);
    cmd.current_dir(cwd)
        .args(["-I", "-B", "-X", "utf8"])
        .arg(script)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    cmd
}

#[derive(Debug)]
pub(crate) struct Prepared {
    work: PathBuf,
    handed_over: AtomicBool,
}

impl Drop for Prepared {
    fn drop(&mut self) {
        if !self.handed_over.load(Ordering::SeqCst) {
            let _ = std::fs::remove_dir_all(&self.work);
        }
    }
}

pub(crate) async fn prepare(v: Version, progress: Arc<AtomicU8>) -> Result<Arc<Prepared>, String> {
    tokio::task::spawn_blocking(move || {
        let root = installed().ok_or("仅支持已安装的 Windows 完整包")?;
        let parent = root.parent().ok_or("无法使用安装目录")?;
        let work = parent.join(format!(".btcq-update-{:032x}", rand::random::<u128>()));
        std::fs::create_dir(&work).map_err(|_| "无法写入安装目录旁的临时文件夹")?;
        let package = Arc::new(Prepared {
            work,
            handed_over: AtomicBool::new(false),
        });
        let mut child = helper(
            &root.join("runtime/python312/python.exe"),
            &root.join("env/upgrade.py"),
            parent,
        )
        .arg("prepare")
        .arg(&package.work)
        .arg(v.to_string())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| "无法启动下载程序")?;
        let mut error = "升级包准备失败".to_string();
        for line in BufReader::new(child.stdout.take().unwrap())
            .lines()
            .map_while(Result::ok)
        {
            if let Ok(pct) = line.parse::<u8>() {
                progress.store(pct, Ordering::Relaxed);
            } else if let Some(reason) = line.strip_prefix("error ") {
                error = reason.to_string();
            }
        }
        if child.wait().is_ok_and(|s| s.success()) && package.work.join("plan.json").is_file() {
            Ok(package)
        } else {
            Err(error)
        }
    })
    .await
    .map_err(|_| "下载任务退出".to_owned())?
}

impl Prepared {
    pub(crate) fn start(&self) -> Result<(), &'static str> {
        let mut child = helper(
            &self.work.join("helper/python.exe"),
            &self.work.join("upgrade.py"),
            &self.work,
        )
        .arg("apply")
        .arg(std::process::id().to_string())
        .spawn()
        .map_err(|_| "无法启动升级程序")?;
        // The worker has to load successfully and open the parent process handle
        // before we may exit. It times out without changing anything if we stay.
        for _ in 0..100 {
            if child.try_wait().ok().flatten().is_some() {
                return Err("升级程序启动失败");
            }
            if self.work.join("waiting").is_file() {
                self.handed_over.store(true, Ordering::SeqCst);
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
        let _ = child.kill();
        let _ = child.wait();
        Err("升级程序启动超时")
    }
}

// The marker is local to this installation. Another instance remains usable.
fn marker() -> Option<PathBuf> {
    let root = installed()?;
    Some(root.with_file_name(format!(".{}.upgrading", root.file_name()?.to_str()?)))
}

pub(crate) fn allow_start() -> bool {
    let Some(path) = marker().filter(|p| p.exists()) else {
        return true;
    };
    let Ok(ticket) = std::env::var("BTCQ_UPGRADE_TICKET") else {
        return false;
    };
    !ticket.is_empty() && std::fs::read_to_string(path).is_ok_and(|s| s == ticket)
}

pub(crate) fn is_verifying() -> bool {
    std::env::var_os("BTCQ_UPGRADE_TICKET").is_some()
        && marker().is_some_and(|p| p.is_file())
        && allow_start()
}

pub(crate) fn acknowledge() {
    if is_verifying() {
        if let Some(path) = marker().filter(|p| p.is_file()) {
            let _ = std::fs::write(path.with_extension("ready"), CURRENT);
        }
    }
}
