//! Persistent MRU state (`~/.config/ferrum/state.json`): recently opened
//! folders, per-folder file history, recently used commands. Open Recent also
//! offers folders known to VS Code.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

const MAX_FOLDERS: usize = 50;
const MAX_FILES: usize = 50;

#[derive(Default, Serialize, Deserialize)]
pub struct State {
    #[serde(default)]
    folders: Vec<PathBuf>,
    #[serde(default)]
    files: HashMap<String, Vec<PathBuf>>,
    #[serde(default)]
    commands: Vec<String>,
    /// Diff editor layout (VS Code: `diffEditor.renderSideBySide` = false).
    #[serde(default)]
    diff_inline: bool,
    /// Markdown files open as a preview (the mode last switched to).
    #[serde(default)]
    markdown_preview: bool,
    /// CSV files open as text, not as a table (the mode last switched to).
    #[serde(default)]
    csv_as_text: bool,
}

fn path() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("HOME")?).join(".config/ferrum/state.json"))
}

impl State {
    pub fn load() -> Self {
        path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        if let Some(p) = path() {
            let _ = std::fs::create_dir_all(p.parent().unwrap());
            let _ = std::fs::write(p, serde_json::to_string_pretty(self).unwrap_or_default());
        }
    }

    /// Copy VS Code's known folders into ferrum's own history (after the
    /// ones ferrum already has), so they survive uninstalling VS Code.
    pub fn import_vscode_folders(&mut self) {
        for p in vscode_folders() {
            if !self.folders.contains(&p) && self.folders.len() < MAX_FOLDERS {
                self.folders.push(p);
            }
        }
    }

    pub fn touch_folder(&mut self, root: &Path) {
        mru_push(&mut self.folders, root.to_path_buf(), MAX_FOLDERS);
    }

    pub fn touch_file(&mut self, root: &Path, file: &Path) {
        let list = self
            .files
            .entry(root.to_string_lossy().into_owned())
            .or_default();
        mru_push(list, file.to_path_buf(), MAX_FILES);
    }

    pub fn file_history(&self, root: &Path) -> Vec<PathBuf> {
        self.files
            .get(root.to_string_lossy().as_ref())
            .cloned()
            .unwrap_or_default()
    }

    pub fn touch_command(&mut self, id: &str) {
        mru_push(&mut self.commands, id.to_string(), 20);
    }

    pub fn recent_commands(&self) -> &[String] {
        &self.commands
    }

    pub fn diff_inline(&self) -> bool {
        self.diff_inline
    }

    pub fn markdown_preview(&self) -> bool {
        self.markdown_preview
    }

    pub fn set_markdown_preview(&mut self, on: bool) {
        self.markdown_preview = on;
    }

    pub fn csv_preview(&self) -> bool {
        !self.csv_as_text
    }

    pub fn set_csv_preview(&mut self, on: bool) {
        self.csv_as_text = !on;
    }

    pub fn set_diff_inline(&mut self, inline: bool) {
        self.diff_inline = inline;
    }

    /// Open Recent list: ferrum's own history, then VS Code's folders.
    /// Excludes the current folder and folders that no longer exist.
    pub fn recent_folders(&self, current: &Path) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = Vec::new();
        for p in self.folders.iter().cloned().chain(vscode_folders()) {
            if p != current && p.is_dir() && !out.contains(&p) {
                out.push(p);
            }
        }
        out
    }
}

/// Repositories hidden from Source Control. A file of its own, read again
/// before each change: every window is a process with its own [`State`], and
/// they overwrite each other's `state.json`.
fn hidden_repos_path() -> PathBuf {
    crate::config::dir().join("hidden_repos.json")
}

pub fn hidden_repos() -> Vec<PathBuf> {
    read_hidden(&hidden_repos_path())
}

pub fn set_repo_hidden(root: &Path, hidden: bool) {
    write_hidden(&hidden_repos_path(), root, hidden);
}

fn read_hidden(file: &Path) -> Vec<PathBuf> {
    std::fs::read_to_string(file)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn write_hidden(file: &Path, root: &Path, hidden: bool) {
    let mut list = read_hidden(file);
    list.retain(|r| r != root);
    if hidden {
        list.push(root.to_path_buf());
    }
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(
        file,
        serde_json::to_string_pretty(&list).unwrap_or_default(),
    );
}

fn mru_push<T: PartialEq>(list: &mut Vec<T>, item: T, max: usize) {
    list.retain(|x| *x != item);
    list.insert(0, item);
    list.truncate(max);
}

/// Folders from VS Code's global storage: open windows first, then every
/// folder it associated with a profile (newest last there, so reversed).
fn vscode_folders() -> Vec<PathBuf> {
    let Some(json) = crate::config::vscode_user_dirs()
        .into_iter()
        .find_map(|d| std::fs::read_to_string(d.join("globalStorage/storage.json")).ok())
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
    else {
        return Vec::new();
    };
    let mut uris: Vec<String> = Vec::new();
    if let Some(f) = json
        .pointer("/windowsState/lastActiveWindow/folder")
        .and_then(Value::as_str)
    {
        uris.push(f.to_string());
    }
    for w in json
        .pointer("/windowsState/openedWindows")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(f) = w.get("folder").and_then(Value::as_str) {
            uris.push(f.to_string());
        }
    }
    if let Some(ws) = json
        .pointer("/profileAssociations/workspaces")
        .and_then(Value::as_object)
    {
        uris.extend(ws.keys().rev().cloned());
    }
    uris.iter().filter_map(|u| file_uri_to_path(u)).collect()
}

/// "file:///Users/me/my%20dir" -> /Users/me/my dir
fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let raw = uri.strip_prefix("file://")?;
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(b) = u8::from_str_radix(&raw[i + 1..i + 3], 16)
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).ok().map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore] // reads the local VS Code state
    fn lists_vscode_folders() {
        let f = State::default().recent_folders(Path::new("/nonexistent"));
        println!("{} folders, first: {:?}", f.len(), &f[..f.len().min(5)]);
    }

    #[test]
    fn mru_and_uris() {
        let mut v = vec![1, 2, 3];
        mru_push(&mut v, 3, 3);
        assert_eq!(v, vec![3, 1, 2]);
        assert_eq!(
            file_uri_to_path("file:///Users/a/my%20dir"),
            Some(PathBuf::from("/Users/a/my dir"))
        );
        assert_eq!(file_uri_to_path("vscode-remote://x"), None);
    }
}

#[cfg(test)]
mod hidden_tests {
    use super::{read_hidden, write_hidden};
    use std::path::{Path, PathBuf};

    #[test]
    fn hidden_repos_survive_and_come_back() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("cfg/hidden.json");
        assert!(read_hidden(&file).is_empty());
        write_hidden(&file, Path::new("/a"), true);
        write_hidden(&file, Path::new("/b"), true);
        write_hidden(&file, Path::new("/a"), true);
        assert_eq!(
            read_hidden(&file),
            [PathBuf::from("/b"), PathBuf::from("/a")]
        );
        write_hidden(&file, Path::new("/b"), false);
        assert_eq!(read_hidden(&file), [PathBuf::from("/a")]);
    }
}
