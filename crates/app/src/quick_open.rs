//! VS Code's quick input: ⌘P (Go to File, recently opened first), ⇧⌘P
//! (Command Palette, `>` prefix), `:` Go to Line and `@` Go to Symbol in
//! Editor (⇧⌘O). Typing or deleting the
//! `>` switches between files and commands, like VS Code.
//! A query starting with `/` or `~` is a path anywhere on disk: the folder's
//! entries are listed as you type, Tab (or Enter on a folder) completes.

mod render;
mod rows;

use std::path::{Path, PathBuf};

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::input::{Escape, Input, InputEvent, InputState, MoveDown, MoveUp};

use crate::fuzzy;
use crate::ui::{self, wb};

use rows::{folder_rows, goto_line_rows, is_path_query, path_rows, theme_rows};

const MAX_ROWS: usize = 200;
const MAX_FILES: usize = 30_000;

#[derive(Clone, Copy)]
pub struct Command {
    pub id: &'static str,
    pub title: &'static str,
    /// Display keybinding, e.g. "⇧⌘E".
    pub keys: &'static str,
}

/// A symbol of the current file (`textDocument/documentSymbol`).
#[derive(Clone, Debug)]
pub struct Symbol {
    pub name: String,
    /// Codicon, e.g. "symbol-class".
    pub icon: &'static str,
    /// Where it sits: the enclosing class / function, or the server's detail.
    pub container: String,
    /// 0-based position of the name.
    pub line: u32,
    pub col: u32,
}

