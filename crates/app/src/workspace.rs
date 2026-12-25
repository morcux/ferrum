//! Main window, laid out like the user's VS Code:
//! custom title bar · sidebar with the activity bar on top (Explorer / Source
//! Control) · editor without tabs (workbench.editor.showTabs: none) · Claude in
//! its own editor group on the right · VS Code status bar.

mod commands;
mod editing;
mod find;
mod opening;
mod panels;
mod render;
mod saving;
mod source_control;
mod time;
mod tree;

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::{
    h_resizable,
    input::{
        Editor, EditorState, GutterDecoration, GutterDecorationCollection, InputEvent,
        OverviewRulerDecoration, OverviewRulerDecorationCollection, OverviewRulerLane,
        RangeDecoration, RangeDecorationCollection, RangeDecorationStyle, TabSize, TextDecoration,
        TextDecorationCollection,
    },
    resizable_panel, v_resizable,
};

use crate::agent_panel::PanelEvent;
use crate::agent_tabs::AgentTabs;
use crate::diff_view::{DiffView, DiffViewEvent};
use crate::doc::table::{TableView, is_csv};
use crate::doc::{DocView, Kind};
use crate::explorer::{Explorer, ExplorerEvent};
use crate::lsp_manager::{LspEvent, LspManager, OpenLocation};
use crate::markdown_view::{MarkdownEvent, MarkdownView, is_markdown};
use crate::quick_open::{Command, QuickOpen, QuickOpenEvent};
use crate::references_view::{PeekEvent, ReferencesPeek};
use crate::scm::{ScmEvent, ScmView};
use crate::search::{SearchEvent, SearchView};
use crate::time_stats::{self, Tracker};
use crate::time_view::TimeView;
use crate::ui::{self, wb};
use crate::vscode_assets::assets;
use crate::{files, vscode_theme};

use editing::line_starts;
use source_control::{BlameLines, discover_repos};

actions!(
    ferrum,
    [
        Save,
        CloseEditor,
        CloseWindow,
        SelectTheme,
        Refresh,
        ShowExplorer,
        ShowScm,
        ShowSearch,
        ReplaceInFiles,
        QuickOpenFile,
        GoToSymbol,
        CommandPalette,
        GoToLine,
        OpenRecent,
        ToggleSidebar,
        ToggleAgentPanel,
        ToggleTerminal,
        TogglePanel,
        NewTerminal,
        AddFolderToWorkspace,
        AddSelectionToChat,
        ReopenClosedEditor,
        FormatDocument,
        OrganizeImports,
        NextProblem,
        PrevProblem,
        PeekReferences,
        NewWindow,
        OpenFolder,
        ToggleLineComment,
        ToggleMarkdownPreview,
        CopyPath,
        CopyRelativePath,
        RevealInFinder,
        OpenInDefaultApp
    ]
);

