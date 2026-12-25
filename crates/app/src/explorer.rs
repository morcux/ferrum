//! VS Code-style Explorer: lazily loaded tree, 22px rows, 8px indent, codicon
//! twisties, Seti file icons, git decorations (colors + letter badges, folders
//! inherit their children's color), dimmed gitignored entries, keyboard nav.
//! New File / New Folder / Rename / Delete: header buttons, the context menu,
//! F2 and ⌘⌫ (Delete elsewhere); names are typed in a row of the tree.
//! Files are dragged onto folders (⌥ copies), dropped from Finder (copied
//! in) or into the Claude chat; ⌘C / ⌘X / ⌘V copy, cut and paste them (Finder
//! copies paste too), ⌥⌘C / ⇧⌥⌘C copy the (relative) path, ⌥⌘R reveals the
//! file in Finder, ⌘L mentions it in the chat.

mod file_ops;
mod render;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::*;
use gpui_component::input::{Escape, Input, InputEvent, InputState};
use gpui_component::menu::ContextMenuExt as _;

use crate::ui::{self, wb};

actions!(
    explorer,
    [
        NewFile,
        NewFolder,
        RenameEntry,
        DeleteEntry,
        CopyFile,
        CutFile,
        PasteFile
    ]
);

/// Files being dragged from the explorer (to a folder, or into the chat).
#[derive(Clone)]
pub struct DraggedPaths {
    pub paths: Vec<PathBuf>,
}

impl Render for DraggedPaths {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let name = match self.paths.as_slice() {
            [one] => one
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            many => format!("{} items", many.len()),
        };
        let fg = wb(cx, "foreground");
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(8.))
            .py(px(3.))
            .rounded(px(4.))
            .text_size(px(13.))
            .text_color(fg)
            .bg(wb(cx, "list.activeSelectionBackground"))
            .opacity(0.9)
            .children(self.paths.first().map(|p| ui::file_icon(cx, p, fg)))
            .child(name)
    }
}

/// Files copied (⌘C) or cut (⌘X) in an explorer, shared by all of them.
/// `text` is what went to the system clipboard: if that changed since,
/// the user copied something else and ⌘V uses the system clipboard.
struct FileClipboard {
    paths: Vec<PathBuf>,
    cut: bool,
    text: String,
}

impl Global for FileClipboard {}

const ROW_H: f32 = 22.;
const INDENT: f32 = 8.;
/// files.exclude defaults
const EXCLUDE: &[&str] = &[".git", ".svn", ".hg", "CVS", ".DS_Store", "Thumbs.db"];

pub enum ExplorerEvent {
    Open(PathBuf),
    Remove(PathBuf),
    /// The user asked for these; the workspace does them (it knows the open editors).
    Create {
        path: PathBuf,
        dir: bool,
    },
    Rename {
        from: PathBuf,
        to: PathBuf,
    },
    Delete(PathBuf),
    /// Copy (or move, `cut`) these into `dir`: paste, drag and drop.
    Paste {
        from: Vec<PathBuf>,
        dir: PathBuf,
        cut: bool,
    },
    /// ⌘L: mention the file in the Claude chat.
    AddToChat(PathBuf),
}

#[derive(Clone, PartialEq)]
enum EditKind {
    NewFile,
    NewFolder,
    Rename(PathBuf),
}

/// The name being typed in the tree: a new entry in `dir`, or a rename.
struct Edit {
    kind: EditKind,
    dir: PathBuf,
    input: Entity<InputState>,
    error: Option<String>,
    _sub: Subscription,
}

#[derive(Clone)]
struct Entry {
    path: PathBuf,
    name: String,
    is_dir: bool,
    ignored: bool,
    /// Files nested under this one (explorer.fileNesting).
    nested: Vec<Entry>,
}

