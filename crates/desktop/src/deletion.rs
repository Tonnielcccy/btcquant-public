//! 回收或彻底删除列表条目及关联输出；删除标记防止服务历史重新出现。
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
#[path = "deletion_recycle.rs"]
mod recycle_bin;
use recycle_bin::recycle;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Recycle,
    #[default]
    Permanent,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Group {
    pub targets: Vec<PathBuf>,
    pub hidden_ids: Vec<String>,
    pub hidden_sources: Vec<String>,
    pub areas: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry {
    #[serde(default)]
    pub mode: Mode,
    #[serde(default)]
    pub groups: Vec<Group>,
    pub area: String,
    pub label: String,
    pub deleted_at: i64,
    pub targets: Vec<PathBuf>,
    pub hidden_ids: Vec<String>,
    pub hidden_sources: Vec<String>,
}
#[derive(Default)]
pub struct Plan {
    pub areas: Vec<String>,
    pub label: String,
    pub targets: Vec<PathBuf>,
    pub hidden_ids: Vec<String>,
    pub hidden_sources: Vec<String>,
    pub selected_keys: Vec<u64>,
}
fn root() -> PathBuf {
    crate::data::root().join("state/deletions")
}
fn checked_path(path: &Path, roots: &[PathBuf]) -> Result<PathBuf, String> {
    let resolved = path
        .canonicalize()
        .map_err(|_| "列表已变化，请刷新后重新选择")?;
    if !roots
        .iter()
        .filter_map(|r| r.canonicalize().ok())
        .any(|r| resolved != r && resolved.starts_with(r))
    {
        return Err("删除目标不在当前模块的数据目录内".into());
    }
    reject_links(path)?;
    Ok(crate::data::user_path(&resolved))
}
fn reject_links(path: &Path) -> Result<(), String> {
    let metadata = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if metadata.file_type().is_symlink() {
        return Err("不能删除符号链接，请检查文件位置".into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err("不能删除目录联接，请检查文件位置".into());
        }
    }
    if metadata.is_dir() {
        for item in std::fs::read_dir(path).map_err(|e| e.to_string())? {
            reject_links(&item.map_err(|e| e.to_string())?.path())?;
        }
    }
    Ok(())
}
#[cfg(test)]
fn put_plans_at(
    state: &Path,
    area: &str,
    plans: Vec<Plan>,
    roots: &[PathBuf],
) -> Result<(Entry, Vec<u64>), String> {
    put_plans_with(state, area, plans, roots, Mode::Permanent, recycle)
}

pub type Outcome = Result<(Entry, Vec<u64>), String>;
pub async fn execute(
    area: &'static str,
    plans: Vec<Plan>,
    roots: Vec<PathBuf>,
    mode: Mode,
) -> Outcome {
    let ids: std::collections::HashSet<_> = plans
        .iter()
        .flat_map(|p| p.hidden_ids.iter().cloned())
        .collect();
    if !ids.is_empty() {
        // 只读取本地服务状态，不停止策略，也不触碰交易账户。
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .map_err(|e| e.to_string())?;
        let sessions: Vec<serde_json::Value> = client
            .get(format!("{}/api/paper/sessions", crate::base()))
            .send()
            .await
            .map_err(|_| "无法核对运行状态，请连接本地服务后重试".to_owned())?
            .error_for_status()
            .map_err(|e| e.to_string())?
            .json()
            .await
            .map_err(|e| e.to_string())?;
        if sessions.iter().any(|s| {
            s["id"].as_str().is_some_and(|id| ids.contains(id))
                && (s["running"].as_bool() != Some(false)
                    || s["okx_push"]["enabled"].as_bool() == Some(true))
        }) {
            return Err("请先停止所选策略及其 OKX 推送，再删除。".into());
        }
    }
    tokio::task::spawn_blocking(move || put_plans_with(&root(), area, plans, &roots, mode, recycle))
        .await
        .map_err(|e| format!("删除任务中断：{e}"))?
}

fn put_plans_with(
    state: &Path,
    area: &str,
    plans: Vec<Plan>,
    roots: &[PathBuf],
    mode: Mode,
    recycle_files: impl FnOnce(&[PathBuf]) -> Result<(), String>,
) -> Outcome {
    if plans.is_empty() {
        return Err("请先选择条目".into());
    }
    let label = if plans.len() == 1 {
        plans[0].label.clone()
    } else {
        format!("批量删除 {} 项", plans.len())
    };
    let mut entry = Entry {
        mode,
        groups: vec![],
        area: area.into(),
        label,
        deleted_at: chrono::Utc::now().timestamp_millis(),
        targets: vec![],
        hidden_ids: vec![],
        hidden_sources: vec![],
    };
    let mut keys = vec![];
    std::fs::create_dir_all(state).map_err(|e| e.to_string())?;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(state.join("deletion.lock"))
        .map_err(|e| e.to_string())?;
    fs2::FileExt::lock_exclusive(&lock).map_err(|e| e.to_string())?;
    // 先校验整个批次，再移动任何文件。重复或包含关系的目标只处理一次。
    for plan in plans {
        let mut group = Group {
            targets: vec![],
            hidden_ids: plan.hidden_ids.clone(),
            hidden_sources: plan.hidden_sources.clone(),
            areas: plan.areas,
        };
        for path in plan.targets {
            let checked = checked_path(&path, roots)?;
            group.targets.push(checked.clone());
            if !entry.targets.iter().any(|p| checked.starts_with(p)) {
                entry.targets.retain(|p| !p.starts_with(&checked));
                entry.targets.push(checked);
            }
        }
        entry.hidden_ids.extend(plan.hidden_ids);
        entry.hidden_sources.extend(plan.hidden_sources);
        keys.extend(plan.selected_keys);
        entry.groups.push(group);
    }
    let folder = state.join(format!(
        "{}-{:016x}",
        entry.deleted_at,
        rand::random::<u64>()
    ));
    std::fs::create_dir_all(folder.join("files")).map_err(|e| e.to_string())?;
    if !folder
        .canonicalize()
        .map_err(|e| e.to_string())?
        .starts_with(state.canonicalize().map_err(|e| e.to_string())?)
    {
        return Err("删除暂存目录路径不合法".into());
    }
    if mode == Mode::Recycle {
        // 没有本地文件的历史记录也有可还原的回收凭证。
        for (index, group) in entry.groups.iter_mut().enumerate() {
            if group.targets.is_empty() {
                let receipt = folder.join(format!("BTCQuant-恢复记录-{}.json", index + 1));
                std::fs::write(&receipt, b"{}").map_err(|e| e.to_string())?;
                group.targets.push(receipt.clone());
                entry.targets.push(receipt);
            }
        }
    }
    std::fs::write(
        folder.join("entry.json"),
        serde_json::to_vec(&entry).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    if mode == Mode::Recycle {
        // 先写恢复判据，进程在系统回收操作中断时也能正确识别已完成的组。
        std::fs::write(folder.join("active"), b"deleted").map_err(|e| e.to_string())?;
        recycle_files(&entry.targets)
            .map_err(|e| format!("未能全部移入回收站：{e}。已完成的文件可从系统回收站恢复。"))?;
        if entry.targets.iter().any(|p| p.try_exists().unwrap_or(true)) {
            return Err("部分文件仍在原处，请刷新列表后重试。".into());
        }
        return Ok((entry, keys));
    }
    // 在各目标所在盘暂存，支持研究和策略目录分别位于不同磁盘。
    let mut staged: Vec<(PathBuf, PathBuf)> = vec![];
    for target in &entry.targets {
        let parent = target.parent().ok_or("删除目标没有父目录")?;
        let container = parent.join(format!(".btcq-delete-{:016x}", rand::random::<u64>()));
        if let Err(error) = std::fs::create_dir(&container) {
            rollback(&staged);
            return Err(format!("无法暂存删除目标：{error}"));
        }
        let valid = container.canonicalize().and_then(|resolved| {
            parent
                .canonicalize()
                .map(|parent| resolved.parent() == Some(parent.as_path()))
        });
        if !matches!(valid, Ok(true)) {
            let _ = std::fs::remove_dir(&container);
            rollback(&staged);
            return Err("删除暂存目录不在目标目录内".into());
        }
        if let Err(error) = move_target(target, &container.join("item")) {
            let _ = std::fs::remove_dir(&container);
            rollback(&staged);
            return Err(format!(
                "无法删除 {}：{error}。请关闭该文件的预览或编辑窗口后重试。",
                target.display()
            ));
        }
        staged.push((target.clone(), container));
    }
    if let Err(error) = std::fs::write(folder.join("active"), b"deleted") {
        rollback(&staged);
        return Err(error.to_string());
    }
    // 校验过的同盘暂存目录才允许递归清理；完成后只保留删除标记。
    for (_, container) in staged {
        std::fs::remove_dir_all(&container).map_err(|e| {
            format!(
                "部分文件未能彻底删除，仍保留在 {}：{e}",
                container.display()
            )
        })?;
    }
    std::fs::remove_dir(folder.join("files")).map_err(|e| e.to_string())?;
    Ok((entry, keys))
}

/// Windows 预览器即使允许删除单个文件，也会阻止整个父目录重命名。
/// 只在整体移动失败后逐项移动；每层失败均先还原已移动的子项。
fn move_target(source: &Path, destination: &Path) -> std::io::Result<()> {
    if destination.try_exists()? {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "目标位置已存在文件，未覆盖",
        ));
    }
    match std::fs::rename(source, destination) {
        Ok(()) => Ok(()),
        Err(error) => {
            #[cfg(windows)]
            if matches!(error.raw_os_error(), Some(5 | 32)) && source.is_dir() {
                return move_directory_contents(source, destination);
            }
            Err(error)
        }
    }
}

