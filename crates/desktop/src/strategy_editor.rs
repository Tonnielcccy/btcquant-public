//! 内置 Python 工作区：编辑导入副本，保存前检查外部修改，保留有界撤销历史。
use crate::code_editor::Content;
use crate::strategy_files::Choice;
use iced::widget::text_editor::{Action, Edit, Motion};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Snapshot {
    text: String,
    cursor: (usize, usize),
}
pub struct Workspace {
    pub content: Content,
    pub files: Vec<PathBuf>,
    pub current: PathBuf,
    pub dirty: bool,
    root: PathBuf,
    saved_disk: String,
    saved_buffer: String,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    last_insert: Option<Instant>,
}
impl Workspace {
    pub fn load(choice: &Choice) -> Result<Self, String> {
        let mut files = vec![];
        python_files(&choice.folder, &choice.folder, 0, &mut files);
        files.sort();
        let mut workspace = Self {
            content: Content::new(),
            files,
            current: PathBuf::new(),
            dirty: false,
            root: choice.folder.clone(),
            saved_disk: String::new(),
            saved_buffer: String::new(),
            undo: vec![],
            redo: vec![],
            last_insert: None,
        };
        workspace.open(&choice.manifest.entry)?;
        Ok(workspace)
    }
    fn checked(&self, relative: &Path) -> Result<PathBuf, String> {
        if relative.as_os_str().is_empty()
            || !relative
                .components()
                .all(|c| matches!(c, Component::Normal(_)))
        {
            return Err("文件路径无效".into());
        }
        let target = self.root.join(relative);
        let resolved = target
            .canonicalize()
            .map_err(|e| format!("无法打开文件：{e}"))?;
        let root = self.root.canonicalize().map_err(|e| e.to_string())?;
        if resolved == root || !resolved.starts_with(root) {
            return Err("文件不在当前策略工作区内".into());
        }
        Ok(target)
    }
    pub fn open(&mut self, relative: &Path) -> Result<(), String> {
        if self.current == relative {
            return Ok(());
        }
        self.save()?;
        let target = self.checked(relative)?;
        let source = crate::strategy_files::read_source(&target)?;
        self.saved_disk = std::fs::read_to_string(&target).map_err(|e| e.to_string())?;
        self.content = Content::with_text(&source);
        self.saved_buffer = self.content.text();
        self.current = relative.to_owned();
        self.dirty = false;
        self.undo.clear();
        self.redo.clear();
        self.last_insert = None;
        Ok(())
    }
    pub fn save(&mut self) -> Result<(), String> {
        if !self.dirty {
            return Ok(());
        }
        let target = self.checked(&self.current)?;
        let disk = std::fs::read_to_string(&target).map_err(|e| format!("保存失败：{e}"))?;
        if disk != self.saved_disk {
            return Err("文件已被外部修改，当前编辑内容已保留，未覆盖磁盘文件。请先复制当前代码，再重新打开文件。".into());
        }
        let text = self.content.text();
        if text.trim().is_empty() {
            return Err("文件为空，请编写代码后再保存。".into());
        }
        let temporary =
            target.with_file_name(format!(".btcq-save-{:016x}.tmp", rand::random::<u64>()));
        let result = (|| {
            std::fs::write(&temporary, &text).map_err(|e| e.to_string())?;
            std::fs::set_permissions(
                &temporary,
                std::fs::metadata(&target)
                    .map_err(|e| e.to_string())?
                    .permissions(),
            )
            .map_err(|e| e.to_string())?;
            std::fs::rename(&temporary, &target).map_err(|e| e.to_string())
        })();
        if let Err(error) = result {
            let _ = std::fs::remove_file(&temporary);
            return Err(format!("保存失败，编辑内容已保留：{error}"));
        }
        self.saved_disk = text.clone();
        self.saved_buffer = text;
        self.dirty = false;
        self.last_insert = None;
        Ok(())
    }
    fn snapshot(&self) -> Snapshot {
        Snapshot {
            text: self.content.text(),
            cursor: self.content.cursor_position(),
        }
    }
    fn remember(&mut self, group_insert: bool) {
        let now = Instant::now();
        let grouped = group_insert
            && self
                .last_insert
                .is_some_and(|last| now.duration_since(last) < Duration::from_millis(450));
        if !grouped {
            self.undo.push(self.snapshot());
        }
        self.redo.clear();
        self.last_insert = group_insert.then_some(now);
        while self.undo.len() > 100
            || self.undo.iter().map(|s| s.text.len()).sum::<usize>() > 16 * 1024 * 1024
        {
            self.undo.remove(0);
        }
    }
    pub fn perform(&mut self, action: Action) {
        if action.is_edit() {
            self.remember(matches!(action, Action::Edit(Edit::Insert(_))));
        } else {
            self.last_insert = None;
        }
        self.content.perform(action);
        self.dirty = self.content.text() != self.saved_buffer;
    }
    pub fn enter(&mut self) {
        let (line, column) = self.content.cursor_position();
        let prefix = self
            .content
            .line(line)
            .map(|s| s.get(..column).unwrap_or("").to_owned())
            .unwrap_or_default();
        let mut indent: String = prefix
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        if prefix.trim_end().ends_with(':') {
            indent.push_str("    ");
        }
        self.perform(Action::Edit(Edit::Paste(Arc::new(format!("\n{indent}")))));
    }
    pub fn indent(&mut self, outdent: bool) {
        if !outdent {
            self.perform(Action::Edit(Edit::Paste(Arc::new("    ".into()))));
            return;
        }
        let (line, column) = self.content.cursor_position();
        let remove = self
            .content
            .line(line)
            .map(|s| {
                s.get(..column)
                    .unwrap_or("")
                    .chars()
                    .rev()
                    .take(4)
                    .take_while(|c| *c == ' ')
                    .count()
            })
            .unwrap_or(0);
        if remove > 0 {
            self.remember(false);
            for _ in 0..remove {
                self.content.perform(Action::Edit(Edit::Backspace));
            }
            self.dirty = self.content.text() != self.saved_buffer;
        }
    }
    pub fn undo(&mut self, redo: bool) {
        let snapshot = if redo {
            self.redo.pop()
        } else {
            self.undo.pop()
        };
        if let Some(snapshot) = snapshot {
            let current = self.snapshot();
            if redo {
                self.undo.push(current);
            } else {
                self.redo.push(current);
            }
            self.content = Content::with_text(&snapshot.text);
            self.content.perform(Action::Move(Motion::DocumentStart));
            for _ in 0..snapshot.cursor.0 {
                self.content.perform(Action::Move(Motion::Down));
            }
            self.content.perform(Action::Move(Motion::Home));
            let columns = snapshot
                .text
                .lines()
                .nth(snapshot.cursor.0)
                .and_then(|line| line.get(..snapshot.cursor.1))
                .map(|s| s.chars().count())
                .unwrap_or(0);
            for _ in 0..columns {
                self.content.perform(Action::Move(Motion::Right));
            }
            self.dirty = self.content.text() != self.saved_buffer;
        }
        self.last_insert = None;
    }
}
fn python_files(root: &Path, folder: &Path, depth: usize, files: &mut Vec<PathBuf>) {
    if depth > 8 || files.len() >= 200 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        if files.len() >= 200 {
            break;
        }
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_symlink() {
            continue;
        }
        let path = entry.path();
        if kind.is_dir() {
            if matches!(
                entry.file_name().to_str(),
                Some(".git" | ".venv" | "venv" | "__pycache__" | "node_modules")
            ) {
                continue;
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if entry
                    .metadata()
                    .is_ok_and(|m| m.file_attributes() & 0x400 != 0)
                {
                    continue;
                }
            }
            python_files(root, &path, depth + 1, files);
        } else if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("py"))
        {
            if let Ok(relative) = path.strip_prefix(root) {
                files.push(relative.into());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn workspace() -> (PathBuf, Choice) {
        let root = std::env::temp_dir().join(format!("btcq-editor-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&root).unwrap();
        let source = root.join("original.py");
        std::fs::write(&source, "print('original')\n").unwrap();
        let choice =
            crate::strategy_files::import_into(&root.join("library"), &source, None).unwrap();
        (root, choice)
    }
    #[test]
    fn editing_save_undo_and_external_conflict_preserve_original_files() {
        let (root, choice) = workspace();
        let mut editor = Workspace::load(&choice).unwrap();
        editor.perform(Action::SelectAll);
        editor.perform(Action::Edit(Edit::Paste(Arc::new(
            "print('edited')\n".into(),
        ))));
        assert!(editor.dirty);
        editor.undo(false);
        assert!(!editor.dirty);
        editor.undo(true);
        assert!(editor.dirty);
        editor.save().unwrap();
        assert_eq!(
            std::fs::read_to_string(choice.path()).unwrap(),
            "print('edited')\n"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("original.py")).unwrap(),
            "print('original')\n"
        );
        editor.perform(Action::Edit(Edit::Insert('#')));
        std::fs::write(choice.path(), "print('external')\n").unwrap();
        assert!(editor.save().is_err());
        assert!(editor.dirty);
        assert_eq!(
            std::fs::read_to_string(choice.path()).unwrap(),
            "print('external')\n"
        );
        assert!(editor.open(Path::new("../original.py")).is_err());
    }
    #[test]
    fn auto_indent_and_switching_files_save_the_current_module() {
        let (_, choice) = workspace();
        std::fs::write(choice.folder.join("helper.py"), "value = 1\n").unwrap();
        let mut editor = Workspace::load(&choice).unwrap();
        editor.perform(Action::SelectAll);
        editor.perform(Action::Edit(Edit::Paste(Arc::new("if True:".into()))));
        editor.enter();
        assert!(editor.content.text().contains("\n    "));
        editor.indent(true);
        assert_eq!(editor.content.text(), "if True:\n");
        editor.open(Path::new("helper.py")).unwrap();
        assert_eq!(
            std::fs::read_to_string(choice.path()).unwrap(),
            "if True:\n"
        );
        assert_eq!(editor.files.len(), 2);
    }
}