struct Row {
    entry: Entry,
    depth: usize,
    /// The row of a new entry whose name is being typed.
    new: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum DecoKind {
    Ignored,
    Added,
    Untracked,
    Renamed,
    Modified,
    Deleted,
    Conflict,
}

#[derive(Clone, Copy)]
struct Deco {
    kind: DecoKind,
    letter: Option<&'static str>,
}

pub struct Explorer {
    root: PathBuf,
    repos: Vec<Rc<git::Repo>>,
    expanded: HashSet<PathBuf>,
    children: HashMap<PathBuf, Vec<Entry>>,
    rows: Vec<Row>,
    selected: Option<PathBuf>,
    decos: HashMap<PathBuf, Deco>,
    /// path -> (errors, warnings); folders get their children's worst.
    problems: HashMap<PathBuf, (usize, usize)>,
    root_open: bool,
    removable: bool,
    nester: crate::nesting::Nester,
    /// Nest parents the user collapsed (nests start expanded, fileNesting.expand).
    nest_collapsed: HashSet<PathBuf>,
    nest_expand_default: bool,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    edit: Option<Edit>,
    /// A mouse press landed on a row (not on the empty space below the tree).
    row_pressed: bool,
}

impl EventEmitter<ExplorerEvent> for Explorer {}

impl Explorer {
    pub fn new(root: PathBuf, repos: Vec<Rc<git::Repo>>, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            root,
            repos,
            expanded: HashSet::new(),
            children: HashMap::new(),
            rows: Vec::new(),
            selected: None,
            decos: HashMap::new(),
            problems: HashMap::new(),
            root_open: true,
            removable: false,
            nester: crate::nesting::Nester::from_settings(
                crate::vscode_theme::workbench(cx).settings(),
            ),
            nest_collapsed: HashSet::new(),
            nest_expand_default: crate::vscode_theme::workbench(cx)
                .settings()
                .get("explorer.fileNesting.expand")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(true),
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            edit: None,
            row_pressed: false,
        };
        this.rebuild();
        this
    }

    pub fn removable(mut self) -> Self {
        self.removable = true;
        self
    }

    pub fn is_open(&self) -> bool {
        self.root_open
    }

    pub fn root(&self) -> &std::path::Path {
        &self.root
    }

    pub fn root_name(&self) -> String {
        self.root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// A repository was created or deleted (affects ignored-file dimming).
    pub fn set_repos(&mut self, repos: Vec<Rc<git::Repo>>, cx: &mut Context<Self>) {
        self.repos = repos;
        self.refresh(cx);
    }

    /// Re-read every loaded directory (after file system changes).
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.children.clear();
        self.rebuild();
        cx.notify();
    }

    /// Git status -> decorations; changed files color their ancestor folders.
    pub fn set_git(
        &mut self,
        changes: &[(std::path::PathBuf, Vec<git::FileStatus>)],
        cx: &mut Context<Self>,
    ) {
        self.decos.clear();
        for (repo_root, list) in changes {
            for f in list {
                let (kind, letter) = match f.kind {
                    git::ChangeKind::Added => (DecoKind::Added, "A"),
                    git::ChangeKind::Modified | git::ChangeKind::TypeChange => {
                        (DecoKind::Modified, "M")
                    }
                    git::ChangeKind::Deleted => (DecoKind::Deleted, "D"),
                    git::ChangeKind::Renamed => (DecoKind::Renamed, "R"),
                    git::ChangeKind::Untracked => (DecoKind::Untracked, "U"),
                    git::ChangeKind::Conflicted => (DecoKind::Conflict, "!"),
                };
                let path = repo_root.join(f.path.to_string_lossy().trim_end_matches('/'));
                let d = self.decos.entry(path.clone()).or_insert(Deco {
                    kind,
                    letter: Some(letter),
                });
                if kind > d.kind {
                    *d = Deco {
                        kind,
                        letter: Some(letter),
                    };
                }
                for anc in path.ancestors().skip(1) {
                    if !anc.starts_with(&self.root) || anc == self.root {
                        break;
                    }
                    let d = self
                        .decos
                        .entry(anc.to_path_buf())
                        .or_insert(Deco { kind, letter: None });
                    if kind > d.kind {
                        d.kind = kind;
                    }
                }
            }
        }
        cx.notify();
    }