/// Written for macOS; elsewhere ⌘ is Ctrl (see [`ui::bind`]).
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        ui::bind("cmd-s", Save, None),
        ui::bind("cmd-w", CloseEditor, None),
        ui::bind("cmd-shift-w", CloseWindow, None),
        ui::bind("cmd-k cmd-t", SelectTheme, None),
        ui::bind("cmd-p", QuickOpenFile, None),
        ui::bind("cmd-shift-p", CommandPalette, None),
        ui::bind("ctrl-g", GoToLine, None),
        ui::bind("cmd-shift-o", GoToSymbol, None),
        ui::bind("cmd-r", OpenRecent, None),
        ui::bind("cmd-shift-n", NewWindow, None),
        ui::bind("cmd-o", OpenFolder, None),
        ui::bind("ctrl-r", OpenRecent, None),
        ui::bind("cmd-b", ToggleSidebar, None),
        ui::bind("cmd-alt-b", ToggleAgentPanel, None),
        ui::bind("ctrl-`", ToggleTerminal, None),
        ui::bind("cmd-j", TogglePanel, None),
        ui::bind("ctrl-shift-`", NewTerminal, None),
        ui::bind("cmd-l", AddSelectionToChat, None),
        ui::bind("cmd-shift-t", ReopenClosedEditor, None),
        ui::bind("shift-alt-f", FormatDocument, None),
        ui::bind("shift-alt-o", OrganizeImports, None),
        ui::bind("f8", NextProblem, None),
        ui::bind("shift-f12", PeekReferences, None),
        ui::bind("shift-alt-f12", PeekReferences, None),
        ui::bind("shift-f8", PrevProblem, None),
        ui::bind("cmd-shift-e", ShowExplorer, None),
        ui::bind("ctrl-shift-g", ShowScm, None),
        ui::bind("cmd-shift-f", ShowSearch, None),
        // the editor binds ⇧⌘F to its own replace: keep VS Code's meaning
        ui::bind("cmd-shift-f", ShowSearch, Some("Input")),
        // VS Code (macOS): ⌥⌘F find & replace in the current file
        ui::bind("cmd-alt-f", gpui_component::input::Replace, Some("Input")),
        ui::bind("cmd-shift-h", ReplaceInFiles, None),
        ui::bind("cmd-/", ToggleLineComment, None),
        ui::bind("cmd-shift-v", ToggleMarkdownPreview, None),
        // files: the explorer's selection when it has focus, else the active editor
        ui::bind("cmd-alt-c", CopyPath, None),
        ui::bind("cmd-alt-shift-c", CopyRelativePath, None),
        ui::bind("cmd-alt-r", RevealInFinder, None),
        ui::bind("cmd-alt-o", OpenInDefaultApp, None),
        ui::bind("cmd-c", crate::explorer::CopyFile, Some("Explorer")),
        ui::bind("cmd-x", crate::explorer::CutFile, Some("Explorer")),
        ui::bind("cmd-v", crate::explorer::PasteFile, Some("Explorer")),
    ]);
}

pub const TITLE_BAR_H: f32 = 35.;

#[derive(Clone, Copy, PartialEq)]
enum SideView {
    Explorer,
    Search,
    Scm,
}

/// The vim block cursor as last drawn: the requested cell and colors, and the
/// ranges the editor held right after (edits shift them, e.g. a reload from
/// disk, which then calls for a redraw even with the same cell).
#[derive(PartialEq)]
struct BlockDrawn {
    cell: std::ops::Range<usize>,
    caret: gpui::Hsla,
    background: gpui::Hsla,
    ranges: (Vec<std::ops::Range<usize>>, Vec<std::ops::Range<usize>>),
}

struct OpenFile {
    path: PathBuf,
    editor: Entity<EditorState>,
    gutter: GutterDecorationCollection,
    /// Marks next to the scrollbar: git changes (left lane), problems (right).
    git_ruler: OverviewRulerDecorationCollection,
    problem_ruler: OverviewRulerDecorationCollection,
    /// Vim's block cursor (normal mode): a solid cell in the cursor color with
    /// the character on it in the background color.
    block_cursor: RangeDecorationCollection,
    block_text: TextDecorationCollection,
    /// What the block cursor last drew. Setting decorations always notifies
    /// the editor, and we redraw from an observer of the editor: only touching
    /// them on a real change stops that from looping forever.
    block_drawn: std::cell::RefCell<Option<BlockDrawn>>,
    /// Bracket pair colors, recomputed shortly after edits.
    brackets: TextDecorationCollection,
    brackets_task: Option<Task<()>>,
    indent: crate::indent::Indent,
    /// Content as last loaded/saved, to detect unsaved changes.
    saved: String,
    dirty: bool,
    autosave: Option<Task<()>>,
    /// The rendered file, once it was shown (keeps its scroll).
    preview: Option<Preview>,
    /// The preview is shown instead of the source.
    previewing: bool,
    _subs: Vec<Subscription>,
}

/// What a text file can be shown as instead of its source.
enum Preview {
    Markdown(Entity<MarkdownView>, #[allow(dead_code)] Subscription),
    Table(Entity<TableView>),
}

impl Preview {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self {
            Preview::Markdown(v, _) => v.read(cx).focus_handle(cx),
            Preview::Table(v) => v.read(cx).focus_handle(cx),
        }
    }
}

