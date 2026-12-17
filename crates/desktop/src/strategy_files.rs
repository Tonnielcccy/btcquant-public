//! 导入策略副本、检索运行目录，并为每次执行创建独立工作区。
use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};

const MANIFEST: &str = ".btcq-strategy.json";
const MAX_FILES: usize = 10_000;
const MAX_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub entry: PathBuf,
    pub origin: PathBuf,
    pub imported_at: i64,
    pub bundled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub folder: PathBuf,
    pub manifest: Manifest,
}
impl Choice {
    pub fn key(&self) -> String {
        crate::data::user_path(&self.folder)
            .to_string_lossy()
            .into_owned()
    }
    pub fn path(&self) -> PathBuf {
        self.folder.join(&self.manifest.entry)
    }
    pub fn filename(&self) -> String {
        self.manifest
            .entry
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }
}
impl std::fmt::Display for Choice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let time = crate::fmt::time(
            self.manifest.imported_at,
            crate::fmt::BEIJING_OFFSET,
            crate::fmt::TimeStyle::Full,
        );
        write!(
            f,
            "{} · {}",
            self.filename(),
            time.get(5..16).unwrap_or(&time)
        )
    }
}

pub fn library_root() -> Result<PathBuf, String> {
    Ok(crate::settings::Settings::load().directory(crate::settings::SaveDirectory::BacktestPy))
}
pub fn create_blank_into(library: &Path) -> Result<Choice, String> {
    let folder = library.join(format!("strategy-{:016x}", rand::random::<u64>()));
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    let entry = PathBuf::from("strategy.py");
    std::fs::write(folder.join(&entry), "\"\"\"在这里编写回测策略，运行输出会显示在右侧。\"\"\"\n\n\nif __name__ == \"__main__\":\n    print(\"策略工作区已就绪\")\n").map_err(|e| e.to_string())?;
    let choice = Choice {
        manifest: Manifest {
            origin: folder.join(&entry),
            entry,
            imported_at: chrono::Utc::now().timestamp(),
            bundled: true,
        },
        folder,
    };
    std::fs::write(
        choice.folder.join(MANIFEST),
        serde_json::to_vec_pretty(&choice.manifest).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    Ok(choice)
}
pub fn editable_replay_into(library: &Path, report: &Path) -> Result<Choice, String> {
    let replay = replay_choice(report)?;
    let mut choice = import_into(library, &replay.path(), Some(&replay.folder))?;
    choice.manifest.origin = replay.manifest.origin;
    std::fs::write(
        choice.folder.join(MANIFEST),
        serde_json::to_vec_pretty(&choice.manifest).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    Ok(choice)
}

/// 使用运行时保留的完整工作区重跑，避免历史记录依赖仍然存在的导入入口。
pub fn replay_choice(folder: &Path) -> Result<Choice, String> {
    let run = std::fs::read(folder.join("run.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
    let entry = run
        .as_ref()
        .and_then(|v| v["entry"].as_str())
        .map(PathBuf::from);
    let workspace = folder.join("workspace");
    let (source, entry) = match entry {
        Some(entry) if valid_entry(&entry) && workspace.join(&entry).is_file() => {
            (workspace, entry)
        }
        _ if folder.join("script.py").is_file() => {
            (folder.to_path_buf(), PathBuf::from("script.py"))
        }
        _ => return Err("该记录未保留可运行的策略脚本，请从策略列表选择可运行的策略。".into()),
    };
    let origin = run
        .as_ref()
        .and_then(|v| v["origin"].as_str())
        .map(PathBuf::from)
        .unwrap_or_else(|| source.join(&entry));
    Ok(Choice {
        folder: source,
        manifest: Manifest {
            entry,
            origin,
            imported_at: chrono::Utc::now().timestamp(),
            bundled: true,
        },
    })
}

fn valid_entry(entry: &Path) -> bool {
    !entry.as_os_str().is_empty()
        && !entry.to_string_lossy().contains(':')
        && entry
            .to_string_lossy()
            .split(['/', '\\'])
            .all(|part| !part.is_empty() && part != "." && part != "..")
        && entry
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
        && entry
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("py"))
}

pub fn read_source(path: &Path) -> Result<String, String> {
    if !path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("py"))
    {
        return Err("请选择 Python 脚本（.py）".into());
    }
    let size = std::fs::metadata(path)
        .map_err(|e| format!("读取脚本失败：{e}"))?
        .len();
    if size > 8 * 1024 * 1024 {
        return Err("脚本超过 8 MB，请将数据放在独立文件中。".into());
    }
    let source =
        std::fs::read_to_string(path).map_err(|e| format!("脚本需使用 UTF-8 编码：{e}"))?;
    let source = source.trim_start_matches('\u{feff}').to_owned();
    if source.trim().is_empty() {
        return Err("脚本为空，请在外部编辑器中完成代码后再运行。".into());
    }
    Ok(source)
}

pub fn import_into(library: &Path, source: &Path, bundle: Option<&Path>) -> Result<Choice, String> {
    let source = source
        .canonicalize()
        .map_err(|e| format!("找不到导入文件：{e}"))?;
    read_source(&source)?;
    std::fs::create_dir_all(library).map_err(|e| e.to_string())?;
    let library = std::path::absolute(library).map_err(|e| e.to_string())?;
    let (base, entry) = if let Some(bundle) = bundle {
        let base = bundle.canonicalize().map_err(|e| e.to_string())?;
        if library
            .canonicalize()
            .map_err(|e| e.to_string())?
            .starts_with(&base)
        {
            return Err("请选择策略文件夹，不能导入包含运行目录的项目根目录。".into());
        }
        let entry = source
            .strip_prefix(&base)
            .map_err(|_| "入口脚本必须位于所选策略文件夹内。")?
            .to_path_buf();
        (Some(base), entry)
    } else {
        (None, PathBuf::from(source.file_name().ok_or("文件名无效")?))
    };
    if !valid_entry(&entry) {
        return Err("入口必须是策略文件夹内的 .py 文件。".into());
    }
    let folder = library.join(format!("strategy-{:016x}", rand::random::<u64>()));
    std::fs::create_dir(&folder).map_err(|e| e.to_string())?;
    // 清单最后写入；中途失败的导入不会出现在脚本列表中。
    if let Some(base) = base {
        copy_workspace(&base, &folder)?;
    } else {
        std::fs::copy(&source, folder.join(&entry)).map_err(|e| e.to_string())?;
    }
    let choice = Choice {
        folder,
        manifest: Manifest {
            entry,
            origin: source,
            imported_at: chrono::Utc::now().timestamp(),
            bundled: bundle.is_some(),
        },
    };
    let manifest = serde_json::to_vec_pretty(&choice.manifest).map_err(|e| e.to_string())?;
    std::fs::write(choice.folder.join(MANIFEST), manifest).map_err(|e| e.to_string())?;
    Ok(choice)
}

pub fn library(library: &Path) -> Result<Vec<Choice>, String> {
    if !library.is_dir() {
        return Ok(Vec::new());
    }
    let mut choices = Vec::new();
    for item in std::fs::read_dir(library).map_err(|e| e.to_string())? {
        let item = item.map_err(|e| e.to_string())?;
        if item.file_type().map_err(|e| e.to_string())?.is_symlink() {
            continue;
        }
        let folder = item.path();
        let Ok(bytes) = std::fs::read(folder.join(MANIFEST)) else {
            continue;
        };
        let Ok(manifest) = serde_json::from_slice::<Manifest>(&bytes) else {
            continue;
        };
        if valid_entry(&manifest.entry) && folder.join(&manifest.entry).is_file() {
            choices.push(Choice { folder, manifest });
        }
    }
    choices.sort_by(|a, b| {
        b.manifest
            .imported_at
            .cmp(&a.manifest.imported_at)
            .then_with(|| b.folder.cmp(&a.folder))
    });
    Ok(choices)
}

fn ignored(name: &std::ffi::OsStr) -> bool {
    [
        ".git",
        ".venv",
        "venv",
        "__pycache__",
        ".pytest_cache",
        ".mypy_cache",
        ".ruff_cache",
        "node_modules",
        "target",
        MANIFEST,
    ]
    .iter()
    .any(|n| name == *n)
}

pub fn copy_workspace(source: &Path, destination: &Path) -> Result<(), String> {
    fn copy(
        source: &Path,
        destination: &Path,
        count: &mut usize,
        bytes: &mut u64,
    ) -> Result<(), String> {
        std::fs::create_dir_all(destination).map_err(|e| e.to_string())?;
        for item in std::fs::read_dir(source).map_err(|e| e.to_string())? {
            let item = item.map_err(|e| e.to_string())?;
            if ignored(&item.file_name()) {
                continue;
            }
            let meta = std::fs::symlink_metadata(item.path()).map_err(|e| e.to_string())?;
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if meta.file_attributes() & 0x400 != 0 {
                    return Err("策略文件夹含符号链接或目录联接，请先复制为普通文件。".into());
                }
            }
            if meta.file_type().is_symlink() {
                return Err("策略文件夹不能包含符号链接。".into());
            }
            *count += 1;
            if *count > MAX_FILES {
                return Err("策略文件夹超过 10,000 项，请缩小导入范围。".into());
            }
            if meta.is_dir() {
                copy(
                    &item.path(),
                    &destination.join(item.file_name()),
                    count,
                    bytes,
                )?;
            } else if meta.is_file() {
                *bytes = bytes.checked_add(meta.len()).ok_or("策略文件夹过大")?;
                if *bytes > MAX_BYTES {
                    return Err("策略文件夹超过 512 MB，请缩小导入范围。".into());
                }
                std::fs::copy(item.path(), destination.join(item.file_name()))
                    .map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }
    let source = source.canonicalize().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(destination).map_err(|e| e.to_string())?;
    let destination = destination.canonicalize().map_err(|e| e.to_string())?;
    if destination.starts_with(&source) {
        return Err("运行快照不能创建在策略文件夹内。".into());
    }
    copy(&source, &destination, &mut 0, &mut 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn temp() -> PathBuf {
        let root = std::env::temp_dir().join(format!("btcq-import-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&root).unwrap();
        root
    }
    #[test]
    fn same_name_imports_are_separate_and_never_overwrite_original() {
        let root = temp();
        let file = root.join("策略.py");
        std::fs::write(&file, "print('原文件')\n").unwrap();
        let a = import_into(&root.join("library"), &file, None).unwrap();
        let b = import_into(&root.join("library"), &file, None).unwrap();
        assert_ne!(a.path(), b.path());
        std::fs::write(a.path(), "print('运行副本')\n").unwrap();
        assert_eq!(read_source(&file).unwrap(), "print('原文件')\n");
        assert_eq!(library(&root.join("library")).unwrap().len(), 2);
    }
    #[test]
    fn folder_import_and_snapshot_preserve_local_modules_and_data() {
        let root = temp();
        let bundle = root.join("strategy");
        std::fs::create_dir_all(bundle.join("data")).unwrap();
        std::fs::write(bundle.join("main.py"), "import helper\n").unwrap();
        std::fs::write(bundle.join("helper.py"), "value = 42\n").unwrap();
        std::fs::write(bundle.join("data/input.txt"), "original").unwrap();
        let choice = import_into(
            &root.join("library"),
            &bundle.join("main.py"),
            Some(&bundle),
        )
        .unwrap();
        let snapshot = root.join("run/workspace");
        copy_workspace(&choice.folder, &snapshot).unwrap();
        std::fs::write(choice.folder.join("helper.py"), "value = 99\n").unwrap();
        assert_eq!(
            std::fs::read_to_string(snapshot.join("helper.py")).unwrap(),
            "value = 42\n"
        );
        assert_eq!(
            std::fs::read_to_string(snapshot.join("data/input.txt")).unwrap(),
            "original"
        );
        assert!(!snapshot.join(MANIFEST).exists());
        assert!(import_into(&root.join("library"), &bundle.join("main.py"), Some(&root)).is_err());
    }
    #[test]
    fn invalid_or_escaping_entries_are_rejected() {
        for path in [
            "../main.py",
            "/main.py",
            "C:\\main.py",
            "C:main.py",
            "..\\main.py",
            "\\main.py",
            "",
            "main.txt",
        ] {
            assert!(!valid_entry(Path::new(path)));
        }
        assert!(valid_entry(Path::new("nested/main.py")));
    }
    #[test]
    fn blank_strategy_and_recovered_editor_copy_are_editable_without_changing_history() {
        let root = temp();
        let blank = create_blank_into(&root.join("library")).unwrap();
        assert!(library(&root.join("library"))
            .unwrap()
            .iter()
            .any(|c| c.folder == blank.folder));
        let run = root.join("run");
        std::fs::create_dir_all(run.join("workspace")).unwrap();
        std::fs::write(run.join("workspace/main.py"), "print('history')\n").unwrap();
        std::fs::write(
            run.join("run.json"),
            br#"{"entry":"main.py","origin":"original.py"}"#,
        )
        .unwrap();
        let copy = editable_replay_into(&root.join("library"), &run).unwrap();
        std::fs::write(copy.path(), "print('edit')\n").unwrap();
        assert_eq!(
            std::fs::read_to_string(run.join("workspace/main.py")).unwrap(),
            "print('history')\n"
        );
        assert_eq!(copy.manifest.origin, PathBuf::from("original.py"));
    }
    #[test]
    fn replay_uses_the_complete_saved_workspace_and_reports_missing_scripts() {
        let root = temp();
        let folder = root.join("run");
        std::fs::create_dir_all(folder.join("workspace/nested")).unwrap();
        std::fs::write(folder.join("workspace/nested/main.py"), "import helper\n").unwrap();
        std::fs::write(folder.join("workspace/helper.py"), "value = 42\n").unwrap();
        std::fs::write(
            folder.join("run.json"),
            br#"{"entry":"nested/main.py","origin":"original.py"}"#,
        )
        .unwrap();
        let choice = replay_choice(&folder).unwrap();
        assert_eq!(choice.path(), folder.join("workspace/nested/main.py"));
        assert!(choice.folder.join("helper.py").exists());
        assert!(replay_choice(&root.join("missing")).is_err());
        std::fs::write(folder.join("run.json"), br#"{"entry":"../outside.py"}"#).unwrap();
        assert!(replay_choice(&folder).is_err());
        std::fs::write(folder.join("script.py"), "print('legacy')\n").unwrap();
        assert_eq!(
            replay_choice(&folder).unwrap().path(),
            folder.join("script.py")
        );
    }
}