#[cfg(windows)]
fn move_directory_contents(source: &Path, destination: &Path) -> std::io::Result<()> {
    // 在创建目标前完成枚举，避免目录句柄影响 Windows 的最终移除。
    let children = std::fs::read_dir(source)?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<std::io::Result<Vec<_>>>()?;
    std::fs::create_dir(destination)?;
    let mut moved = vec![];
    let result = (|| {
        for name in children {
            let original = source.join(&name);
            let staged = destination.join(&name);
            move_target(&original, &staged).map_err(|error| {
                std::io::Error::new(error.kind(), format!("{}：{error}", original.display()))
            })?;
            moved.push((original, staged));
        }
        std::fs::remove_dir(source)
    })();
    if let Err(error) = result {
        let mut failures = vec![];
        for (original, staged) in moved.iter().rev() {
            if let Err(restore) = move_target(staged, original) {
                failures.push(format!("{}：{restore}", original.display()));
            }
        }
        // 仅移除空目录，回滚失败的文件保留在暂存位置。
        let _ = std::fs::remove_dir(destination);
        if !failures.is_empty() {
            return Err(std::io::Error::other(format!(
                "{error}；部分文件仍保留在 {}，还原失败：{}",
                destination.display(),
                failures.join("；")
            )));
        }
        return Err(error);
    }
    Ok(())
}

