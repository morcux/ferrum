//! VS Code's quick input: ⌘P (Go to File, recently opened first), ⇧⌘P
//! (Command Palette, `>` prefix), `:` Go to Line and `@` Go to Symbol in
//! Editor (⇧⌘O). Typing or deleting the
//! `>` switches between files and commands, like VS Code.
//! A query starting with `/` or `~` is a path anywhere on disk: the folder's
//! entries are listed as you type, Tab (or Enter on a folder) completes.

use std::path::{Path, PathBuf};

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::input::{Escape, Input, InputEvent, InputState, MoveDown, MoveUp};

use crate::fuzzy;
use crate::ui::{self, wb};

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

    fn render_row(&self, ix: usize, row: &Row, cx: &mut Context<Self>) -> AnyElement {
        let selected = ix == self.selected;
        let fg = wb(
            cx,
            if selected {
                "list.activeSelectionForeground"
            } else {
                "foreground"
            },
        );
        let desc = wb(cx, "descriptionForeground");
        let hl = HighlightStyle {
            color: Some(wb(cx, "list.highlightForeground")),
            font_weight: Some(FontWeight::BOLD),
            ..Default::default()
        };
        let label = |text: &str, hits: &[usize], offset: usize| {
            let highlights: Vec<(std::ops::Range<usize>, HighlightStyle)> = hits
                .iter()
                .filter(|&&h| h >= offset && h < offset + text.len())
                .map(|&h| {
                    let s = h - offset;
                    let len = text[s..].chars().next().map_or(1, char::len_utf8);
                    (s..s + len, hl)
                })
                .collect();
            StyledText::new(text.to_string()).with_highlights(highlights)
        };
        let base = div()
            .id(("qo-row", ix))
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(22.))
            .px(px(11.))
            .rounded(px(3.))
            .text_size(px(13.))
            .text_color(fg)
            .cursor_pointer()
            .when(selected, |d| d.bg(wb(cx, "quickInputList.focusBackground")))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.selected = ix;
                this.accept(false, window, cx);
            }));
        match row {
            Row::File {
                path,
                rel,
                hits,
                recent,
            } => {
                let name_start = rel.rfind('/').map_or(0, |i| i + 1);
                let name = &rel[name_start..];
                let dir = rel[..name_start].trim_end_matches('/');
                base.child(ui::file_icon(cx, path, fg))
                    .child(div().flex_none().child(label(name, hits, name_start)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(desc)
                            .child(label(dir, hits, 0)),
                    )
                    .when(*recent && ix == 0, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .text_size(px(12.))
                                .text_color(desc)
                                .child("recently opened"),
                        )
                    })
                    .into_any_element()
            }
            Row::Command { cmd, hits, recent } => base
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(label(cmd.title, hits, 0)),
                )
                .when(*recent && ix == 0, |d| {
                    d.child(
                        div()
                            .flex_none()
                            .text_size(px(12.))
                            .text_color(desc)
                            .child("recently used"),
                    )
                })
                .when(!cmd.keys.is_empty(), |d| d.child(keybinding(cmd.keys, cx)))
                .into_any_element(),
            Row::GotoLine { label: l, .. } => base.child(l.clone()).into_any_element(),
            Row::Symbol { sym, hits } => base
                .child(ui::codicon(
                    cx,
                    sym.icon,
                    wb(
                        cx,
                        &format!("symbolIcon.{}Foreground", symbol_color_key(sym.icon)),
                    ),
                ))
                .child(div().flex_none().child(label(&sym.name, hits, 0)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(desc)
                        .child(sym.container.clone()),
                )
                .into_any_element(),
            Row::Folder {
                display,
                name_start,
                hits,
                ..
            }
            | Row::Dir {
                display,
                name_start,
                hits,
                ..
            } => {
                let name = &display[*name_start..];
                let dir = display[..*name_start].trim_end_matches('/');
                base.child(ui::codicon(cx, "folder", fg))
                    .child(div().flex_none().child(label(name, hits, *name_start)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(desc)
                            .child(label(dir, hits, 0)),
                    )
                    .when(
                        ix == 0 && self.query(cx).is_empty() && matches!(row, Row::Folder { .. }),
                        |d| {
                            d.child(
                                div()
                                    .flex_none()
                                    .text_size(px(12.))
                                    .text_color(desc)
                                    .child("recently opened"),
                            )
                        },
                    )
                    .into_any_element()
            }
            Row::Theme { name, hits, header } => base
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(label(name, hits, 0)),
                )
                .when_some(*header, |d, h| {
                    d.child(
                        div()
                            .flex_none()
                            .text_size(px(12.))
                            .text_color(desc)
                            .child(h),
                    )
                })
                .into_any_element(),
            Row::Message(m) => base.text_color(desc).child(m.clone()).into_any_element(),
        }
    }
}