    pub fn set_problems(
        &mut self,
        files: HashMap<PathBuf, (usize, usize)>,
        cx: &mut Context<Self>,
    ) {
        let mut all = files.clone();
        for (path, (e, w)) in &files {
            for anc in path.ancestors().skip(1) {
                if !anc.starts_with(&self.root) || anc == self.root {
                    break;
                }
                let entry = all.entry(anc.to_path_buf()).or_insert((0, 0));
                if !files.contains_key(anc) {
                    entry.0 += e;
                    entry.1 += w;
                }
            }
        }
        self.problems = all;
        cx.notify();
    }

    /// Expand ancestors, select and scroll to `path`.
    pub fn reveal(&mut self, path: &Path, cx: &mut Context<Self>) {
        for anc in path.ancestors().skip(1) {
            if !anc.starts_with(&self.root) || anc == self.root {
                break;
            }
            self.expanded.insert(anc.to_path_buf());
        }
        self.selected = Some(path.to_path_buf());
        self.rebuild();
        if let Some(ix) = self.rows.iter().position(|r| r.entry.path == path) {
            self.scroll.scroll_to_item(ix, ScrollStrategy::Center);
        }
        cx.notify();
    }

    fn load_dir(&mut self, dir: &Path) -> Vec<Entry> {
        if let Some(c) = self.children.get(dir) {
            return c.clone();
        }
        let mut entries: Vec<Entry> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                if EXCLUDE.contains(&name.as_str()) {
                    return None;
                }
                let path = e.path();
                // follow symlinks like VS Code does
                let is_dir = std::fs::metadata(&path)
                    .map(|m| m.is_dir())
                    .unwrap_or(false);
                let ignored = crate::repos::repo_for(&self.repos, &path)
                    .and_then(|r| {
                        crate::repos::rel(r, &path)
                            .filter(|p| !p.as_os_str().is_empty())
                            .map(|rel| r.is_ignored(rel))
                    })
                    .unwrap_or(false);
                Some(Entry {
                    path,
                    name,
                    is_dir,
                    ignored,
                    nested: Vec::new(),
                })
            })
            .collect();
        // explorer.sortOrder "default": folders first, then case-insensitive name
        entries.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        if !self.nester.is_empty() {
            let names: Vec<String> = entries
                .iter()
                .filter(|e| !e.is_dir)
                .map(|e| e.name.clone())
                .collect();
            let dirname = dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let nests = self.nester.nest(&dirname, &names);
            if !nests.is_empty() {
                let nested_names: HashSet<&String> = nests.values().flatten().collect();
                let mut by_name: HashMap<String, Entry> = entries
                    .iter()
                    .filter(|e| !e.is_dir && nested_names.contains(&e.name))
                    .map(|e| (e.name.clone(), e.clone()))
                    .collect();
                entries.retain(|e| e.is_dir || !nested_names.contains(&e.name));
                for e in &mut entries {
                    if let Some(kids) = nests.get(&e.name) {
                        e.nested = kids.iter().filter_map(|k| by_name.remove(k)).collect();
                    }
                }
            }
        }
        self.children.insert(dir.to_path_buf(), entries.clone());
        entries
    }

    fn rebuild(&mut self) {
        let mut rows = Vec::new();
        if self.root_open {
            let root = self.root.clone();
            self.push_rows(&root, 0, &mut rows);
        }
        self.rows = rows;
    }

    fn push_rows(&mut self, dir: &Path, depth: usize, rows: &mut Vec<Row>) {
        if let Some(e) = self
            .edit
            .as_ref()
            .filter(|e| e.dir == dir && !matches!(e.kind, EditKind::Rename(_)))
        {
            let entry = Entry {
                path: dir.join("\0new"),
                name: String::new(),
                is_dir: e.kind == EditKind::NewFolder,
                ignored: false,
                nested: Vec::new(),
            };
            rows.push(Row {
                entry,
                depth,
                new: true,
            });
        }
        for entry in self.load_dir(dir) {
            let expand = entry.is_dir && self.expanded.contains(&entry.path);
            let path = entry.path.clone();
            let nested = if self.nest_open(&entry) {
                entry.nested.clone()
            } else {
                Default::default()
            };
            rows.push(Row {
                entry,
                depth,
                new: false,
            });
            if expand {
                self.push_rows(&path, depth + 1, rows);
            }
            for n in nested {
                rows.push(Row {
                    entry: n,
                    depth: depth + 1,
                    new: false,
                });
            }
        }
    }

    fn nest_open(&self, e: &Entry) -> bool {
        !e.nested.is_empty() && (self.nest_collapsed.contains(&e.path) != self.nest_expand_default)
    }

    fn toggle_nest(&mut self, path: &Path, cx: &mut Context<Self>) {
        if !self.nest_collapsed.remove(path) {
            self.nest_collapsed.insert(path.to_path_buf());
        }
        self.rebuild();
        cx.notify();
    }

    fn toggle(&mut self, path: &Path) {
        if !self.expanded.remove(path) {
            self.expanded.insert(path.to_path_buf());
        }
        self.rebuild();
    }

    /// The selected entry, unless nothing (or the root itself) is selected.
    fn selected_entry(&self) -> Option<PathBuf> {
        self.selected
            .clone()
            .filter(|p| p.starts_with(&self.root) && *p != self.root)
    }

    /// The selected entry's path for an action that reached the explorer
    /// (focused, or its context menu); with nothing selected the workspace
    /// does it for the active editor.
    fn selected_for_action(&self, _: &Window, cx: &mut Context<Self>) -> Option<PathBuf> {
        let path = self.selected_entry();
        if path.is_none() {
            cx.propagate();
        }
        path
    }

    fn click(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(ix).filter(|r| !r.new) else {
            return;
        };
        let entry = row.entry.clone();
        self.selected = Some(entry.path.clone());
        window.focus(&self.focus, cx);
        if entry.is_dir {
            self.toggle(&entry.path);
        } else {
            cx.emit(ExplorerEvent::Open(entry.path));
        }
        cx.notify();
    }

    fn selected_ix(&self) -> Option<usize> {
        let sel = self.selected.as_ref()?;
        self.rows.iter().position(|r| &r.entry.path == sel)
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.edit.is_some() {
            return; // keys belong to the name being typed
        }
        let ix = self.selected_ix();
        let last = self.rows.len().saturating_sub(1);
        let target = match ev.keystroke.key.as_str() {
            "f2" => return self.rename_selected(window, cx),
            // ⌘⌫ on macOS, Delete elsewhere (and on a Mac's full keyboard)
            "delete" => return self.delete_selected(window, cx),
            "backspace" if ui::secondary(&ev.keystroke.modifiers) && cfg!(target_os = "macos") => {
                return self.delete_selected(window, cx);
            }
            // ⌘↓ opens, like Finder and VS Code on macOS
            "down" if ui::secondary(&ev.keystroke.modifiers) => {
                if let Some(i) = ix {
                    self.click(i, window, cx);
                }
                return;
            }
            "down" => Some(ix.map_or(0, |i| (i + 1).min(last))),
            "up" => Some(ix.map_or(0, |i| i.saturating_sub(1))),
            "right" => {
                if let Some(i) = ix {
                    let e = self.rows[i].entry.clone();
                    if e.is_dir && !self.expanded.contains(&e.path) {
                        self.toggle(&e.path);
                        Some(i)
                    } else if e.is_dir {
                        Some((i + 1).min(last))
                    } else {
                        Some(i)
                    }
                } else {
                    None
                }
            }
            "left" => {
                if let Some(i) = ix {
                    let e = self.rows[i].entry.clone();
                    if e.is_dir && self.expanded.contains(&e.path) {
                        self.toggle(&e.path);
                        Some(i)
                    } else {
                        // jump to parent folder
                        let depth = self.rows[i].depth;
                        (0..i)
                            .rev()
                            .find(|&j| self.rows[j].depth + 1 == depth)
                            .or(Some(i))
                    }
                } else {
                    None
                }
            }
            "enter" | "space" => {
                if let Some(i) = ix {
                    self.click(i, window, cx);
                }
                return;
            }
            _ => return,
        };
        if let Some(t) = target.filter(|_| !self.rows.is_empty()) {
            self.selected = Some(self.rows[t].entry.path.clone());
            self.scroll.scroll_to_item(t, ScrollStrategy::Top);
            cx.stop_propagation();
            cx.notify();
        }
    }
}

use gpui::prelude::FluentBuilder as _;
