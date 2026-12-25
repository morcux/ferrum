//! VS Code-style Explorer: lazily loaded tree, 22px rows, 8px indent, codicon
//! twisties, Seti file icons, git decorations (colors + letter badges, folders
//! inherit their children's color), dimmed gitignored entries, keyboard nav.
//! New File / New Folder / Rename / Delete: header buttons, the context menu,
//! F2 and ⌘⌫ (Delete elsewhere); names are typed in a row of the tree.
//! Files are dragged onto folders (⌥ copies), dropped from Finder (copied
//! in) or into the Claude chat; ⌘C / ⌘X / ⌘V copy, cut and paste them (Finder
//! copies paste too), ⌥⌘C / ⇧⌥⌘C copy the (relative) path, ⌥⌘R reveals the
//! file in Finder, ⌘L mentions it in the chat.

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

    /// Where a new entry goes: the selected folder, the folder of the selected
    /// file, or the root.
    fn target_dir(&self) -> PathBuf {
        let Some(sel) = self.selected.as_ref().filter(|p| p.starts_with(&self.root)) else {
            return self.root.clone();
        };
        if sel.is_dir() {
            sel.clone()
        } else {
            sel.parent().map_or(self.root.clone(), Path::to_path_buf)
        }
    }

    fn start_edit(&mut self, kind: EditKind, window: &mut Window, cx: &mut Context<Self>) {
        let (dir, name) = match &kind {
            EditKind::Rename(path) => {
                let Some(parent) = path.parent() else { return };
                (
                    parent.to_path_buf(),
                    path.file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                )
            }
            _ => {
                let dir = self.target_dir();
                if dir != self.root {
                    self.expanded.insert(dir.clone());
                }
                (dir, String::new())
            }
        };
        self.root_open = true;
        let input = cx.new(|cx| {
            let mut s = InputState::new(window, cx);
            // rename: the name without its extension is selected, as in VS Code
            let stem = name.rfind('.').filter(|i| *i > 0).unwrap_or(name.len());
            s.set_value(name, window, cx);
            s.set_selected_range(0..stem, cx);
            s
        });
        let sub = cx.subscribe_in(
            &input,
            window,
            |this, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::PressEnter { .. } => this.commit_edit(window, cx),
                InputEvent::Change => {
                    if let Some(e) = &mut this.edit {
                        e.error = None;
                        cx.notify();
                    }
                }
                // clicking elsewhere drops the name being typed
                InputEvent::Blur => this.cancel_edit(false, window, cx),
                InputEvent::Focus => {}
            },
        );
        input.update(cx, |s, cx| s.focus(window, cx));
        let scroll_to = match &kind {
            EditKind::Rename(path) => path.clone(),
            _ => dir.join("\0new"),
        };
        self.edit = Some(Edit {
            kind,
            dir,
            input,
            error: None,
            _sub: sub,
        });
        self.rebuild();
        if let Some(ix) = self.rows.iter().position(|r| r.entry.path == scroll_to) {
            self.scroll.scroll_to_item(ix, ScrollStrategy::Center);
        }
        cx.notify();
    }

    fn cancel_edit(&mut self, refocus: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.edit.take().is_some() {
            self.rebuild();
            if refocus {
                window.focus(&self.focus, cx);
            }
            cx.notify();
        }
    }

    fn commit_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = &mut self.edit else { return };
        let name = edit
            .input
            .read(cx)
            .value()
            .trim()
            .trim_matches('/')
            .to_string();
        let unchanged = matches!(&edit.kind, EditKind::Rename(p) if p.file_name().is_some_and(|n| n.to_string_lossy() == name));
        if name.is_empty() || unchanged {
            return self.cancel_edit(true, window, cx);
        }
        let path = edit.dir.join(&name);
        let escapes = Path::new(&name)
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)));
        if escapes || path.symlink_metadata().is_ok() {
            edit.error = Some(if escapes {
                format!("The name {name} is not valid as a file or folder name.")
            } else {
                format!("A file or folder {name} already exists at this location.")
            });
            return cx.notify();
        }
        let event = match &edit.kind {
            EditKind::NewFile => ExplorerEvent::Create {
                path: path.clone(),
                dir: false,
            },
            EditKind::NewFolder => ExplorerEvent::Create {
                path: path.clone(),
                dir: true,
            },
            EditKind::Rename(from) => ExplorerEvent::Rename {
                from: from.clone(),
                to: path.clone(),
            },
        };
        self.edit = None;
        self.selected = Some(path);
        window.focus(&self.focus, cx);
        cx.emit(event);
        self.rebuild();
        cx.notify();
    }

    fn rename_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self
            .selected
            .clone()
            .filter(|p| p.starts_with(&self.root) && *p != self.root)
        {
            self.start_edit(EditKind::Rename(path), window, cx);
        }
    }

    /// Asks (unless `explorer.confirmDelete` is off), then moves to the Trash.
    fn delete_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self
            .selected
            .clone()
            .filter(|p| p.starts_with(&self.root) && *p != self.root)
        else {
            return;
        };
        let confirm = crate::vscode_theme::workbench(cx)
            .settings()
            .get("explorer.confirmDelete")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true);
        if !confirm {
            cx.emit(ExplorerEvent::Delete(path));
            return;
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let message = if path.is_dir() {
            format!("Are you sure you want to delete '{name}' and its contents?")
        } else {
            format!("Are you sure you want to delete '{name}'?")
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            &message,
            Some("You can restore it from the Trash."),
            &["Move to Trash", "Cancel"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |_, cx| cx.emit(ExplorerEvent::Delete(path)));
            }
        })
        .detach();
    }

    /// The selected entry, unless nothing (or the root itself) is selected.
    fn selected_entry(&self) -> Option<PathBuf> {
        self.selected
            .clone()
            .filter(|p| p.starts_with(&self.root) && *p != self.root)
    }

    /// ⌘C / ⌘X: remembers the file for ⌘V and puts its path on the clipboard.
    fn copy_selected(&mut self, cut: bool, cx: &mut Context<Self>) {
        let Some(path) = self.selected_entry() else {
            return;
        };
        let text = path.display().to_string();
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        cx.set_global(FileClipboard {
            paths: vec![path],
            cut,
            text,
        });
    }

    /// ⌘V: the files copied here, else files copied in Finder.
    fn paste(&mut self, cx: &mut Context<Self>) {
        let dir = self.target_dir();
        let system = cx.read_from_clipboard();
        let ours = cx.try_global::<FileClipboard>().filter(|c| {
            system
                .as_ref()
                .and_then(|i| i.text())
                .is_some_and(|t| t == c.text)
        });
        if let Some(c) = ours {
            let (from, cut) = (c.paths.clone(), c.cut);
            if cut {
                // a cut file moves once; pasting again would find it gone
                cx.remove_global::<FileClipboard>();
            }
            cx.emit(ExplorerEvent::Paste { from, dir, cut });
            return;
        }
        let from: Vec<PathBuf> = system
            .iter()
            .flat_map(|i| i.entries().iter())
            .filter_map(|e| match e {
                ClipboardEntry::ExternalPaths(p) => Some(p.paths().to_vec()),
                _ => None,
            })
            .flatten()
            .collect();
        if !from.is_empty() {
            cx.emit(ExplorerEvent::Paste {
                from,
                dir,
                cut: false,
            });
        }
    }

    /// A drop on a folder row (or a file's folder, or the empty space).
    fn drop_paths(&mut self, dir: PathBuf, paths: Vec<PathBuf>, cut: bool, cx: &mut Context<Self>) {
        // dropping where it already is does nothing
        let from: Vec<PathBuf> = paths
            .into_iter()
            .filter(|p| !(cut && p.parent() == Some(dir.as_path())) && *p != dir)
            .collect();
        if from.is_empty() {
            return;
        }
        self.selected = Some(dir.clone());
        if !self.expanded.contains(&dir) && dir != self.root {
            self.toggle(&dir);
        }
        cx.emit(ExplorerEvent::Paste { from, dir, cut });
        cx.notify();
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

    fn render_row(&self, ix: usize, focused: bool, cx: &mut Context<Self>) -> AnyElement {
        let row = &self.rows[ix];
        let e = &row.entry;
        let editing = self
            .edit
            .as_ref()
            .filter(|ed| row.new || ed.kind == EditKind::Rename(e.path.clone()));
        if let Some(edit) = editing {
            return self.render_edit_row(row, edit, cx);
        }
        let selected = self.selected.as_ref() == Some(&e.path);
        let deco = self
            .decos
            .get(&e.path)
            .copied()
            .or(e.ignored.then_some(Deco {
                kind: DecoKind::Ignored,
                letter: None,
            }));
        let problem = self
            .problems
            .get(&e.path)
            .copied()
            .filter(|(e, w)| e + w > 0);
        let fg = match (problem, deco.map(|d| d.kind)) {
            // problems win over git colors, as in VS Code
            (Some((errs, _)), _) if errs > 0 => wb(cx, "list.errorForeground"),
            (Some(_), _) => wb(cx, "list.warningForeground"),
            (None, k) => match k {
                Some(k) => wb(cx, deco_color_key(k)),
                None if selected && focused => wb(cx, "list.activeSelectionForeground"),
                None => wb(cx, "sideBar.foreground"),
            },
        };
        let bg = if selected {
            Some(wb(
                cx,
                if focused {
                    "list.activeSelectionBackground"
                } else {
                    "list.inactiveSelectionBackground"
                },
            ))
        } else {
            None
        };
        let hover = wb(cx, "list.hoverBackground");
        let outline = wb(cx, "list.focusOutline");
        let drop_bg = wb(cx, "list.dropBackground");
        // a drop on a file goes to its folder
        let drop_dir = if e.is_dir {
            e.path.clone()
        } else {
            e.path.parent().map_or(self.root.clone(), Path::to_path_buf)
        };
        let drop_dir2 = drop_dir.clone();

        let twistie = if e.is_dir {
            let open = self.expanded.contains(&e.path);
            ui::codicon(
                cx,
                if open {
                    "chevron-down"
                } else {
                    "chevron-right"
                },
                wb(cx, "sideBar.foreground"),
            )
            .into_any_element()
        } else if !e.nested.is_empty() {
            let open = self.nest_open(e);
            let path = e.path.clone();
            div()
                .id(("nest-twistie", ix))
                .child(ui::codicon(
                    cx,
                    if open {
                        "chevron-down"
                    } else {
                        "chevron-right"
                    },
                    wb(cx, "sideBar.foreground"),
                ))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_nest(&path, cx);
                }))
                .into_any_element()
        } else {
            div().flex_none().w(px(16.)).into_any_element()
        };
        // Seti has no folder icons: folders show only the twistie (as in VS Code).
        let icon = (!e.is_dir).then(|| ui::file_icon(cx, &e.path, fg).mr(px(6.)));
        let problem_badge = problem.map(|(errs, warns)| {
            if e.is_dir {
                "•".to_string()
            } else {
                (errs + warns).to_string()
            }
        });
        let badge = problem_badge.or_else(|| {
            deco.and_then(|d| match (d.letter, e.is_dir) {
                (Some(l), false) => Some(l.to_string()),
                (None, true) if d.kind != DecoKind::Ignored => Some("•".to_string()),
                _ => None,
            })
        });

        div()
            .id(("explorer-row", ix))
            .flex()
            .items_center()
            .h(px(ROW_H))
            .w_full()
            .pr(px(12.))
            .cursor_pointer()
            .text_size(px(13.))
            .text_color(fg)
            .when_some(bg, |d, bg| d.bg(bg))
            .when(bg.is_none(), |d| d.hover(move |s| s.bg(hover)))
            .when(selected && focused, |d| d.border_1().border_color(outline))
            .child(div().flex_none().w(px(INDENT * row.depth as f32 + 8.)))
            .child(twistie)
            .children(icon)
            .child(div().flex_1().min_w_0().truncate().child(e.name.clone()))
            .children(badge.map(|b| div().flex_none().pl(px(4.)).text_size(px(12.)).child(b)))
            .on_click(cx.listener(move |this, _, window, cx| this.click(ix, window, cx)))
            .on_drag(
                DraggedPaths {
                    paths: vec![e.path.clone()],
                },
                |d, _, _, cx| cx.new(|_| d.clone()),
            )
            .drag_over::<DraggedPaths>(move |s, _, _, _| s.bg(drop_bg))
            .drag_over::<ExternalPaths>(move |s, _, _, _| s.bg(drop_bg))
            .on_drop(cx.listener(move |this, d: &DraggedPaths, window, cx| {
                cx.stop_propagation();
                // ⌥ copies, like Finder and VS Code
                let cut = !window.modifiers().alt;
                this.drop_paths(drop_dir.clone(), d.paths.clone(), cut, cx);
            }))
            .on_drop(cx.listener(move |this, d: &ExternalPaths, _, cx| {
                cx.stop_propagation();
                this.drop_paths(drop_dir2.clone(), d.paths().to_vec(), false, cx);
            }))
            // a right click acts on the row under the pointer
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, window, cx| {
                    this.row_pressed = true;
                    if let Some(r) = this.rows.get(ix) {
                        this.selected = Some(r.entry.path.clone());
                    }
                    window.focus(&this.focus, cx);
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.row_pressed = true),
            )
            .into_any_element()
    }

    /// The row where a name is typed: the usual indent and icon, then the input.
    fn render_edit_row(&self, row: &Row, edit: &Edit, cx: &mut Context<Self>) -> AnyElement {
        let fg = wb(cx, "sideBar.foreground");
        let border = wb(
            cx,
            if edit.error.is_some() {
                "inputValidation.errorBorder"
            } else {
                "focusBorder"
            },
        );
        let lead = if row.entry.is_dir {
            ui::codicon(cx, "chevron-right", fg)
        } else {
            let typed = edit.input.read(cx).value().to_string();
            let named = if typed.is_empty() {
                row.entry.path.clone()
            } else {
                edit.dir.join(typed)
            };
            div()
                .flex()
                .flex_none()
                .child(div().flex_none().w(px(16.)))
                .child(ui::file_icon(cx, &named, fg).mr(px(6.)))
        };
        div()
            .flex()
            .items_center()
            .h(px(ROW_H))
            .w_full()
            .pr(px(12.))
            .text_size(px(13.))
            .text_color(fg)
            .child(div().flex_none().w(px(INDENT * row.depth as f32 + 8.)))
            .child(lead)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h(px(ROW_H - 2.))
                    .flex()
                    .items_center()
                    .border_1()
                    .border_color(border)
                    .bg(wb(cx, "input.background"))
                    .child(Input::new(&edit.input).appearance(false).text_size(px(13.))),
            )
            .into_any_element()
    }
}