fn rollback(staged: &[(PathBuf, PathBuf)]) {
    for (original, container) in staged.iter().rev() {
        if !original.try_exists().unwrap_or(true) {
            let _ = move_target(&container.join("item"), original);
        }
        let _ = std::fs::remove_dir(container);
    }
}
fn entries_at(state: &Path, area: &str) -> Vec<Entry> {
    let Ok(items) = std::fs::read_dir(state) else {
        return vec![];
    };
    items
        .flatten()
        .filter_map(|item| {
            let folder = item.path();
            if !folder.join("active").is_file() {
                return None;
            }
            let mut entry: Entry =
                serde_json::from_slice(&std::fs::read(folder.join("entry.json")).ok()?).ok()?;
            if entry.groups.is_empty() {
                return (entry.area == area).then_some(entry);
            }
            let groups: Vec<_> = entry
                .groups
                .iter()
                .filter(|group| {
                    (entry.area == area || group.areas.iter().any(|a| a == area))
                        && (entry.mode == Mode::Permanent
                            || group
                                .targets
                                .iter()
                                .all(|p| !p.try_exists().unwrap_or(true)))
                })
                .collect();
            if groups.is_empty() {
                return None;
            }
            entry.hidden_ids = groups.iter().flat_map(|g| g.hidden_ids.clone()).collect();
            entry.hidden_sources = groups
                .iter()
                .flat_map(|g| g.hidden_sources.clone())
                .collect();
            Some(entry)
        })
        .collect()
}
pub fn entries(area: &str) -> Vec<Entry> {
    let mut entries = entries_at(&root(), area);
    // 兼容旧版本的隐藏标记，避免已删除条目在升级后重新显示。
    entries.extend(entries_at(&crate::data::root().join("trash"), area));
    entries
}
pub fn hidden_sources(area: &str) -> std::collections::HashSet<String> {
    entries(area)
        .into_iter()
        .flat_map(|e| e.hidden_sources)
        .collect()
}