impl Render for QuickOpen {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows: Vec<AnyElement> = self
            .rows
            .iter()
            .enumerate()
            .map(|(ix, r)| self.render_row(ix, r, cx))
            .collect();
        div()
            .id("quick-open")
            .w(px(600.))
            .max_w(relative(0.9))
            .flex()
            .flex_col()
            .gap(px(6.))
            .p(px(6.))
            .rounded(px(6.))
            .bg(wb(cx, "quickInput.background"))
            .text_color(wb(cx, "quickInput.foreground"))
            .shadow(vec![BoxShadow {
                color: wb(cx, "widget.shadow"),
                offset: point(px(0.), px(0.)),
                blur_radius: px(8.),
                spread_radius: px(2.),
                inset: false,
            }])
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                cx.stop_propagation();
                this.move_sel(1, cx);
            }))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                cx.stop_propagation();
                this.move_sel(-1, cx);
            }))
            .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                cx.stop_propagation();
                this.dismiss(cx);
            }))
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                let m = &ev.keystroke.modifiers;
                if ev.keystroke.key == "tab"
                    && !m.shift
                    && !m.control
                    && !m.platform
                    && !m.alt
                    && this.complete(window, cx)
                {
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.dismiss(cx)))
            .child(
                div()
                    .rounded(px(2.))
                    .border_1()
                    .border_color(wb(cx, "focusBorder"))
                    .bg(wb(cx, "input.background"))
                    .child(Input::new(&self.input).appearance(false)),
            )
            .child(
                div()
                    .id("qo-list")
                    .flex()
                    .flex_col()
                    .max_h(px(22. * 20.))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .children(rows),
            )
    }
}

/// VS Code's keybinding label: one small box per key.
fn keybinding(keys: &str, cx: &App) -> Div {
    div()
        .flex()
        .flex_none()
        .gap(px(2.))
        .children(ui::keycaps(keys).into_iter().map(|k| {
            div()
                .px(px(4.))
                .rounded(px(3.))
                .border_1()
                .border_color(wb(cx, "keybindingLabel.border"))
                .bg(wb(cx, "keybindingLabel.background"))
                .text_color(wb(cx, "keybindingLabel.foreground"))
                .text_size(px(11.))
                .child(k)
        }))
}

/// Light themes, then dark ones (VS Code's grouping), fuzzy-filtered.
fn theme_rows(themes: &[(String, bool)], q: &str) -> Vec<Row> {
    let mut out = Vec::new();
    for (dark, header) in [(false, "light themes"), (true, "dark themes")] {
        let mut first = true;
        for (name, _) in themes.iter().filter(|(_, d)| *d == dark) {
            let Some((_, hits)) = fuzzy::score(q, name) else {
                continue;
            };
            out.push(Row::Theme {
                name: name.clone(),
                hits,
                header: first.then_some(header),
            });
            first = false;
        }
    }
    out
}

/// `/abs`, `~/…` or `./rel` / `../rel`: a path rather than a fuzzy file name.
fn is_path_query(q: &str) -> bool {
    q.starts_with('/')
        || q == "~"
        || q.starts_with("~/")
        || q.starts_with("./")
        || q.starts_with("../")
}

/// The typed path as an absolute one: `~` is home, `./` the workspace root.
fn expand_path(q: &str, root: &Path) -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_default();
    if q == "~" {
        return PathBuf::from(home);
    }
    if let Some(rest) = q.strip_prefix("~/") {
        return Path::new(&home).join(rest);
    }
    if q.starts_with("./") || q.starts_with("../") {
        return root.join(q);
    }
    PathBuf::from(q)
}

/// The path query's rows: the typed file itself, then the entries of the
/// folder being typed whose names match the last segment.
fn path_rows(q: &str, root: &Path) -> Vec<Row> {
    let full = expand_path(q, root);
    // "dir/" or "~" lists the folder; "dir/na" lists dir filtered by "na"
    let (dir, needle) = if q.ends_with('/') || q == "~" {
        (full.clone(), String::new())
    } else {
        (
            full.parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| "/".into()),
            full.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
        )
    };
    // the folder as typed, so completions keep the user's `~` / `./`
    let typed_dir = if q.ends_with('/') {
        q.to_string()
    } else if q == "~" {
        "~/".to_string()
    } else {
        q[..q.rfind('/').map_or(0, |i| i + 1)].to_string()
    };
    let mut out = Vec::new();
    if full.is_file() {
        out.push(Row::File {
            path: full.clone(),
            rel: q.to_string(),
            hits: vec![],
            recent: false,
        });
    }
    let Ok(entries) = std::fs::read_dir(&dir) else {
        if out.is_empty() {
            out.push(Row::Message(format!("No such folder: {}", dir.display())));
        }
        return out;
    };
    let show_hidden = needle.starts_with('.');
    let mut scored: Vec<(i64, bool, String, PathBuf, Vec<usize>)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') && !show_hidden {
                return None;
            }
            let path = e.path();
            if path == full && full.is_file() {
                return None; // already the first row
            }
            let (score, hits) = if needle.is_empty() {
                (0, vec![])
            } else {
                fuzzy::score(&needle, &name)?
            };
            Some((score, path.is_dir(), name, path, hits))
        })
        .collect();
    // best match first; with nothing typed, folders first then by name
    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then(b.1.cmp(&a.1))
            .then_with(|| a.2.to_lowercase().cmp(&b.2.to_lowercase()))
    });
    let name_start = typed_dir.len();
    for (_, is_dir, name, path, hits) in scored.into_iter().take(MAX_ROWS) {
        let display = format!("{typed_dir}{name}");
        let hits = hits.into_iter().map(|h| h + name_start).collect();
        out.push(if is_dir {
            Row::Dir {
                path,
                display,
                name_start,
                hits,
            }
        } else {
            Row::File {
                path,
                rel: display,
                hits,
                recent: false,
            }
        });
    }
    if out.is_empty() {
        out.push(Row::Message(format!("No match in {}", dir.display())));
    }
    out
}