pub enum QuickOpenEvent {
    OpenFile(PathBuf),
    /// (folder, open in a new window — ⌘Enter, like VS Code)
    OpenFolder(PathBuf, bool),
    Run(&'static str),
    GotoLine(u32, Option<u32>),
    /// Go to Symbol: 0-based line and column.
    GotoSymbol(u32, u32),
    /// Theme picker: show this theme while it is focused (or the original
    /// one again when the picker is cancelled).
    PreviewTheme(String),
    SetTheme(String),
    Dismiss,
}

enum Row {
    File {
        path: PathBuf,
        rel: String,
        hits: Vec<usize>,
        recent: bool,
    },
    Command {
        cmd: Command,
        hits: Vec<usize>,
        recent: bool,
    },
    GotoLine {
        line: u32,
        col: Option<u32>,
        label: String,
    },
    Symbol {
        sym: Symbol,
        hits: Vec<usize>,
    },
    Folder {
        path: PathBuf,
        display: String,
        name_start: usize,
        hits: Vec<usize>,
    },
    /// A folder while typing a path: Enter / Tab goes into it.
    Dir {
        path: PathBuf,
        display: String,
        name_start: usize,
        hits: Vec<usize>,
    },
    Theme {
        name: String,
        hits: Vec<usize>,
        header: Option<&'static str>,
    },
    Message(String),
}

pub struct QuickOpen {
    input: Entity<InputState>,
    root: PathBuf,
    extra_roots: Vec<PathBuf>,
    files: Option<Vec<String>>,
    recent_files: Vec<PathBuf>,
    commands: Vec<Command>,
    recent_commands: Vec<&'static str>,
    /// Open Recent (⌘R) mode: pick a folder instead.
    folders: Option<Vec<PathBuf>>,
    /// Color Theme (⌘K ⌘T) mode: (name, dark) and the theme to go back to.
    themes: Option<(Vec<(String, bool)>, String)>,
    /// The active file's symbols for `@`; `None` while they load.
    symbols: Option<Vec<Symbol>>,
    rows: Vec<Row>,
    selected: usize,
    scroll: ScrollHandle,
    _sub: Subscription,
}

impl EventEmitter<QuickOpenEvent> for QuickOpen {}

impl QuickOpen {
    pub fn new(
        root: PathBuf,
        prefix: &str,
        recent_files: Vec<PathBuf>,
        commands: Vec<Command>,
        recent_commands: Vec<&'static str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            let mut s = InputState::new(window, cx)
                .placeholder("Search files by name (append : to go to line or @ to go to symbol)");
            s.set_value(prefix.to_string(), window, cx);
            s
        });
        let sub = cx.subscribe_in(
            &input,
            window,
            |this, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    this.selected = 0;
                    this.refresh(cx);
                    this.preview(cx);
                }
                InputEvent::PressEnter { secondary, .. } => this.accept(*secondary, window, cx),
                _ => {}
            },
        );
        let mut this = Self {
            input,
            folders: None,
            themes: None,
            symbols: None,
            root,
            extra_roots: Vec::new(),
            files: None,
            recent_files,
            commands,
            recent_commands,
            rows: Vec::new(),
            selected: 0,
            scroll: ScrollHandle::new(),
            _sub: sub,
        };
        this.refresh(cx);
        this
    }

    /// ⌘R: recently opened folders.
    pub fn recent_folders(
        folders: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self::new(
            PathBuf::new(),
            "",
            Vec::new(),
            Vec::new(),
            Vec::new(),
            window,
            cx,
        );
        this.input.update(cx, |s, cx| {
            s.set_placeholder(
                format!(
                    "Select to open ({} to open in a new window)",
                    ui::shortcut("⌘⏎")
                ),
                window,
                cx,
            )
        });
        this.folders = Some(folders);
        this.refresh(cx);
        this
    }

    /// ⌘K ⌘T: pick a color theme; the focused one is previewed live.
    pub fn themes(
        themes: Vec<(String, bool)>,
        current: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self::new(
            PathBuf::new(),
            "",
            Vec::new(),
            Vec::new(),
            Vec::new(),
            window,
            cx,
        );
        this.input.update(cx, |s, cx| {
            s.set_placeholder("Select Color Theme (Up/Down Keys to Preview)", window, cx)
        });
        this.themes = Some((themes, current.clone()));
        this.refresh(cx);
        this.selected = this
            .rows
            .iter()
            .position(|r| matches!(r, Row::Theme { name, .. } if *name == current))
            .unwrap_or(0);
        this.scroll.scroll_to_item(this.selected);
        this
    }

    /// Leaves the picker; a theme picker puts the original theme back.
    fn dismiss(&mut self, cx: &mut Context<Self>) {
        if let Some((_, original)) = &self.themes {
            cx.emit(QuickOpenEvent::PreviewTheme(original.clone()));
        }
        cx.emit(QuickOpenEvent::Dismiss);
    }

    fn preview(&self, cx: &mut Context<Self>) {
        if let Some(Row::Theme { name, .. }) = self.rows.get(self.selected) {
            cx.emit(QuickOpenEvent::PreviewTheme(name.clone()));
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.input.update(cx, |s, cx| s.focus(window, cx));
    }

    fn query(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    /// The active file's symbols arrived.
    pub fn set_symbols(&mut self, symbols: Vec<Symbol>, cx: &mut Context<Self>) {
        self.symbols = Some(symbols);
        self.refresh(cx);
    }

    fn symbol_rows(&self, q: &str) -> Vec<Row> {
        let Some(symbols) = &self.symbols else {
            return vec![Row::Message("Looking for symbols…".into())];
        };
        if symbols.is_empty() {
            return vec![Row::Message("The active editor has no symbols.".into())];
        }
        if q.is_empty() {
            // document order, like VS Code
            return symbols
                .iter()
                .map(|s| Row::Symbol {
                    sym: s.clone(),
                    hits: vec![],
                })
                .collect();
        }
        let mut scored: Vec<(i64, &Symbol, Vec<usize>)> = symbols
            .iter()
            .filter_map(|s| fuzzy::score(q, &s.name).map(|(score, hits)| (score, s, hits)))
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.line.cmp(&b.1.line)));
        scored
            .into_iter()
            .take(MAX_ROWS)
            .map(|(_, s, hits)| Row::Symbol {
                sym: s.clone(),
                hits,
            })
            .collect()
    }

    pub fn with_extra_roots(mut self, roots: Vec<PathBuf>) -> Self {
        self.extra_roots = roots;
        self.files = None;
        self
    }

    fn root_label(root: &Path) -> String {
        root.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    fn rel_of(&self, p: &Path) -> String {
        if let Ok(r) = p.strip_prefix(&self.root) {
            return r.to_string_lossy().into_owned();
        }
        for extra in &self.extra_roots {
            if let Ok(r) = p.strip_prefix(extra) {
                return format!("{}/{}", Self::root_label(extra), r.to_string_lossy());
            }
        }
        p.to_string_lossy().into_owned()
    }

    fn abs_of(&self, rel: &str) -> PathBuf {
        for extra in &self.extra_roots {
            if let Some(rest) = rel.strip_prefix(&format!("{}/", Self::root_label(extra))) {
                let p = extra.join(rest);
                if p.exists() {
                    return p;
                }
            }
        }
        self.root.join(rel)
    }

    fn file_index(&mut self) -> &[String] {
        if self.files.is_none() {
            let mut all = index_files(&self.root);
            for extra in &self.extra_roots {
                let label = Self::root_label(extra);
                all.extend(
                    index_files(extra)
                        .into_iter()
                        .map(|r| format!("{label}/{r}")),
                );
            }
            self.files = Some(all);
        }
        self.files.as_deref().unwrap_or_default()
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let q = self.query(cx);
        self.rows = if let Some((themes, _)) = &self.themes {
            theme_rows(themes, q.trim())
        } else if let Some(folders) = &self.folders {
            folder_rows(folders, q.trim())
        } else if let Some(cmd_q) = q.strip_prefix('>') {
            self.command_rows(cmd_q.trim())
        } else if let Some(line_q) = q.strip_prefix(':') {
            goto_line_rows(line_q.trim())
        } else if let Some(sym_q) = q.strip_prefix('@') {
            self.symbol_rows(sym_q.trim())
        } else if is_path_query(q.trim_start()) {
            path_rows(q.trim_start(), &self.root)
        } else {
            self.file_rows(q.trim())
        };
        if self.rows.is_empty() {
            self.rows.push(Row::Message(
                if q.starts_with('>') {
                    "No matching commands"
                } else {
                    "No matching results"
                }
                .into(),
            ));
        }
        cx.notify();
    }

    fn file_rows(&mut self, q: &str) -> Vec<Row> {
        if q.is_empty() {
            return self
                .recent_files
                .iter()
                .filter(|p| p.is_file())
                .map(|p| Row::File {
                    path: p.clone(),
                    rel: self.rel_of(p),
                    hits: vec![],
                    recent: true,
                })
                .collect();
        }
        let recent: Vec<String> = self.recent_files.iter().map(|p| self.rel_of(p)).collect();
        let mut scored: Vec<(i64, String, Vec<usize>, bool)> = Vec::new();
        // recently opened files rank above others with similar scores
        for rel in &recent {
            if let Some((s, hits)) = fuzzy::score(q, rel) {
                scored.push((s + 50, rel.clone(), hits, true));
            }
        }
        for rel in self.file_index().to_vec() {
            if recent.contains(&rel) {
                continue;
            }
            if let Some((s, hits)) = fuzzy::score(q, &rel) {
                scored.push((s, rel, hits, false));
            }
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.len().cmp(&b.1.len())));
        scored
            .into_iter()
            .take(MAX_ROWS)
            .map(|(_, rel, hits, recent)| Row::File {
                path: self.abs_of(&rel),
                rel,
                hits,
                recent,
            })
            .collect()
    }

    fn command_rows(&self, q: &str) -> Vec<Row> {
        let mut out: Vec<(i64, Command, Vec<usize>, bool)> = Vec::new();
        for cmd in &self.commands {
            let recent_ix = self.recent_commands.iter().position(|id| *id == cmd.id);
            if let Some((s, hits)) = fuzzy::score(q, cmd.title) {
                // empty query: recently used first, then alphabetical
                let rank = match (q.is_empty(), recent_ix) {
                    (true, Some(i)) => 10_000 - i as i64,
                    (true, None) => 0,
                    (false, r) => s + if r.is_some() { 20 } else { 0 },
                };
                out.push((rank, *cmd, hits, recent_ix.is_some()));
            }
        }
        out.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.title.cmp(b.1.title)));
        out.into_iter()
            .map(|(_, cmd, hits, recent)| Row::Command { cmd, hits, recent })
            .collect()
    }

    /// Tab in a path query: the selected entry's path goes into the input
    /// (a folder with a trailing `/`, so its entries show next).
    fn complete(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !is_path_query(self.query(cx).trim_start()) {
            return false;
        }
        let text = match self.rows.get(self.selected) {
            Some(Row::Dir { display, .. }) => format!("{display}/"),
            Some(Row::File { rel, .. }) => rel.clone(),
            _ => return true,
        };
        self.input.update(cx, |s, cx| s.set_value(text, window, cx));
        self.selected = 0;
        self.refresh(cx);
        true
    }

    fn accept(&mut self, new_window: bool, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.rows.get(self.selected), Some(Row::Dir { .. })) {
            // ⌘Enter opens the folder (in a new window); Enter goes into it
            if let (true, Some(Row::Dir { path, .. })) = (new_window, self.rows.get(self.selected))
            {
                cx.emit(QuickOpenEvent::OpenFolder(path.clone(), true));
            } else {
                self.complete(window, cx);
            }
            return;
        }
        let ev = match self.rows.get(self.selected) {
            Some(Row::File { path, .. }) => QuickOpenEvent::OpenFile(path.clone()),
            Some(Row::Command { cmd, .. }) => QuickOpenEvent::Run(cmd.id),
            Some(Row::GotoLine { line, col, .. }) => QuickOpenEvent::GotoLine(*line, *col),
            Some(Row::Symbol { sym, .. }) => QuickOpenEvent::GotoSymbol(sym.line, sym.col),
            Some(Row::Folder { path, .. }) => QuickOpenEvent::OpenFolder(path.clone(), new_window),
            Some(Row::Theme { name, .. }) => QuickOpenEvent::SetTheme(name.clone()),
            _ => return,
        };
        cx.emit(ev);
    }

    fn move_sel(&mut self, delta: isize, cx: &mut Context<Self>) {
        let n = self.rows.len().max(1) as isize;
        self.selected = ((self.selected as isize + delta).rem_euclid(n)) as usize;
        self.scroll.scroll_to_item(self.selected);
        self.preview(cx);
        cx.notify();
    }
}

/// Workspace files for Go to File: honors .gitignore, files.exclude defaults
/// and VS Code's search.exclude defaults (node_modules, bower_components).
pub(crate) fn index_files(root: &Path) -> Vec<String> {
    const SKIP: &[&str] = &[
        ".git",
        ".svn",
        ".hg",
        "CVS",
        ".DS_Store",
        "node_modules",
        "bower_components",
        ".venv",
    ];
    ignore::WalkBuilder::new(root)
        .hidden(false)
        .git_ignore(true)
        .filter_entry(|e| !SKIP.contains(&e.file_name().to_string_lossy().as_ref()))
        .build()
        .flatten()
        .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
        .filter_map(|e| {
            e.path()
                .strip_prefix(root)
                .ok()
                .map(|p| p.to_string_lossy().into_owned())
        })
        .take(MAX_FILES)
        .collect()
}