/// 以归档中的来源路径关联输出，不按文件名猜测，避免误删同名策略。
pub fn source_plan(
    choice: &crate::strategy_files::Choice,
    sources: &[crate::strategy_files::Choice],
    output_roots: &[PathBuf],
) -> Result<Plan, String> {
    let mut plan = Plan {
        label: choice.filename(),
        targets: sources.iter().map(|s| s.folder.clone()).collect(),
        hidden_sources: sources.iter().map(|s| s.key()).collect(),
        areas: vec!["backtests".into(), "simulations".into()],
        ..Default::default()
    };
    for root in output_roots {
        if !root.exists() {
            continue;
        }
        for item in std::fs::read_dir(root).map_err(|e| format!("无法核对策略输出：{e}"))?
        {
            let folder = item.map_err(|e| e.to_string())?.path();
            let Ok(bytes) = std::fs::read(folder.join("run.json")) else {
                continue;
            };
            let Ok(run) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
                continue;
            };
            let matches = run["origin"].as_str().is_some_and(|p| {
                crate::paper_store::same_path(Path::new(p), &choice.manifest.origin)
            }) || run["imported_from"].as_str().is_some_and(|p| {
                sources
                    .iter()
                    .any(|s| crate::paper_store::same_path(Path::new(p), &s.folder))
            });
            if !matches {
                continue;
            }
            if crate::script::ExecutionInfo::load(&folder).is_some_and(|e| e.status == "running") {
                return Err("该策略仍有任务运行中，请先停止后再删除。".into());
            }
            if let Ok(bytes) = std::fs::read(folder.join("simulation-config.json")) {
                if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                    if let Some(id) = value["session"].as_str() {
                        plan.hidden_ids.push(id.into());
                    }
                }
            }
            plan.targets.push(folder);
        }
    }
    add_session_archives(&mut plan)?;
    Ok(plan)
}

