//! 可迁移的用户数据。程序和依赖留在 BTCq，数据放在相邻 BTCqdata。
use std::path::{Path, PathBuf};

pub fn root() -> PathBuf {
    std::env::var_os("BTCQ_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let program = crate::workspace_root().unwrap_or_else(|| PathBuf::from("."));
            program.parent().unwrap_or(&program).join("BTCqdata")
        })
}
pub fn simulations() -> PathBuf {
    root().join("logs/simulations")
}
pub fn user_path(path: &Path) -> PathBuf {
    let value = path.to_string_lossy();
    if let Some(tail) = value.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{tail}"))
    } else if let Some(tail) = value.strip_prefix(r"\\?\") {
        PathBuf::from(tail)
    } else {
        path.to_path_buf()
    }
}
fn copy_missing(source: &Path, target: &Path) -> Result<(), String> {
    if !source.exists() {
        return Ok(());
    }
    let meta = std::fs::symlink_metadata(source).map_err(|e| e.to_string())?;
    if meta.file_type().is_symlink() {
        return Ok(());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Ok(());
        }
    }
    if meta.is_dir() {
        std::fs::create_dir_all(target).map_err(|e| e.to_string())?;
        for item in std::fs::read_dir(source).map_err(|e| e.to_string())? {
            let item = item.map_err(|e| e.to_string())?;
            copy_missing(&item.path(), &target.join(item.file_name()))?;
        }
    } else if !target.exists() {
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::copy(source, target)
            .map_err(|e| format!("保留旧数据失败 {}：{e}", source.display()))?;
    }
    Ok(())
}
pub fn migrate(program: &Path, target: &Path) -> Result<(), String> {
    for (old, new) in [
        ("runtime/view.json", "settings/view.json"),
        ("runtime/paper-runs", "logs/simulations"),
        ("runtime/paper", "paper"),
        ("runtime/backtests", "backtests"),
        ("runtime/workspace/backtests/imports", "strategies"),
        ("runtime/workspace/notebooks", "notebooks"),
        (
            "runtime/workspace/chart_selection.json",
            "research/chart_selection.json",
        ),
        ("runtime/webview", "cache/webview"),
        ("logs/desktop.log", "logs/system/desktop.log"),
        ("logs/server.log", "logs/system/server.log"),
        ("logs/startup.log", "logs/system/startup.log"),
    ] {
        copy_missing(&program.join(old), &target.join(new))?;
    }
    for folder in [
        "logs/simulations",
        "logs/system",
        "paper",
        "strategies",
        "settings",
        "backtests",
        "notebooks",
        "cache",
    ] {
        std::fs::create_dir_all(target.join(folder)).map_err(|e| e.to_string())?;
    }
    Ok(())
}
pub fn prepare() -> Result<(), String> {
    prepare_at(&crate::workspace_root().ok_or("无法定位程序目录")?, &root())
}
fn prepare_at(program: &Path, target: &Path) -> Result<(), String> {
    if target.join(".legacy-migration-complete").is_file() {
        return Ok(());
    }
    migrate(program, target)?;
    std::fs::write(target.join(".legacy-migration-complete"), b"v1").map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn extended_windows_paths_are_displayed_and_opened_as_normal_paths() {
        assert_eq!(
            user_path(Path::new(r"\\?\D:\BTCqdata\logs")),
            PathBuf::from(r"D:\BTCqdata\logs")
        );
        assert_eq!(
            user_path(Path::new(r"\\?\UNC\server\share\logs")),
            PathBuf::from(r"\\server\share\logs")
        );
    }
    #[test]
    fn migration_preserves_original_and_never_overwrites_existing_user_data() {
        let temp = std::env::temp_dir().join(format!("btcq-data-{:016x}", rand::random::<u64>()));
        let program = temp.join("BTCq");
        let data = temp.join("BTCqdata");
        std::fs::create_dir_all(program.join("runtime/paper-runs/run-a")).unwrap();
        std::fs::write(
            program.join("runtime/paper-runs/run-a/stdout.log"),
            "old output",
        )
        .unwrap();
        migrate(&program, &data).unwrap();
        let copied = data.join("logs/simulations/run-a/stdout.log");
        assert_eq!(std::fs::read_to_string(&copied).unwrap(), "old output");
        std::fs::write(&copied, "new output").unwrap();
        migrate(&program, &data).unwrap();
        assert_eq!(std::fs::read_to_string(copied).unwrap(), "new output");
        assert!(program.join("runtime/paper-runs/run-a/stdout.log").exists());
        std::fs::remove_dir_all(temp).unwrap();
    }
    #[test]
    fn startup_does_not_restore_deleted_records_from_legacy_data() {
        let temp =
            std::env::temp_dir().join(format!("btcq-data-once-{:016x}", rand::random::<u64>()));
        let program = temp.join("BTCq");
        let data = temp.join("BTCqdata");
        let legacy = program.join("runtime/workspace/notebooks/research.ipynb");
        std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        std::fs::write(&legacy, "legacy notebook").unwrap();
        prepare_at(&program, &data).unwrap();
        let migrated = data.join("notebooks/research.ipynb");
        assert!(migrated.exists());
        std::fs::remove_file(&migrated).unwrap();
        prepare_at(&program, &data).unwrap();
        assert!(!migrated.exists());
        assert_eq!(std::fs::read_to_string(legacy).unwrap(), "legacy notebook");
        assert!(temp
            .canonicalize()
            .unwrap()
            .starts_with(std::env::temp_dir().canonicalize().unwrap()));
        std::fs::remove_dir_all(temp).unwrap();
    }
}