fn folder_rows(folders: &[PathBuf], q: &str) -> Vec<Row> {
    let home = std::env::var("HOME").unwrap_or_default();
    let mut rows: Vec<(i64, usize, Row)> = folders
        .iter()
        .enumerate()
        .filter_map(|(order, p)| {
            let full = p.to_string_lossy();
            let display = match full.strip_prefix(&home) {
                Some(rest) if !home.is_empty() => format!("~{rest}"),
                _ => full.into_owned(),
            };
            let name_start = display.rfind('/').map_or(0, |i| i + 1);
            let (score, hits) = fuzzy::score(q, &display)?;
            Some((
                score,
                order,
                Row::Folder {
                    path: p.clone(),
                    display,
                    name_start,
                    hits,
                },
            ))
        })
        .collect();
    // empty query keeps recency order; otherwise best match first
    if !q.is_empty() {
        rows.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    }
    rows.into_iter().take(MAX_ROWS).map(|r| r.2).collect()
}

/// "symbol-enum-member" -> "enumeratorMember" (VS Code's symbolIcon.* colors).
fn symbol_color_key(icon: &str) -> String {
    let name = icon.trim_start_matches("symbol-");
    match name {
        "enum-member" => "enumeratorMember".into(),
        "type-parameter" => "typeParameter".into(),
        "key" => "key".into(),
        other => other.to_string(),
    }
}

fn goto_line_rows(q: &str) -> Vec<Row> {
    if q.is_empty() {
        return vec![Row::Message(
            "Type a line number to navigate to (e.g. :42 or :42:7).".into(),
        )];
    }
    let mut parts = q.split([':', ',']);
    let line = parts.next().and_then(|l| l.trim().parse::<u32>().ok());
    let col = parts.next().and_then(|c| c.trim().parse::<u32>().ok());
    match line {
        Some(l) if l > 0 => vec![Row::GotoLine {
            line: l,
            col,
            label: match col {
                Some(c) => format!("Go to line {l}, column {c}."),
                None => format!("Go to line {l}."),
            },
        }],
        _ => vec![Row::Message("Not a valid line number.".into())],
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

#[cfg(test)]
mod path_tests {
    use super::{Row, is_path_query, path_rows};

    fn names(rows: &[Row]) -> Vec<String> {
        rows.iter()
            .map(|r| match r {
                Row::File { rel, .. } => rel.clone(),
                Row::Dir { display, .. } => format!("{display}/"),
                Row::Message(m) => format!("! {m}"),
                _ => "?".into(),
            })
            .collect()
    }

    #[test]
    fn path_queries_list_the_folder_being_typed() {
        assert!(is_path_query("/tmp/x"));
        assert!(is_path_query("~/x"));
        assert!(is_path_query("./src"));
        assert!(!is_path_query("src/main.rs"));

        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        std::fs::create_dir(d.join("shots")).unwrap();
        std::fs::write(d.join("review.png"), "").unwrap();
        std::fs::write(d.join("notes.md"), "").unwrap();
        std::fs::write(d.join(".hidden"), "").unwrap();
        let root = d.display().to_string();

        // a folder lists folders first, then files; hidden ones only on "."
        let all = names(&path_rows(&format!("{root}/"), d));
        assert_eq!(
            all,
            [
                format!("{root}/shots/"),
                format!("{root}/notes.md"),
                format!("{root}/review.png"),
            ]
        );
        // a partial name filters
        assert_eq!(
            names(&path_rows(&format!("{root}/rev"), d)),
            [format!("{root}/review.png")]
        );
        // an exact file comes first and is not repeated
        assert_eq!(
            names(&path_rows(&format!("{root}/review.png"), d)),
            [format!("{root}/review.png")]
        );
        // relative to the workspace keeps what was typed
        assert_eq!(names(&path_rows("./no", d)), ["./notes.md"]);
        assert!(names(&path_rows(&format!("{root}/.h"), d)).contains(&format!("{root}/.hidden")));
    }
}