fn has_preview(path: &Path) -> bool {
    is_markdown(path) || is_csv(path)
}

pub struct Workspace {
    root: PathBuf,
    focus: FocusHandle,
    side: SideView,
    sidebar_visible: bool,
    /// Linux: the mouse went down on the title bar (a move starts the drag).
    title_drag: bool,
    agent_visible: bool,
    linked: Vec<(Entity<Explorer>, Subscription)>,
    terminal: Entity<crate::terminal_panel::TerminalPanel>,
    terminal_visible: bool,
    blame: Option<(PathBuf, u64, BlameLines)>,
    blame_pending: Option<(PathBuf, u64)>,
    explorer: Entity<Explorer>,
    scm: Entity<ScmView>,
    search: Entity<SearchView>,
    /// All repositories in the folder (the enclosing one + nested ones).
    repos: Vec<Rc<git::Repo>>,
    /// This window's accent hue: its Dock icon color while it is in front.
    hue: f32,
    _watch: Option<Task<()>>,
    /// This window, for work that finishes later (auto save edits the buffer).
    window_handle: AnyWindowHandle,
    /// Pending restart of the Python servers after a virtualenv change.
    _python_env_restart: Option<Task<()>>,
    /// Status per repository root.
    changes: Vec<(PathBuf, Vec<git::FileStatus>)>,
    git_generation: u64,
    /// Open editors, most recently used last (no tab bar, like showTabs: none).
    files: Vec<OpenFile>,
    agent: Entity<AgentTabs>,
    autosave_delay: Option<Duration>,
    vim: Option<crate::vim_mode::VimConfig>,
    quick: Option<(Entity<QuickOpen>, Subscription)>,
    /// Diff editor shown instead of the file editor (opened from SCM).
    diff: Option<(Entity<DiffView>, Subscription)>,
    diff_title: Option<String>,
    /// Image preview shown instead of the file editor.
    image: Option<(Entity<crate::image_view::ImageView>, String)>,
    /// A spreadsheet, PDF… (or a file without a preview), likewise.
    doc: Option<(Entity<DocView>, Subscription)>,
    /// Time per project, likewise.
    time: Option<Entity<TimeView>>,
    tracker: time_stats::SharedTracker,
    /// Seconds spent on this project today.
    time_today: u64,
    _time_flush: Task<()>,
    lsp: Entity<LspManager>,
    /// Peek References panel under the editor.
    peek: Option<(Entity<ReferencesPeek>, Subscription)>,
    /// The user's keybindings.json (see `keymap`).
    keybindings: Vec<crate::keymap::Binding>,
    state: crate::recent::State,
    _subs: Vec<Subscription>,
}

