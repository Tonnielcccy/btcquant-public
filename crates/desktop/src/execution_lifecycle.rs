//! 运行状态由操作系统文件锁证明，异常退出后锁自动释放。
use super::ExecutionInfo;
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn lock_file(folder: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(folder.join("execution.lock"))
}

pub(super) fn reconcile(folder: &Path) -> Option<ExecutionInfo> {
    let info = ExecutionInfo::load_raw(folder)?;
    if info.status != "running" {
        return Some(info);
    }
    // 在锁内重读，避免把刚完成的任务覆盖成中断；锁探测失败时保守保留状态。
    let Ok(lock) = lock_file(folder) else {
        return Some(info);
    };
    if fs2::FileExt::try_lock_exclusive(&lock).is_err() {
        return Some(info);
    }
    let mut current = ExecutionInfo::load_raw(folder)?;
    if current.status == "running" {
        current.status = "interrupted".into();
        // 历史异常退出的具体时间未知，保留原始时间和耗时，不捏造结束时间。
        let _ = current.save(folder);
    }
    Some(current)
}

pub(crate) struct Guard {
    folder: PathBuf,
    started: Instant,
    _lock: File,
}
impl Guard {
    pub(crate) fn start(folder: &Path, info: &ExecutionInfo) -> Result<Self, String> {
        let lock = lock_file(folder).map_err(|e| e.to_string())?;
        fs2::FileExt::try_lock_exclusive(&lock).map_err(|e| e.to_string())?;
        let request = folder.join("stop.request");
        if request.exists() {
            std::fs::remove_file(request).map_err(|e| e.to_string())?;
        }
        info.save(folder)?;
        Ok(Self {
            folder: folder.to_path_buf(),
            started: Instant::now(),
            _lock: lock,
        })
    }
}
impl Drop for Guard {
    fn drop(&mut self) {
        if let Some(mut info) = ExecutionInfo::load_raw(&self.folder) {
            if info.status == "running" {
                info.status = "interrupted".into();
                info.finished_at = Some(chrono::Utc::now().timestamp());
                info.duration_secs = self.started.elapsed().as_secs();
                let _ = info.save(&self.folder);
                crate::script::append_runtime(
                    &self.folder,
                    "ERROR",
                    "任务中断；已保留此前的交易记录",
                );
            }
        }
    }
}

pub(super) fn request_stop(folder: &Path) -> Result<(), String> {
    let info = reconcile(folder).ok_or("找不到回测运行状态，请刷新列表")?;
    if info.status == "running" {
        std::fs::write(folder.join("stop.request"), b"stop").map_err(|e| e.to_string())?;
    }
    Ok(())
}
pub(super) async fn wait_for_stop(folder: &Path) {
    loop {
        if folder.join("stop.request").is_file() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

// 关闭窗口、取消 future 或桌面程序异常退出时，Windows 一并回收 Python 子进程树。
#[cfg(windows)]
pub(super) struct ProcessTree(isize);
#[cfg(windows)]
impl ProcessTree {
    pub(super) fn attach(child: &tokio::process::Child) -> std::io::Result<Self> {
        use windows_sys::Win32::System::JobObjects::*;
        unsafe {
            let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if handle.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            let job = Self(handle as isize);
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                &limits as *const _ as *const _,
                std::mem::size_of_val(&limits) as u32,
            ) == 0
                || AssignProcessToJobObject(handle, child.raw_handle().unwrap()) == 0
            {
                return Err(std::io::Error::last_os_error());
            }
            Ok(job)
        }
    }
}
#[cfg(windows)]
impl Drop for ProcessTree {
    fn drop(&mut self) {
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0 as _) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (PathBuf, ExecutionInfo) {
        let folder =
            std::env::temp_dir().join(format!("btcq-lifecycle-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&folder).unwrap();
        let info = ExecutionInfo {
            script_name: "strategy.py".into(),
            started_at: 123,
            finished_at: None,
            duration_secs: 0,
            status: "running".into(),
            exit_code: None,
        };
        (folder, info)
    }

    #[test]
    fn legacy_running_records_are_recovered_without_inventing_end_times_or_touching_results() {
        let (folder, info) = fixture();
        info.save(&folder).unwrap();
        std::fs::write(folder.join("report.json"), b"preserve-report").unwrap();
        std::fs::write(folder.join("stdout.log"), b"preserve-output").unwrap();
        let recovered = reconcile(&folder).unwrap();
        assert_eq!(recovered.status, "interrupted");
        assert_eq!(recovered.started_at, 123);
        assert_eq!(recovered.finished_at, None);
        assert_eq!(recovered.exit_code, None);
        assert_eq!(
            ExecutionInfo::load_raw(&folder).unwrap().status,
            "interrupted"
        );
        assert_eq!(
            std::fs::read(folder.join("report.json")).unwrap(),
            b"preserve-report"
        );
        assert_eq!(
            std::fs::read(folder.join("stdout.log")).unwrap(),
            b"preserve-output"
        );
        request_stop(&folder).unwrap();
        assert!(!folder.join("stop.request").exists());
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_live_lease_survives_refresh_and_an_aborted_future_records_interruption() {
        let (folder, info) = fixture();
        let guard = Guard::start(&folder, &info).unwrap();
        assert!(Guard::start(&folder, &info).is_err());
        assert_eq!(reconcile(&folder).unwrap().status, "running");
        request_stop(&folder).unwrap();
        assert!(folder.join("stop.request").exists());
        drop(guard);
        let recovered = reconcile(&folder).unwrap();
        assert_eq!(recovered.status, "interrupted");
        assert!(recovered.finished_at.is_some());
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn explicit_terminal_status_is_not_overwritten_when_the_future_is_dropped() {
        let (folder, mut info) = fixture();
        let guard = Guard::start(&folder, &info).unwrap();
        info.status = "cancelled".into();
        info.finished_at = Some(456);
        info.save(&folder).unwrap();
        drop(guard);
        let recovered = reconcile(&folder).unwrap();
        assert_eq!(recovered.status, "cancelled");
        assert_eq!(recovered.finished_at, Some(456));
        std::fs::remove_dir_all(folder).unwrap();
    }
}