fn deco_color_key(k: DecoKind) -> &'static str {
    match k {
        DecoKind::Ignored => "gitDecoration.ignoredResourceForeground",
        DecoKind::Added => "gitDecoration.addedResourceForeground",
        DecoKind::Untracked => "gitDecoration.untrackedResourceForeground",
        DecoKind::Renamed => "gitDecoration.renamedResourceForeground",
        DecoKind::Modified => "gitDecoration.modifiedResourceForeground",
        DecoKind::Deleted => "gitDecoration.deletedResourceForeground",
        DecoKind::Conflict => "gitDecoration.conflictingResourceForeground",
    }
}

use gpui::prelude::FluentBuilder as _;

impl Render for Explorer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus.contains_focused(window, cx);
        let removable = self.removable;
        let header_fg = wb(cx, "sideBarSectionHeader.foreground");
        let button =
            |id: &'static str, icon: &'static str, kind: EditKind, cx: &mut Context<Self>| {
                div()
                    .id(id)
                    .flex_none()
                    .p(px(2.))
                    .rounded(px(3.))
                    .hover(|s| s.bg(wb(cx, "toolbar.hoverBackground")))
                    .child(ui::codicon_sized(cx, icon, 14., header_fg))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.start_edit(kind.clone(), window, cx);
                    }))
            };
        let focus = self.focus.clone();
        let header = ui::section_header(cx, "explorer-root", &self.root_name(), self.root_open)
            .child(div().flex_1())
            .child(button(
                "explorer-new-file",
                "new-file",
                EditKind::NewFile,
                cx,
            ))
            .child(button(
                "explorer-new-folder",
                "new-folder",
                EditKind::NewFolder,
                cx,
            ))
            .when(removable, |d| {
                d.child(
                    div()
                        .id("explorer-remove")
                        .flex_none()
                        .pl(px(4.))
                        .child(ui::codicon_sized(
                            cx,
                            "close",
                            12.,
                            wb(cx, "sideBarSectionHeader.foreground"),
                        ))
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            cx.emit(ExplorerEvent::Remove(this.root.clone()));
                        })),
                )
            })
            .on_click(cx.listener(|this, _, _, cx| {
                this.root_open = !this.root_open;
                this.rebuild();
                cx.notify();
            }));
        div()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .key_context("Explorer")
            .on_key_down(cx.listener(Self::on_key))
            .on_action(cx.listener(|this, _: &CopyFile, _, cx| this.copy_selected(false, cx)))
            .on_action(cx.listener(|this, _: &CutFile, _, cx| this.copy_selected(true, cx)))
            .on_action(cx.listener(|this, _: &PasteFile, _, cx| this.paste(cx)))
            .on_action(
                cx.listener(|this, _: &crate::workspace::CopyPath, window, cx| {
                    if let Some(p) = this.selected_for_action(window, cx) {
                        cx.write_to_clipboard(ClipboardItem::new_string(p.display().to_string()));
                    }
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::workspace::CopyRelativePath, window, cx| {
                    if let Some(p) = this.selected_for_action(window, cx) {
                        let rel = p
                            .strip_prefix(&this.root)
                            .unwrap_or(&p)
                            .display()
                            .to_string();
                        cx.write_to_clipboard(ClipboardItem::new_string(rel));
                    }
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::workspace::RevealInFinder, window, cx| {
                    if let Some(p) = this.selected_for_action(window, cx) {
                        crate::files::reveal_in_os(&p);
                    }
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::workspace::OpenInDefaultApp, window, cx| {
                    if let Some(p) = this.selected_for_action(window, cx) {
                        crate::files::open_default(&p);
                    }
                }),
            )
            .on_action(cx.listener(
                |this, _: &crate::workspace::AddSelectionToChat, window, cx| {
                    if let Some(p) = this.selected_for_action(window, cx) {
                        cx.emit(ExplorerEvent::AddToChat(p));
                    }
                },
            ))
            .on_action(cx.listener(|this, _: &NewFile, window, cx| {
                this.start_edit(EditKind::NewFile, window, cx)
            }))
            .on_action(cx.listener(|this, _: &NewFolder, window, cx| {
                this.start_edit(EditKind::NewFolder, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &RenameEntry, window, cx| this.rename_selected(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &DeleteEntry, window, cx| this.delete_selected(window, cx)),
            )
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                if this.edit.is_some() {
                    this.cancel_edit(true, window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .child(header)
            // why the typed name can't be used
            .children(self.edit.as_ref().and_then(|e| e.error.clone()).map(|msg| {
                div()
                    .flex_none()
                    .px(px(8.))
                    .py(px(3.))
                    .text_size(px(12.))
                    .text_color(wb(cx, "foreground"))
                    .bg(wb(cx, "inputValidation.errorBackground"))
                    .border_1()
                    .border_color(wb(cx, "inputValidation.errorBorder"))
                    .child(msg)
            }))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .drag_over::<DraggedPaths>({
                        let bg = wb(cx, "list.dropBackground");
                        move |s, _, _, _| s.bg(bg)
                    })
                    .on_drop(cx.listener(|this, d: &DraggedPaths, window, cx| {
                        let cut = !window.modifiers().alt;
                        this.drop_paths(this.root.clone(), d.paths.clone(), cut, cx);
                    }))
                    .on_drop(cx.listener(|this, d: &ExternalPaths, _, cx| {
                        this.drop_paths(this.root.clone(), d.paths().to_vec(), false, cx);
                    }))
                    // a press on the empty space below the tree deselects: new entries go to the root
                    .on_any_mouse_down(cx.listener(|this, _, window, cx| {
                        if !std::mem::take(&mut this.row_pressed) && this.edit.is_none() {
                            this.selected = None;
                            window.focus(&this.focus, cx);
                            cx.notify();
                        }
                    }))
                    .child(
                        uniform_list(
                            "explorer-rows",
                            self.rows.len(),
                            cx.processor(
                                move |this, range: std::ops::Range<usize>, _window, cx| {
                                    range
                                        .map(|ix| this.render_row(ix, focused, cx))
                                        .collect::<Vec<_>>()
                                },
                            ),
                        )
                        .size_full()
                        .track_scroll(&self.scroll),
                    )
                    .context_menu(move |menu, _, _| {
                        menu.action_context(focus.clone())
                            .menu("New File...", Box::new(NewFile))
                            .menu("New Folder...", Box::new(NewFolder))
                            .menu(
                                "Open in Default App",
                                Box::new(crate::workspace::OpenInDefaultApp),
                            )
                            .menu(
                                "Reveal in Finder",
                                Box::new(crate::workspace::RevealInFinder),
                            )
                            .menu(
                                "Add to Chat",
                                Box::new(crate::workspace::AddSelectionToChat),
                            )
                            .separator()
                            .menu("Cut", Box::new(CutFile))
                            .menu("Copy", Box::new(CopyFile))
                            .menu("Paste", Box::new(PasteFile))
                            .separator()
                            .menu("Copy Path", Box::new(crate::workspace::CopyPath))
                            .menu(
                                "Copy Relative Path",
                                Box::new(crate::workspace::CopyRelativePath),
                            )
                            .separator()
                            .menu("Rename...", Box::new(RenameEntry))
                            .menu("Delete", Box::new(DeleteEntry))
                    }),
            )
    }
}