pub fn add_session_archives(plan: &mut Plan) -> Result<(), String> {
    let root = crate::data::root().join("paper");
    for id in &plan.hidden_ids {
        if id.is_empty()
            || !id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        {
            return Err("运行记录标识无效，请刷新后重试".into());
        }
        let folder = root.join(id);
        if folder.try_exists().map_err(|e| e.to_string())? {
            plan.targets.push(folder);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[test]
    fn permanent_deletion_handles_a_windows_preview_without_closing_its_handle() {
        use std::os::windows::fs::OpenOptionsExt;
        let base = std::env::temp_dir().join(format!(
            "btcq-preview-delete-{:016x}",
            rand::random::<u64>()
        ));
        let allowed = base.join("files");
        let target = allowed.join("session");
        std::fs::create_dir_all(target.join("nested")).unwrap();
        let log = target.join("nested/runtime.txt");
        std::fs::write(&log, b"previewed log").unwrap();
        let _preview = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(7)
            .open(&log)
            .unwrap();
        assert!(std::fs::rename(&target, allowed.join("rename-probe")).is_err());
        put_plans_at(
            &base.join("state"),
            "backtests",
            vec![Plan {
                targets: vec![target.clone()],
                hidden_sources: vec!["source".into()],
                ..Default::default()
            }],
            &[allowed],
        )
        .unwrap();
        assert!(!target.exists());
        assert_eq!(entries_at(&base.join("state"), "backtests").len(), 1);
        cleanup(&base);
    }

    #[cfg(windows)]
    #[test]
    fn a_nonshared_file_rolls_back_the_whole_batch_and_all_directory_contents() {
        use std::os::windows::fs::OpenOptionsExt;
        let base =
            std::env::temp_dir().join(format!("btcq-locked-delete-{:016x}", rand::random::<u64>()));
        let allowed = base.join("files");
        let target = allowed.join("session");
        std::fs::create_dir_all(&target).unwrap();
        let first = allowed.join("first.txt");
        let unlocked = target.join("a-unlocked.txt");
        let locked = target.join("z-runtime.txt");
        for path in [&first, &unlocked, &locked] {
            std::fs::write(path, b"preserve").unwrap();
        }
        let preview = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(3)
            .open(&locked)
            .unwrap();
        let error = put_plans_at(
            &base.join("state"),
            "backtests",
            vec![Plan {
                targets: vec![first.clone(), target],
                ..Default::default()
            }],
            &[allowed],
        )
        .unwrap_err();
        assert!(error.contains("z-runtime.txt"), "{error}");
        for path in [&first, &unlocked, &locked] {
            assert_eq!(std::fs::read(path).unwrap(), b"preserve");
        }
        assert!(entries_at(&base.join("state"), "backtests").is_empty());
        drop(preview);
        cleanup(&base);
    }

    fn cleanup(base: &Path) {
        let target = base.canonicalize().unwrap();
        let temp = std::env::temp_dir().canonicalize().unwrap();
        assert!(target != temp && target.starts_with(temp));
        std::fs::remove_dir_all(target).unwrap();
    }
    #[test]
    fn strategy_deletion_includes_outputs_and_logs_but_preserves_same_named_unrelated_runs() {
        let base =
            std::env::temp_dir().join(format!("btcq-delete-linked-{:016x}", rand::random::<u64>()));
        let library = base.join("library");
        let choice = crate::strategy_files::create_blank_into(&library).unwrap();
        let origin = base.join("original.py");
        std::fs::write(&origin, "print('original')").unwrap();
        let choice = crate::strategy_files::Choice {
            manifest: crate::strategy_files::Manifest {
                origin: origin.clone(),
                ..choice.manifest
            },
            ..choice
        };
        let reports = base.join("backtests");
        let simulations = base.join("simulations");
        let outputs = [reports.join("one"), simulations.join("two")];
        for folder in &outputs {
            std::fs::create_dir_all(folder.join("workspace")).unwrap();
            std::fs::write(
                folder.join("run.json"),
                serde_json::json!({"origin": origin}).to_string(),
            )
            .unwrap();
            for file in [
                "runtime.txt",
                "trades.json",
                "equity.csv",
                "fills.csv",
                "report.json",
            ] {
                std::fs::write(folder.join(file), b"test").unwrap();
            }
        }
        std::fs::write(
            outputs[1].join("simulation-config.json"),
            r#"{"session":"linked-session"}"#,
        )
        .unwrap();
        let unrelated = reports.join("other");
        std::fs::create_dir_all(&unrelated).unwrap();
        std::fs::write(
            unrelated.join("run.json"),
            r#"{"origin":"other/original.py","entry":"strategy.py"}"#,
        )
        .unwrap();
        let plan = source_plan(
            &choice,
            std::slice::from_ref(&choice),
            &[reports.clone(), simulations.clone()],
        )
        .unwrap();
        assert!(outputs.iter().all(|folder| plan.targets.contains(folder)));
        assert!(!plan.targets.contains(&unrelated));
        put_plans_with(
            &base.join("state"),
            "backtests",
            vec![plan],
            &[library, reports, simulations],
            Mode::Permanent,
            |_| panic!("permanent delete must not recycle"),
        )
        .unwrap();
        assert!(!choice.folder.exists() && outputs.iter().all(|p| !p.exists()));
        assert!(unrelated.exists());
        assert_eq!(
            std::fs::read_to_string(origin).unwrap(),
            "print('original')"
        );
        assert!(entries_at(&base.join("state"), "simulations")[0]
            .hidden_ids
            .contains(&"linked-session".into()));
        cleanup(&base);
    }
    #[test]
    fn recycled_batch_restores_each_group_without_hiding_other_restored_files() {
        let base = std::env::temp_dir().join(format!(
            "btcq-recycle-restore-{:016x}",
            rand::random::<u64>()
        ));
        let allowed = base.join("files");
        let bin = base.join("mock-bin");
        let state = base.join("state");
        std::fs::create_dir_all(&allowed).unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        let paths = [allowed.join("a"), allowed.join("b")];
        for path in &paths {
            std::fs::create_dir(path).unwrap();
            std::fs::write(path.join("output.txt"), b"complete output").unwrap();
        }
        let plans = paths
            .iter()
            .enumerate()
            .map(|(i, path)| Plan {
                targets: vec![path.clone()],
                hidden_ids: vec![i.to_string()],
                ..Default::default()
            })
            .collect();
        put_plans_with(
            &state,
            "simulations",
            plans,
            std::slice::from_ref(&allowed),
            Mode::Recycle,
            |targets| {
                for (i, path) in targets.iter().enumerate() {
                    std::fs::rename(path, bin.join(i.to_string())).map_err(|e| e.to_string())?;
                }
                Ok(())
            },
        )
        .unwrap();
        assert!(paths.iter().all(|p| !p.exists()));
        assert_eq!(entries_at(&state, "simulations")[0].hidden_ids.len(), 2);
        std::fs::rename(bin.join("0"), &paths[0]).unwrap();
        assert_eq!(entries_at(&state, "simulations")[0].hidden_ids, vec!["1"]);
        std::fs::rename(bin.join("1"), &paths[1]).unwrap();
        assert!(entries_at(&state, "simulations").is_empty());
        assert!(paths
            .iter()
            .all(|p| std::fs::read(p.join("output.txt")).unwrap() == b"complete output"));
        cleanup(&base);
    }
    #[test]
    fn recycle_failure_tracks_only_completed_groups_and_never_falls_back_to_permanent() {
        let base = std::env::temp_dir().join(format!(
            "btcq-recycle-failure-{:016x}",
            rand::random::<u64>()
        ));
        let allowed = base.join("files");
        let state = base.join("state");
        std::fs::create_dir_all(&allowed).unwrap();
        let a = allowed.join("a");
        let b = allowed.join("b");
        let recycled = base.join("saved-a");
        std::fs::write(&a, b"first").unwrap();
        std::fs::write(&b, b"second").unwrap();
        let plans = [&a, &b]
            .iter()
            .enumerate()
            .map(|(i, path)| Plan {
                targets: vec![(*path).clone()],
                hidden_ids: vec![i.to_string()],
                ..Default::default()
            })
            .collect();
        assert!(put_plans_with(
            &state,
            "simulations",
            plans,
            &[allowed.clone()],
            Mode::Recycle,
            |targets| {
                std::fs::rename(&targets[0], &recycled).unwrap();
                Err("locked".into())
            }
        )
        .is_err());
        assert_eq!(std::fs::read(&b).unwrap(), b"second");
        assert_eq!(std::fs::read(&recycled).unwrap(), b"first");
        assert_eq!(entries_at(&state, "simulations")[0].hidden_ids, vec!["0"]);
        std::fs::rename(recycled, a).unwrap();
        assert!(entries_at(&state, "simulations").is_empty());
        cleanup(&base);
    }
    #[test]
    fn recycle_validates_the_whole_batch_before_touching_any_file() {
        let base = std::env::temp_dir().join(format!(
            "btcq-recycle-validation-{:016x}",
            rand::random::<u64>()
        ));
        let allowed = base.join("files");
        std::fs::create_dir_all(&allowed).unwrap();
        let a = allowed.join("a");
        let outside = base.join("outside");
        std::fs::write(&a, b"keep").unwrap();
        std::fs::write(&outside, b"keep").unwrap();
        let plans = [&a, &outside]
            .iter()
            .map(|p| Plan {
                targets: vec![(*p).clone()],
                ..Default::default()
            })
            .collect();
        assert!(put_plans_with(
            &base.join("state"),
            "research",
            plans,
            &[allowed],
            Mode::Recycle,
            |_| panic!("validation must finish first")
        )
        .is_err());
        assert!(a.exists() && outside.exists());
        cleanup(&base);
    }
    #[test]
    fn records_without_local_files_get_a_recoverable_receipt() {
        let base = std::env::temp_dir().join(format!(
            "btcq-recycle-receipt-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&base).unwrap();
        let state = base.join("state");
        let saved = base.join("receipt-in-bin");
        let (entry, _) = put_plans_with(
            &state,
            "simulations",
            vec![Plan {
                hidden_ids: vec!["history-id".into()],
                ..Default::default()
            }],
            &[],
            Mode::Recycle,
            |targets| {
                assert_eq!(targets.len(), 1);
                std::fs::rename(&targets[0], &saved).map_err(|e| e.to_string())
            },
        )
        .unwrap();
        assert_eq!(
            entries_at(&state, "simulations")[0].hidden_ids,
            vec!["history-id"]
        );
        std::fs::rename(saved, &entry.targets[0]).unwrap();
        assert!(entries_at(&state, "simulations").is_empty());
        cleanup(&base);
    }
    #[test]
    fn permanent_batch_validates_every_target_and_keeps_only_markers() {
        let base =
            std::env::temp_dir().join(format!("btcq-permanent-{:016x}", rand::random::<u64>()));
        let allowed = base.join("files");
        let state = base.join("state");
        std::fs::create_dir_all(allowed.join("bundle")).unwrap();
        let a = allowed.join("a.ipynb");
        let b = allowed.join("bundle/code.py");
        let original = base.join("original.py");
        for path in [&a, &b, &original] {
            std::fs::write(path, b"unique-data").unwrap();
        }
        let make = |path: &Path| Plan {
            targets: vec![path.into()],
            ..Default::default()
        };
        for invalid in [&original, &allowed.join("missing.py")] {
            assert!(put_plans_at(
                &state,
                "research",
                vec![make(&a), make(invalid)],
                std::slice::from_ref(&allowed)
            )
            .is_err());
            assert!(a.exists() && b.exists());
        }
        assert!(put_plans_at(
            &state,
            "research",
            vec![make(&allowed)],
            std::slice::from_ref(&allowed)
        )
        .is_err());
        put_plans_at(
            &state,
            "research",
            vec![make(&a), make(&allowed.join("bundle")), make(&b)],
            std::slice::from_ref(&allowed),
        )
        .unwrap();
        assert!(!a.exists() && !b.exists() && !allowed.join("bundle").exists());
        assert_eq!(std::fs::read(&original).unwrap(), b"unique-data");
        for entry in std::fs::read_dir(&state).unwrap().flatten() {
            assert!(!entry.path().join("files").exists());
        }
        assert_eq!(entries_at(&state, "research").len(), 1);
        assert!(base
            .canonicalize()
            .unwrap()
            .starts_with(std::env::temp_dir().canonicalize().unwrap()));
        std::fs::remove_dir_all(base).unwrap();
    }
}