impl Workspace {
    pub fn new(root: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let repos = discover_repos(&root, vscode_theme::workbench(cx).settings());
        let explorer = cx.new(|cx| Explorer::new(root.clone(), repos.clone(), cx));
        let terminal = cx.new(|_| crate::terminal_panel::TerminalPanel::new(vec![root.clone()]));
        let scm = cx.new(|cx| ScmView::new(repos.clone(), window, cx));
        let agent = cx.new(|cx| AgentTabs::new(root.clone(), window, cx));
        // the search reads open buffers (unsaved edits) through the workspace
        let weak = cx.entity().downgrade();
        let buffers: crate::search::Buffers = Rc::new(move |cx: &App| {
            weak.upgrade()
                .map(|w| w.read(cx).open_buffers(cx))
                .unwrap_or_default()
        });
        let search_settings = vscode_theme::workbench(cx).settings().clone();
        let search =
            cx.new(|cx| SearchView::new(root.clone(), &search_settings, buffers, window, cx));

        let subs = vec![
            cx.subscribe_in(
                &explorer,
                window,
                |this, _, ev: &ExplorerEvent, window, cx| this.on_explorer_event(ev, window, cx),
            ),
            cx.subscribe_in(
                &terminal,
                window,
                |this, _, ev: &crate::terminal_panel::TerminalPanelEvent, window, cx| {
                    let crate::terminal_panel::TerminalPanelEvent::Hide = ev;
                    this.terminal_visible = false;
                    this.restore_focus(window, cx);
                    cx.notify();
                },
            ),
            cx.subscribe_in(
                &scm,
                window,
                |this, _, ev: &ScmEvent, window, cx| match ev {
                    ScmEvent::Open(p) => {
                        let p = p.clone();
                        this.open_diff(&p, window, cx);
                    }
                    ScmEvent::Changed(root) => {
                        let root = root.clone();
                        this.refresh_repo(&root, cx);
                    }
                },
            ),
            cx.subscribe_in(&search, window, |this, _, ev: &SearchEvent, window, cx| {
                this.on_search_event(ev, window, cx)
            }),
            cx.subscribe_in(&agent, window, |this, _, ev: &PanelEvent, window, cx| {
                let PanelEvent::FilesChanged(paths) = ev else {
                    return;
                };
                this.reload_from_disk(paths, window, cx);
            }),
        ];

        // files.autoSave: "afterDelay" (files.autoSaveDelay, default 1000ms)
        let wbc = vscode_theme::workbench(cx);
        let autosave_delay = (wbc.setting_str("files.autoSave") == Some("afterDelay")).then(|| {
            Duration::from_millis(wbc.setting_f64("files.autoSaveDelay").unwrap_or(1000.) as u64)
        });

        let settings = wbc.settings().clone();
        let vim = crate::vim_mode::enabled(&settings).then(|| crate::vim_mode::build(&settings));
        let mut subs = subs;
        let tracker = Tracker::start(&root, cx);
        if window.is_window_active() {
            tracker.borrow_mut().input();
        }
        {
            // Interceptors run before key bindings, so the user's keybindings.json
            // and vim (Escape etc.) see a key first.
            let weak = cx.entity().downgrade();
            let tracker = tracker.clone();
            subs.push(cx.intercept_keystrokes(move |ev, window, cx| {
                if window.is_window_active() {
                    tracker.borrow_mut().input();
                }
                if let Some(ws) = weak.upgrade() {
                    ws.update(cx, |this, cx| this.on_keystroke(ev, window, cx));
                }
            }));
        }

        let lsp = cx.new(|_| LspManager::new(root.clone(), &settings));
        subs.push(cx.subscribe_in(
            &lsp,
            window,
            |this, _, ev: &LspEvent, window, cx| match ev {
                LspEvent::Diagnostics(path) => {
                    let path = path.clone();
                    this.apply_diagnostics(&path, cx);
                }
                LspEvent::Status => cx.notify(),
                LspEvent::SemanticTokens => {
                    for f in &this.files {
                        f.editor
                            .update(cx, |s, cx| s.refresh_semantic_tokens(window, cx));
                    }
                }
            },
        ));

        let mut this = Self {
            time_today: time_stats::Log::load().on(time_stats::today(), &root),
            root,
            focus: cx.focus_handle(),
            side: SideView::Explorer,
            sidebar_visible: true,
            title_drag: false,
            agent_visible: true,
            linked: Vec::new(),
            terminal,
            terminal_visible: false,
            blame: None,
            blame_pending: None,
            explorer,
            scm,
            search,
            repos,
            hue: crate::icon::next_hue(),
            _watch: None,
            window_handle: window.window_handle(),
            _python_env_restart: None,
            changes: Vec::new(),
            git_generation: 0,
            files: Vec::new(),
            agent,
            autosave_delay,
            vim,
            quick: None,
            diff: None,
            diff_title: None,
            image: None,
            doc: None,
            time: None,
            tracker,
            _time_flush: Self::flush_time_regularly(cx),
            lsp,
            peek: None,
            keybindings: crate::keymap::parse(&crate::config::keybindings()),
            state: crate::recent::State::load(),
            _subs: subs,
        };
        this.state.touch_folder(&this.root);
        this.state.save();
        this.refresh_git(cx);
        crate::icon::set_dock(this.hue);
        let weak = cx.entity().downgrade();
        cx.set_global(gpui_component::input::DiagnosticAction {
            label: "Fix with Claude".into(),
            run: std::rc::Rc::new(move |d, editor, window, cx| {
                if let Some(ws) = weak.upgrade() {
                    let d = d.clone();
                    ws.update(cx, |this, cx| this.fix_diagnostic(&editor, &d, window, cx));
                }
            }),
        });
        // back in front: the Dock shows this window's color; catch up on
        // anything the watcher can't see (e.g. a repo created elsewhere)
        this._subs
            .push(cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.tracker.borrow_mut().input();
                    crate::icon::set_dock(this.hue);
                    if this.sync_repos(window, cx) {
                        this.refresh_git(cx);
                    }
                } else {
                    this.tracker.borrow_mut().pause();
                }
            }));
        this._watch = this.start_watch(window, cx);
        this
    }

    /// Reacts to changes on disk made outside ferrum (terminal, git, other
    /// editors): reloads open files, refreshes the tree and git.
    fn start_watch(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Task<()>> {
        let mut watch = crate::fs_watch::watch(&self.root)?;
        Some(cx.spawn_in(window, async move |this, cx| {
            let timer = {
                let ex = cx.background_executor().clone();
                move |d| {
                    let t = ex.timer(d);
                    ex.spawn(async move {
                        t.await;
                    })
                }
            };
            while let Some(batch) = watch.next(&timer).await {
                let alive = this.update_in(cx, |this, window, cx| {
                    if batch.python_env {
                        this.python_env_changed(cx);
                    }
                    let repos = batch.repos && this.sync_repos(window, cx);
                    if !batch.paths.is_empty() {
                        this.reload_from_disk(&batch.paths, window, cx);
                    } else if batch.git || repos {
                        this.refresh_git(cx);
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        }))
    }

    /// Packages were installed or removed in the virtualenv: once the
    /// installer has gone quiet, restart the servers that resolve imports
    /// against it so they see the new packages.
    fn python_env_changed(&mut self, cx: &mut Context<Self>) {
        self._python_env_restart = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(1000))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.lsp.update(cx, |m, cx| {
                    m.restart(crate::servers::follows_python_env, cx)
                });
            });
        }));
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Opens a file from outside (the `ferrum` CLI, Finder).
    pub fn open_path(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        self.open(path, window, cx);
    }

    /// Shows a Claude conversation in the panel (notification click).
    pub fn open_claude_session(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.agent
            .update(cx, |a, cx| a.open_session(id, window, cx));
    }

    /// This window's state for session restore.
    pub fn session(&self, cx: &App) -> crate::session::WindowSession {
        crate::session::WindowSession {
            root: self.root.clone(),
            files: self.files.iter().map(|f| f.path.clone()).collect(),
            cursors: self
                .files
                .iter()
                .map(|f| (f.path.clone(), f.editor.read(cx).selected_range().start))
                .collect(),
            sidebar_visible: self.sidebar_visible,
            claude_visible: self.agent_visible,
            side: match self.side {
                SideView::Explorer => "explorer".into(),
                SideView::Search => "search".into(),
                SideView::Scm => "scm".into(),
            },
            bounds: None,
            claude: self.agent.read(cx).current_session(cx),
            claude_tabs: self.agent.read(cx).sessions(cx),
            linked: self.linked_roots(cx),
            pid: std::process::id(),
        }
    }

    /// Reopens a saved window's editors (in MRU order) and cursors.
    pub fn restore(
        &mut self,
        s: &crate::session::WindowSession,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sidebar_visible = s.sidebar_visible;
        self.agent_visible = s.claude_visible;
        self.set_linked(
            s.linked.iter().filter(|p| p.is_dir()).cloned().collect(),
            window,
            cx,
        );
        self.side = match s.side.as_str() {
            "scm" => SideView::Scm,
            "search" => SideView::Search,
            _ => SideView::Explorer,
        };
        for path in s.files.iter().filter(|p| p.is_file()) {
            self.open(path, window, cx);
            let Some(f) = self.files.last() else { continue };
            let editor = f.editor.clone();
            let len = editor.read(cx).value().len();
            let off = s.cursors.get(path).copied().unwrap_or(0).min(len);
            if self
                .vim
                .as_ref()
                .is_some_and(|v| v.engine.mode() == vim::Mode::Normal)
            {
                crate::vim_mode::apply(&editor, vec![vim::Effect::Cursor(off)], window, cx);
            } else {
                editor.update(cx, |st, cx| st.set_selected_range(off..off, cx));
            }
        }
        if let Some(p) = s.files.iter().rev().find(|p| p.is_file()) {
            let p = p.clone();
            self.explorer.update(cx, |e, cx| e.reveal(&p, cx));
        }
        // every Claude tab, the one in front active
        let mut tabs = s.claude_tabs.clone();
        if tabs.is_empty() {
            tabs.extend(s.claude.clone());
        }
        if !tabs.is_empty() {
            let active = s.claude.as_ref().map(|c| c.0.clone());
            self.agent
                .update(cx, |a, cx| a.restore(&tabs, active.as_ref(), window, cx));
        }
    }

    fn active(&self) -> Option<&OpenFile> {
        self.files.last()
    }

    pub fn window_title(&self, cx: &App) -> String {
        let root = self
            .root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if self.time.is_some() {
            return format!("Time per Project — {root}");
        }
        if let Some(name) = self.diff_title.as_ref() {
            return format!("{name} (Working Tree) — {root}");
        }
        if let Some((_, name)) = &self.image {
            return format!("{name} — {root}");
        }
        if let Some((view, _)) = &self.doc {
            return format!("{} — {root}", view.read(cx).name());
        }
        match self.active() {
            Some(f) => {
                let name = f
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                format!("{}{name} — {root}", if f.dirty { "● " } else { "" })
            }
            None => root,
        }
    }

    fn on_refresh(&mut self, _: &Refresh, _: &mut Window, cx: &mut Context<Self>) {
        self.explorer.update(cx, |e, cx| e.refresh(cx));
        self.refresh_git(cx);
    }

    pub fn switch_project_pub(
        &mut self,
        root: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.switch_project(root, window, cx);
    }

    /// Open Recent: replace this window's folder, like VS Code does.
    fn switch_project(&mut self, root: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        for ix in 0..self.files.len() {
            self.save_file(ix, cx);
        }
        self.lsp.update(cx, |m, _| m.shutdown());
        *self = Workspace::new(root, window, cx);
        cx.defer(crate::session::save);
        self.restore_focus(window, cx);
        cx.notify();
    }
}

/// ⌘O / ⇧⌘N: native folder picker; opens in `target` (this window) or a new one.
fn pick_folder(new_window: bool, target: Option<WeakEntity<Workspace>>, cx: &mut App) {
    let rx = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some("Open".into()),
    });
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(paths))) = rx.await else {
            return;
        };
        let Some(root) = paths.into_iter().next() else {
            return;
        };
        let root = root.canonicalize().unwrap_or(root);
        cx.update(|cx| {
            if crate::session::activate_existing(&root, cx) {
                return;
            }
            match target.and_then(|t| t.upgrade()).filter(|_| !new_window) {
                Some(ws) => {
                    let handle = cx.windows().into_iter().find(|h| {
                        h.downcast::<gpui_component::Root>()
                            .and_then(|r| r.read(cx).ok())
                            .is_some_and(|r| r.view().entity_id() == ws.entity_id())
                    });
                    match handle {
                        Some(h) => {
                            let _ = h.update(cx, |_, window, cx| {
                                ws.update(cx, |w, cx| w.switch_project_pub(root, window, cx));
                            });
                        }
                        None => crate::session::open_window(root, None, cx),
                    }
                }
                None => crate::session::open_window(root, None, cx),
            }
        });
    })
    .detach();
}
