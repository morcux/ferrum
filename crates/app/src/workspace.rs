//! Main window, laid out like the user's VS Code:
//! custom title bar · sidebar with the activity bar on top (Explorer / Source
//! Control) · editor without tabs (workbench.editor.showTabs: none) · Claude in
//! its own editor group on the right · VS Code status bar.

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
use crate::ui::{self, wb};
use crate::vscode_assets::assets;
use crate::{files, vscode_theme};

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

/// By line of the file; `None` for lines that aren't committed.
type BlameLines = Vec<Option<std::sync::Arc<git::BlameLine>>>;
/// Byte ranges and what replaces them.
type TextEdits = Vec<(std::ops::Range<usize>, String)>;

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
        {
            // Interceptors run before key bindings, so the user's keybindings.json
            // and vim (Escape etc.) see a key first.
            let weak = cx.entity().downgrade();
            subs.push(cx.intercept_keystrokes(move |ev, window, cx| {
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
                    crate::icon::set_dock(this.hue);
                    if this.sync_repos(window, cx) {
                        this.refresh_git(cx);
                    }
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

    /// Re-detects repositories; true when the set changed.
    fn sync_repos(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let found = discover_repos(&self.root, vscode_theme::workbench(cx).settings());
        let same = found.len() == self.repos.len()
            && found
                .iter()
                .zip(&self.repos)
                .all(|(a, b)| a.root() == b.root());
        if same {
            return false;
        }
        self.repos = found;
        self.changes
            .retain(|(root, _)| self.repos.iter().any(|r| r.root() == root));
        let repos = self.repos.clone();
        self.explorer
            .update(cx, |e, cx| e.set_repos(repos.clone(), cx));
        self.scm.update(cx, |s, cx| s.set_repos(repos, window, cx));
        cx.notify();
        true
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

    fn open(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        self.diff = None;
        self.sync_scm_active(cx);
        self.peek = None;
        self.image = None;
        self.doc = None;
        cx.defer(crate::session::save);
        self.state.touch_file(&self.root, path);
        self.state.save();
        if let Some(view) = crate::image_view::ImageView::load(path, cx) {
            let view = cx.new(|_| view);
            let name = view.read(cx).name();
            let h = view.read(cx).focus_handle();
            window.focus(&h, cx);
            self.image = Some((view, name));
            cx.notify();
            return;
        }
        if let Some(ix) = self.files.iter().position(|t| t.path == path) {
            let f = self.files.remove(ix);
            self.files.push(f);
            self.restore_focus(window, cx);
            cx.notify();
            return;
        }
        if let Some(kind) = crate::doc::kind_of(path) {
            self.open_doc(path, kind, window, cx);
            return;
        }
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            // not UTF-8
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                let kind = if is_csv(path) { Kind::Csv } else { Kind::Other };
                self.open_doc(path, kind, window, cx);
                return;
            }
            Err(_) => return,
        };
        let lang = files::language_for(path);
        // editor.wordWrap: VS Code default "off" -> long lines scroll horizontally
        let wrap = !matches!(
            vscode_theme::workbench(cx)
                .setting_str("editor.wordWrap")
                .unwrap_or("off"),
            "off"
        );
        let lang_id = assets(cx).language_id(path).unwrap_or_default();
        let indent =
            crate::indent::resolve(vscode_theme::workbench(cx).settings(), &lang_id, &text);
        let editor = cx.new(|cx| {
            let mut s = EditorState::new(window, cx)
                // ⌘F find / ⌥⌘F replace in this file (the editor's find widget)
                .searchable(true)
                .language(lang)
                .soft_wrap(wrap)
                .tab_size(TabSize {
                    tab_size: indent.tab_size,
                    hard_tabs: indent.hard_tabs,
                });
            s.set_value(text.clone(), window, cx);
            s
        });
        let gutter = editor.update(cx, |s, cx| {
            s.create_gutter_decorations_collection(vec![], cx)
        });
        let git_ruler = editor.update(cx, |s, cx| {
            s.create_overview_ruler_decorations_collection(vec![], cx)
        });
        let problem_ruler = editor.update(cx, |s, cx| {
            s.create_overview_ruler_decorations_collection(vec![], cx)
        });
        let block_cursor = editor.update(cx, |s, cx| {
            s.create_range_decorations_collection(vec![], cx)
        });
        // before the block cursor's: its recoloring of the character under it wins
        let brackets = editor.update(cx, |s, cx| s.create_decorations_collection(vec![], cx));
        let block_text = editor.update(cx, |s, cx| s.create_decorations_collection(vec![], cx));

        // Language servers (same ids as VS Code: "python", "go", ...)
        if let Some(lang_id) = assets(cx).language_id(path) {
            let repo_root =
                crate::repos::repo_for(&self.repos, path).map(|r| r.root().to_path_buf());
            self.lsp.update(cx, |m, cx| {
                m.open(path, &lang_id, &text, repo_root.as_deref(), cx)
            });
            let weak = cx.entity().downgrade();
            let open_location: OpenLocation = Rc::new(move |p, pos, window, cx| {
                let _ = weak.update(cx, |this, cx| this.open_at(&p, pos, window, cx));
            });
            let weak = cx.entity().downgrade();
            let peek_refs: OpenLocation = Rc::new(move |p, pos, window, cx| {
                let _ = weak.update(cx, |this, cx| this.peek_references_at(&p, pos, window, cx));
            });
            LspManager::attach(&self.lsp, &editor, path, open_location, peek_refs, cx);
        }

        let subs = vec![
            cx.subscribe_in(&editor, window, |this, editor, ev: &InputEvent, _, cx| {
                if let InputEvent::Change = ev
                    && let Some(ix) = this.files.iter().position(|t| &t.editor == editor)
                {
                    this.update_gutter(ix, cx);
                    this.schedule_autosave(ix, cx);
                    let path = this.files[ix].path.clone();
                    let text = editor.read(cx).value().to_string();
                    this.lsp.update(cx, |m, cx| m.change(&path, &text, cx));
                }
            }),
            // Re-render the status bar (Ln/Col) when the cursor moves, and move
            // vim's block cursor along (mouse clicks, go to definition, ...).
            cx.observe(&editor, |this, editor, cx| {
                this.sync_block_cursor(&editor, cx);
                cx.notify()
            }),
        ];
        self.files.push(OpenFile {
            path: path.to_path_buf(),
            editor: editor.clone(),
            gutter,
            git_ruler,
            problem_ruler,
            block_cursor,
            block_text,
            block_drawn: Default::default(),
            brackets,
            brackets_task: None,
            indent,
            saved: text,
            dirty: false,
            autosave: None,
            preview: None,
            previewing: false,
            _subs: subs,
        });
        let ix = self.files.len() - 1;
        self.update_gutter(ix, cx);
        self.apply_diagnostics(path, cx);
        editor.update(cx, |s, cx| s.focus(window, cx));
        if let Some(v) = &mut self.vim {
            v.engine.reset();
            crate::vim_mode::apply(&editor, vec![vim::Effect::Cursor(0)], window, cx);
        }
        self.sync_block_cursor(&editor, cx);
        if (is_markdown(path) && self.state.markdown_preview())
            || (is_csv(path) && self.state.csv_preview())
        {
            self.set_preview(true, window, cx);
        }
        cx.notify();
    }

    fn open_doc(&mut self, path: &Path, kind: Kind, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.root.clone();
        let view = cx.new(|cx| DocView::new(path, root, kind, window, cx));
        let sub = cx.subscribe_in(&view, window, |this, _, ev: &MarkdownEvent, window, cx| {
            this.on_preview_link(ev, window, cx)
        });
        let h = view.read(cx).focus_handle(cx);
        window.focus(&h, cx);
        self.doc = Some((view, sub));
        cx.notify();
    }

    fn on_preview_link(&mut self, ev: &MarkdownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let MarkdownEvent::Open(path, line) = ev;
        match line {
            Some(line) => {
                let pos = lsp::lsp_types::Position::new(line.saturating_sub(1), 0);
                self.open_at(path, pos, window, cx);
            }
            None => {
                self.open(path, window, cx);
                self.explorer.update(cx, |e, cx| e.reveal(path, cx));
            }
        }
    }

    /// Shows the active Markdown or CSV file rendered, or its source.
    fn set_preview(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.root.clone();
        let Some(f) = self.files.last_mut().filter(|f| has_preview(&f.path)) else {
            return;
        };
        f.previewing = on;
        if on && f.preview.is_none() {
            let (path, editor) = (f.path.clone(), f.editor.clone());
            f.preview = Some(if is_csv(&path) {
                Preview::Table(cx.new(|cx| TableView::for_editor(&path, editor, window, cx)))
            } else {
                let view = cx.new(|cx| MarkdownView::new(path, root, editor, cx));
                let sub =
                    cx.subscribe_in(&view, window, |this, _, ev: &MarkdownEvent, window, cx| {
                        this.on_preview_link(ev, window, cx)
                    });
                Preview::Markdown(view, sub)
            });
        }
        self.restore_focus(window, cx);
        cx.notify();
    }

    /// ⇧⌘V: preview <-> source. Files of this type opened later start the same way.
    fn toggle_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // a diff, an image or a document covers the file: nothing to switch
        if self.diff.is_some() || self.image.is_some() || self.doc.is_some() {
            return;
        }
        let Some(f) = self.active().filter(|f| has_preview(&f.path)) else {
            return;
        };
        let (on, csv) = (!f.previewing, is_csv(&f.path));
        self.peek = None;
        if csv {
            self.state.set_csv_preview(on);
        } else {
            self.state.set_markdown_preview(on);
        }
        self.state.save();
        self.set_preview(on, window, cx);
    }

    /// Going to a place in the text needs the source on screen.
    fn show_source(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active().is_some_and(|f| f.previewing) {
            self.set_preview(false, window, cx);
        }
    }

    /// Draws vim's cursor for the mode: a solid block over the character in
    /// normal mode, the editor's thin caret in insert mode (and without vim).
    /// Visual modes show the selection itself.
    fn sync_block_cursor(&self, editor: &Entity<EditorState>, cx: &mut App) {
        let Some(file) = self.files.iter().find(|f| &f.editor == editor) else {
            return;
        };
        let normal = self
            .vim
            .as_ref()
            .is_some_and(|v| v.engine.mode() == vim::Mode::Normal);
        let cell = normal.then(|| {
            let s = editor.read(cx);
            let p = s.selected_range().start;
            // the line break counts: an empty line gets a one-space block;
            // at the end of the document (the empty last line) there is no
            // character, and the empty cell is drawn one space wide there
            let len = s
                .value()
                .get(p..)
                .and_then(|t| t.chars().next())
                .map_or(0, char::len_utf8);
            p..p + len
        });
        let Some(cell) = cell else {
            file.block_drawn.borrow_mut().take();
            if !file.block_cursor.get_ranges(cx).is_empty()
                || !file.block_text.get_ranges(cx).is_empty()
            {
                file.block_cursor.clear(cx);
                file.block_text.clear(cx);
            }
            return;
        };
        // the editor's own caret and background colors, so the block matches the caret
        let (caret, background) = {
            use gpui_component::ActiveTheme as _;
            (cx.theme().caret, wb(cx, "editor.background"))
        };
        let current = (
            file.block_cursor.get_ranges(cx),
            file.block_text.get_ranges(cx),
        );
        let unchanged = file.block_drawn.borrow().as_ref().is_some_and(|d| {
            d.cell == cell && d.caret == caret && d.background == background && d.ranges == current
        });
        if unchanged {
            return;
        }
        file.block_cursor.set(
            vec![
                RangeDecoration::new(cell.clone())
                    .with_style(RangeDecorationStyle::Fill)
                    .with_color(caret),
            ],
            cx,
        );
        let style = HighlightStyle {
            color: Some(background),
            ..Default::default()
        };
        // no character to recolor in an empty cell
        let text = if cell.is_empty() {
            vec![]
        } else {
            vec![TextDecoration::new(cell.clone(), style)]
        };
        file.block_text.set(text, cx);
        let ranges = (
            file.block_cursor.get_ranges(cx),
            file.block_text.get_ranges(cx),
        );
        *file.block_drawn.borrow_mut() = Some(BlockDrawn {
            cell,
            caret,
            background,
            ranges,
        });
    }

    /// ⌘/: toggles line comments on the selected lines (VS Code's Toggle Line Comment).
    fn toggle_line_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(file) = self.files.last() else {
            return;
        };
        let editor = file.editor.clone();
        if !editor.read(cx).focus_handle(cx).is_focused(window) {
            return;
        }
        let Some(style) = assets(cx)
            .language_id(&file.path)
            .and_then(|l| crate::comment::style(&l))
        else {
            return;
        };
        let (text, sel) = {
            let s = editor.read(cx);
            (s.value().to_string(), s.selected_range())
        };
        let Some(edit) = crate::comment::toggle(&text, sel.start..sel.end, style) else {
            return;
        };
        // out of visual mode, as after any vim operator on a selection
        let vim_block = self
            .vim
            .as_mut()
            .filter(|v| v.engine.mode() != vim::Mode::Insert)
            .map(|v| v.engine.reset())
            .is_some();
        editor.update(cx, |s, cx| {
            s.set_selected_range(edit.range, cx);
            s.replace(edit.text, window, cx);
            s.set_selected_range(edit.selection.clone(), cx);
        });
        if vim_block {
            crate::vim_mode::apply(
                &editor,
                vec![vim::Effect::Cursor(edit.selection.start)],
                window,
                cx,
            );
        }
        self.sync_block_cursor(&editor, cx);
        cx.notify();
    }

    fn schedule_autosave(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(delay) = self.autosave_delay else {
            return;
        };
        let path = self.files[ix].path.clone();
        self.files[ix].autosave = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let Ok(handle) = this.read_with(cx, |this, _| this.window_handle) else {
                return;
            };
            let _ = cx.update_window(handle, |_, window, cx| {
                let _ = this.update(cx, |this, cx| {
                    if let Some(ix) = this.files.iter().position(|f| f.path == path) {
                        this.before_save(ix, true, window, cx);
                        this.save_file(ix, cx);
                    }
                });
            });
        }));
    }

    /// VS Code's save participants (`files.trimTrailingWhitespace`,
    /// `files.trimFinalNewlines`, `files.insertFinalNewline`), applied to the
    /// buffer like an edit so the cursor and the view stay put. Auto save
    /// leaves the cursor's line alone.
    fn before_save(&mut self, ix: usize, auto: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(f) = self.files.get(ix) else { return };
        let lang = assets(cx).language_id(&f.path);
        let opts = crate::save_participants::Options::from_settings(
            vscode_theme::workbench(cx).settings(),
            lang.as_deref(),
        );
        if !opts.any() {
            return;
        }
        let editor = f.editor.clone();
        let (old, cursor_line) = {
            let s = editor.read(cx);
            let text = s.value().to_string();
            let c = s.cursor().min(text.len());
            let line = text[..c].matches('\n').count();
            (text, auto.then_some(line))
        };
        let new = crate::save_participants::apply(&old, opts, cursor_line);
        if new != old {
            let path = f.path.clone();
            self.apply_replacements(&path, &old, vec![(0..old.len(), new)], window, cx);
        }
    }

    /// Recompute git gutter marks for a file from its (possibly unsaved) buffer.
    /// Bracket pair colorization, once edits pause (the syntax tree is
    /// current by then, so brackets in strings and comments are skipped).
    fn schedule_brackets(&mut self, ix: usize, cx: &mut Context<Self>) {
        let path = self.files[ix].path.clone();
        self.files[ix].brackets_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(60))
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(f) = this.files.iter().find(|f| f.path == path) else {
                    return;
                };
                let settings = vscode_theme::workbench(cx).settings();
                let enabled = settings
                    .get("editor.bracketPairColorization.enabled")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                if !enabled {
                    f.brackets.clear(cx);
                    return;
                }
                let colors = [
                    wb(cx, "editorBracketHighlight.foreground1"),
                    wb(cx, "editorBracketHighlight.foreground2"),
                    wb(cx, "editorBracketHighlight.foreground3"),
                ];
                let unexpected = wb(cx, "editorBracketHighlight.unexpectedBracket.foreground");
                let decorations: Vec<TextDecoration> = {
                    let s = f.editor.read(cx);
                    let text = s.value().to_string();
                    crate::brackets::colorize(&text, |i| {
                        matches!(
                            s.syntax_context_at(i),
                            gpui_component::input::SyntaxContext::Code
                        )
                    })
                    .into_iter()
                    .map(|(range, c)| {
                        let color = match c {
                            crate::brackets::Color::Level(d) => colors[d % colors.len()],
                            crate::brackets::Color::Unexpected => unexpected,
                        };
                        TextDecoration::new(
                            range,
                            HighlightStyle {
                                color: Some(color),
                                ..Default::default()
                            },
                        )
                    })
                    .collect()
                };
                f.brackets.set(decorations, cx);
            });
        }));
    }

    fn update_gutter(&mut self, ix: usize, cx: &mut Context<Self>) {
        // every edit (typing, format, reload from disk) comes through here
        self.schedule_brackets(ix, cx);
        let colors = vscode_theme::editor_colors(cx);
        let file = &mut self.files[ix];
        let text = file.editor.read(cx).value().to_string();
        file.dirty = text != file.saved;
        let Some(repo) = crate::repos::repo_for(&self.repos, &file.path) else {
            return;
        };
        let Ok(rel) = file.path.strip_prefix(repo.root()) else {
            return;
        };
        let hunks = repo.diff_buffer(rel, &text).unwrap_or_default();
        let starts = line_starts(&text);
        let line_range = |start: u32, end: u32| {
            let s = starts
                .get(start as usize - 1)
                .copied()
                .unwrap_or(text.len());
            let e = starts
                .get(end as usize)
                .map(|o| o.saturating_sub(1))
                .unwrap_or(text.len());
            s..e.max(s)
        };
        let marks = git::gutter_marks(&hunks);
        let wbc = vscode_theme::workbench(cx);
        let ruler: Vec<OverviewRulerDecoration> = marks
            .iter()
            .map(|m| {
                let (range, key) = match *m {
                    git::GutterMark::Added { start, end } => (
                        line_range(start, end),
                        "editorOverviewRuler.addedForeground",
                    ),
                    git::GutterMark::Modified { start, end } => (
                        line_range(start, end),
                        "editorOverviewRuler.modifiedForeground",
                    ),
                    git::GutterMark::Removed { after } => {
                        let at = starts.get(after as usize).copied().unwrap_or(text.len());
                        (at..at, "editorOverviewRuler.deletedForeground")
                    }
                };
                OverviewRulerDecoration::new(range)
                    .with_lane(OverviewRulerLane::Left)
                    .with_color(wbc.color(key))
            })
            .collect();
        file.git_ruler.set(ruler, cx);
        let decorations = marks
            .into_iter()
            .map(|m| match m {
                git::GutterMark::Added { start, end } => {
                    GutterDecoration::new(line_range(start, end)).with_color(colors.added)
                }
                git::GutterMark::Modified { start, end } => {
                    GutterDecoration::new(line_range(start, end)).with_color(colors.modified)
                }
                git::GutterMark::Removed { after } => {
                    let at = starts.get(after as usize).copied().unwrap_or(text.len());
                    GutterDecoration::new(at..at).with_color(colors.deleted)
                }
            })
            .collect();
        file.gutter.set(decorations, cx);
        cx.notify();
    }

    /// Status of every repository, computed off the main thread (dozens of
    /// nested repos can take a while).
    fn refresh_git(&mut self, cx: &mut Context<Self>) {
        self.git_generation += 1;
        let generation = self.git_generation;
        let roots: Vec<PathBuf> = self.repos.iter().map(|r| r.root().to_path_buf()).collect();
        cx.spawn(async move |this, cx| {
            let results = cx
                .background_executor()
                .spawn(async move {
                    roots
                        .into_iter()
                        .map(|root| {
                            // git2 repos aren't Sync: open a fresh handle here
                            let st = git::Repo::discover(&root)
                                .ok()
                                .flatten()
                                .and_then(|r| r.status().ok());
                            (root, st.unwrap_or_default())
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.git_generation == generation {
                    this.changes = results;
                    this.publish_git(cx);
                }
            });
        })
        .detach();
        for ix in 0..self.files.len() {
            self.update_gutter(ix, cx);
        }
    }

    /// Status of one repository, synchronously (after save / stage / commit).
    fn refresh_repo(&mut self, root: &Path, cx: &mut Context<Self>) {
        let Some(repo) = self.repos.iter().find(|r| r.root() == root) else {
            return;
        };
        let st = repo.status().unwrap_or_default();
        match self.changes.iter_mut().find(|(r, _)| r == root) {
            Some(entry) => entry.1 = st,
            None => self.changes.push((root.to_path_buf(), st)),
        }
        self.publish_git(cx);
        for ix in 0..self.files.len() {
            if self.files[ix].path.starts_with(root) {
                self.update_gutter(ix, cx);
            }
        }
    }

    fn publish_git(&mut self, cx: &mut Context<Self>) {
        self.reload_diff(cx);
        let changes = self.changes.clone();
        self.explorer.update(cx, |e, cx| e.set_git(&changes, cx));
        self.scm.update(cx, |s, cx| {
            for (root, list) in changes {
                s.set_changes(&root, list, cx);
            }
        });
        cx.notify();
    }

    fn reload_from_disk(&mut self, paths: &[PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        self.lsp.update(cx, |m, _| m.files_changed(paths));
        for ix in 0..self.files.len() {
            if paths.contains(&self.files[ix].path) && !self.files[ix].dirty {
                self.schedule_brackets(ix, cx);
            }
        }
        for f in &mut self.files {
            if !paths.iter().any(|p| p == &f.path) || f.dirty {
                continue; // never clobber unsaved edits
            }
            // unchanged (e.g. our own save echoed by the watcher): nothing to do
            if let Ok(text) = std::fs::read_to_string(&f.path)
                && text != f.saved
            {
                // like VS Code: only the changed lines are replaced (one undo
                // step), the cursor and the lines on screen stay put
                let old = f.editor.read(cx).value().to_string();
                let edits = crate::formatter::text_edits(&old, &text);
                f.editor
                    .update(cx, |s, cx| s.apply_external_edits(edits, window, cx));
                // no Change event: tell the language servers ourselves, or
                // they keep checking the old text
                self.lsp.update(cx, |m, cx| m.change(&f.path, &text, cx));
                f.saved = text;
            }
        }
        if let Some((view, _)) = &self.doc
            && paths.contains(&view.read(cx).path)
        {
            view.update(cx, |v, cx| v.reload(window, cx));
        }
        self.explorer.update(cx, |e, cx| e.refresh(cx));
        self.refresh_git(cx);
    }

    fn save_file(&mut self, ix: usize, cx: &mut Context<Self>) {
        let f = &mut self.files[ix];
        let text = f.editor.read(cx).value().to_string();
        if text != f.saved && std::fs::write(&f.path, &text).is_ok() {
            f.saved = text;
            f.dirty = false;
            let path = f.path.clone();
            self.lsp.update(cx, |m, _| m.save(&path));
            if let Some(root) =
                crate::repos::repo_for(&self.repos, &path).map(|r| r.root().to_path_buf())
            {
                self.refresh_repo(&root, cx);
            }
        }
    }

    /// Save (from the palette; the key itself goes through `on_keystroke`):
    /// runs the user's keybindings.json chain for ⌘S in this language (e.g.
    /// ruff organize imports -> ruff format -> save), else a plain save.
    fn on_save(&mut self, _: &Save, window: &mut Window, cx: &mut Context<Self>) {
        let Some(f) = self.files.last() else { return };
        let path = f.path.clone();
        let key = Keystroke::parse(if cfg!(target_os = "macos") {
            "cmd-s"
        } else {
            "ctrl-s"
        })
        .unwrap();
        match self
            .user_steps(&key, true, window, cx)
            .filter(|s| s.contains(&crate::formatter::Step::Save))
        {
            Some(steps) => self.run_steps(path, steps, window, cx),
            None => {
                let ix = self.files.len() - 1;
                self.before_save(ix, false, window, cx);
                self.save_file(ix, cx);
            }
        }
    }

    /// The steps keybindings.json binds to this key in the current context
    /// (`in_editor`: treat the editor as focused). Bindings whose commands
    /// ferrum doesn't have are passed over, so the key keeps its meaning.
    fn user_steps(
        &self,
        key: &Keystroke,
        in_editor: bool,
        window: &Window,
        cx: &App,
    ) -> Option<Vec<crate::formatter::Step>> {
        if self.keybindings.is_empty() {
            return None;
        }
        let active = self.active();
        let when = crate::keymap::WhenContext {
            editor_focus: in_editor
                || active.is_some_and(|f| f.editor.read(cx).focus_handle(cx).is_focused(window)),
            terminal_focus: self.terminal.read(cx).has_focus(window, cx),
            lang: active
                .and_then(|f| assets(cx).language_id(&f.path))
                .unwrap_or_default(),
            filename: active
                .and_then(|f| f.path.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            vim_mode: self.vim.as_ref().map(|v| match v.engine.mode() {
                vim::Mode::Normal => "Normal",
                vim::Mode::Insert => "Insert",
                vim::Mode::Visual => "Visual",
                vim::Mode::VisualLine => "VisualLine",
            }),
        };
        crate::keymap::matching(&self.keybindings, key, &when).find_map(|b| {
            let ids: Vec<&'static str> = self.commands().iter().map(|c| c.id).collect();
            let steps: Vec<_> = b
                .commands
                .iter()
                .filter_map(|id| crate::formatter::step_for(id, |id| ids.contains(&id)))
                .collect();
            (!steps.is_empty()).then_some(steps)
        })
    }

    fn run_steps(
        &mut self,
        path: PathBuf,
        steps: Vec<crate::formatter::Step>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::formatter::Step;
        cx.spawn_in(window, async move |this, cx| {
            for step in steps {
                if step == Step::Save {
                    let _ = this.update_in(cx, |this, window, cx| {
                        if let Some(ix) = this.files.iter().position(|f| f.path == path) {
                            this.before_save(ix, false, window, cx);
                            this.save_file(ix, cx);
                        }
                    });
                    continue;
                }
                if let Step::Command(id) = &step {
                    let _ = this.update_in(cx, |this, window, cx| this.run_command(id, window, cx));
                    continue;
                }
                let Ok(Some(task)) = this.update(cx, |this, cx| this.edits_task(&path, &step, cx))
                else {
                    continue;
                };
                match task.await {
                    Ok((snapshot, reps)) => {
                        let _ = this.update_in(cx, |this, window, cx| {
                            this.apply_replacements(&path, &snapshot, reps, window, cx)
                        });
                    }
                    Err(e) => eprintln!("[format] {e:#}"),
                }
            }
        })
        .detach();
    }

    /// Computes edits for a format / organize-imports step against the
    /// current buffer. Returns (buffer snapshot, replacements).
    fn edits_task(
        &self,
        path: &Path,
        step: &crate::formatter::Step,
        cx: &mut Context<Self>,
    ) -> Option<Task<anyhow::Result<(String, TextEdits)>>> {
        use crate::formatter::{self as fmt, Formatter, Step};
        let file = self.files.iter().find(|f| f.path == path)?;
        let text = file.editor.read(cx).value().to_string();
        let servers = self.lsp.read(cx).servers_for(path);
        let lang = assets(cx).language_id(path).unwrap_or_default();
        let settings = vscode_theme::workbench(cx).settings().clone();
        let path = path.to_path_buf();
        match step {
            Step::OrganizeImports { server, kind } => {
                let s = fmt::pick(&servers, *server, |c| c.code_action_provider.is_some())?.clone();
                let kind = *kind;
                Some(cx.background_executor().spawn(async move {
                    let edits = fmt::organize_imports(&s, &path, kind, &text).await?;
                    let reps = fmt::to_replacements(&text, &edits);
                    Ok((text, reps))
                }))
            }
            Step::Format { server } => {
                let formatter = server
                    .map(Formatter::Lsp)
                    .or_else(|| fmt::default_formatter(&settings, &lang));
                if formatter == Some(Formatter::Prettier) {
                    return Some(cx.background_executor().spawn(async move {
                        let new = fmt::prettier(&path, &text)?;
                        let reps = fmt::diff_replacement(&text, &new).into_iter().collect();
                        Ok((text, reps))
                    }));
                }
                let named = match formatter {
                    Some(Formatter::Lsp(n)) => fmt::pick(&servers, Some(n), |_| true),
                    _ => None,
                };
                let s = named
                    .or_else(|| {
                        fmt::pick(&servers, None, |c| c.document_formatting_provider.is_some())
                    })?
                    .clone();
                let mut options = fmt::formatting_options(&settings);
                options.tab_size = file.indent.tab_size as u32;
                options.insert_spaces = !file.indent.hard_tabs;
                Some(cx.background_executor().spawn(async move {
                    let edits = fmt::lsp_format(&s, &path, options).await?;
                    let reps = fmt::to_replacements(&text, &edits);
                    Ok((text, reps))
                }))
            }
            Step::Save | Step::Command(_) => None,
        }
    }

    fn apply_replacements(
        &mut self,
        path: &Path,
        snapshot: &str,
        reps: Vec<(std::ops::Range<usize>, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(file) = self.files.iter().find(|f| f.path == path) else {
            return;
        };
        let editor = file.editor.clone();
        if reps.is_empty() || editor.read(cx).value().as_ref() != snapshot {
            return; // buffer changed while the server was working
        }
        // The result as a line diff (a formatter usually sends the whole
        // document back): like VS Code, unchanged lines keep their place, so
        // the cursor stays by its code and the view doesn't jump.
        let mut new = snapshot.to_string();
        let mut reps = reps;
        reps.sort_by(|a, b| b.0.start.cmp(&a.0.start).then(b.0.end.cmp(&a.0.end)));
        for (range, text) in reps {
            if range.end <= new.len()
                && new.is_char_boundary(range.start)
                && new.is_char_boundary(range.end)
            {
                new.replace_range(range, &text);
            }
        }
        let edits = crate::formatter::text_edits(snapshot, &new);
        if edits.is_empty() {
            return;
        }
        editor.update(cx, |s, cx| s.apply_external_edits(edits, window, cx));
        if self
            .vim
            .as_ref()
            .is_some_and(|v| v.engine.mode() == vim::Mode::Normal)
        {
            let c = editor.read(cx).selected_range().start;
            crate::vim_mode::apply(&editor, vec![vim::Effect::Cursor(c)], window, cx);
        }
        // apply_external_edits emits no Change: do what typing would
        if let Some(ix) = self.files.iter().position(|f| f.path == path) {
            self.update_gutter(ix, cx);
            self.schedule_autosave(ix, cx);
        }
        self.lsp.update(cx, |m, cx| m.change(path, &new, cx));
        cx.notify();
    }

    fn run_editor_step(
        &mut self,
        step: crate::formatter::Step,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(f) = self.files.last() {
            let path = f.path.clone();
            self.run_steps(path, vec![step], window, cx);
        }
    }

    fn peek_references_at(
        &mut self,
        path: &Path,
        pos: lsp::lsp_types::Position,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active().map(|f| f.path.as_path()) != Some(path) {
            self.open(path, window, cx);
        }
        if let Some(f) = self.active() {
            let text = f.editor.read(cx).value().to_string();
            let off = crate::formatter::offset_of(&text, pos);
            let e = f.editor.clone();
            if self
                .vim
                .as_ref()
                .is_some_and(|v| v.engine.mode() == vim::Mode::Normal)
            {
                crate::vim_mode::apply(&e, vec![vim::Effect::Cursor(off)], window, cx);
            } else {
                e.update(cx, |s, cx| s.set_selected_range(off..off, cx));
            }
        }
        self.peek_references(window, cx);
    }

    /// ⇧F12: references of the symbol under the cursor, in a peek panel.
    fn peek_references(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(f) = self.files.last() else { return };
        let path = f.path.clone();
        let text = f.editor.read(cx).value().to_string();
        let offset = f.editor.read(cx).selected_range().start.min(text.len());
        // the identifier under the cursor, for the title
        let is_word = |c: char| c.is_alphanumeric() || c == '_';
        let start = text[..offset]
            .char_indices()
            .rev()
            .take_while(|(_, c)| is_word(*c))
            .last()
            .map_or(offset, |(i, _)| i);
        let end = text[offset..]
            .char_indices()
            .find(|(_, c)| !is_word(*c))
            .map_or(text.len(), |(i, _)| offset + i);
        let symbol = text[start..end].to_string();
        let pos = crate::formatter::utf16_position(&text, offset);
        let task = self.lsp.read(cx).references(&path, pos, cx);
        cx.spawn_in(window, async move |this, cx| {
            let locations = task.await.unwrap_or_default();
            let _ = this.update_in(cx, |this, window, cx| {
                if locations.is_empty() {
                    this.lsp.update(cx, |m, cx| {
                        m.status = Some(format!("No references found for '{symbol}'"));
                        cx.emit(LspEvent::Status);
                    });
                    return;
                }
                let buffers: Vec<(PathBuf, String)> = this
                    .files
                    .iter()
                    .map(|f| (f.path.clone(), f.editor.read(cx).value().to_string()))
                    .collect();
                let root = this.root.clone();
                let peek = cx
                    .new(|cx| ReferencesPeek::new(&root, symbol, locations, &buffers, window, cx));
                let sub =
                    cx.subscribe_in(
                        &peek,
                        window,
                        |this, _, ev: &PeekEvent, window, cx| match ev {
                            PeekEvent::Open(p, pos) => {
                                let (p, pos) = (p.clone(), *pos);
                                this.peek = None;
                                this.open_at(&p, pos, window, cx);
                            }
                            PeekEvent::Close => {
                                this.peek = None;
                                this.restore_focus(window, cx);
                                cx.notify();
                            }
                        },
                    );
                peek.update(cx, |p, cx| p.focus(window, cx));
                this.peek = Some((peek, sub));
                cx.notify();
            });
        })
        .detach();
    }

    /// F8 / ⇧F8: jump to the next/previous diagnostic in the file (wrapping).
    fn goto_problem(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(f) = self.files.last() else { return };
        let editor = f.editor.clone();
        let text = editor.read(cx).value().to_string();
        let mut starts: Vec<usize> = self
            .lsp
            .read(cx)
            .diagnostics_for(&f.path)
            .iter()
            .map(|d| crate::formatter::offset_of(&text, d.range.start))
            .collect();
        if starts.is_empty() {
            return;
        }
        starts.sort_unstable();
        starts.dedup();
        let cur = editor.read(cx).selected_range().start;
        let target = if forward {
            starts
                .iter()
                .copied()
                .find(|&o| o > cur)
                .unwrap_or(starts[0])
        } else {
            starts
                .iter()
                .rev()
                .copied()
                .find(|&o| o < cur)
                .unwrap_or(*starts.last().unwrap())
        };
        if self
            .vim
            .as_ref()
            .is_some_and(|v| v.engine.mode() == vim::Mode::Normal)
        {
            crate::vim_mode::apply(&editor, vec![vim::Effect::Cursor(target)], window, cx);
        } else {
            editor.update(cx, |s, cx| s.set_selected_range(target..target, cx));
        }
        editor.update(cx, |s, cx| s.focus(window, cx));
        self.show_source(window, cx);
    }

    /// Pushes this file's diagnostics into its editor and refreshes counts.
    fn apply_diagnostics(&mut self, path: &Path, cx: &mut Context<Self>) {
        let diags = self.lsp.read(cx).diagnostics_for(path);
        if let Some(f) = self.files.iter().find(|f| f.path == path) {
            let text = f.editor.read(cx).value().to_string();
            let wbc = vscode_theme::workbench(cx);
            let ruler: Vec<OverviewRulerDecoration> = diags
                .iter()
                .map(|d| {
                    let key = match d.severity {
                        Some(lsp::lsp_types::DiagnosticSeverity::WARNING) => {
                            "editorOverviewRuler.warningForeground"
                        }
                        Some(lsp::lsp_types::DiagnosticSeverity::INFORMATION)
                        | Some(lsp::lsp_types::DiagnosticSeverity::HINT) => {
                            "editorOverviewRuler.infoForeground"
                        }
                        _ => "editorOverviewRuler.errorForeground",
                    };
                    let a = crate::formatter::offset_of(&text, d.range.start);
                    let b = crate::formatter::offset_of(&text, d.range.end).max(a);
                    OverviewRulerDecoration::new(a..b)
                        .with_lane(OverviewRulerLane::Right)
                        .with_color(wbc.color(key))
                })
                .collect();
            f.problem_ruler.set(ruler, cx);
            f.editor.update(cx, |s, cx| {
                if let Some(set) = s.diagnostics_mut() {
                    set.clear();
                    set.extend(diags);
                }
                cx.notify();
            });
        }
        let problems = self.lsp.read(cx).problem_counts();
        self.explorer
            .update(cx, |e, cx| e.set_problems(problems, cx));
        cx.notify();
    }

    /// Opens a file and puts the cursor at an LSP position (Go to Definition).
    fn open_at(
        &mut self,
        path: &Path,
        pos: lsp::lsp_types::Position,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open(path, window, cx);
        self.show_source(window, cx);
        // (a document has no place to go to, and covers another file)
        if let Some(f) = self.files.last().filter(|f| f.path == path) {
            let e = f.editor.clone();
            e.update(cx, |s, cx| s.set_cursor_position(pos, window, cx));
        }
        self.explorer.update(cx, |e, cx| e.reveal(path, cx));
    }

    fn on_close(&mut self, _: &CloseEditor, window: &mut Window, cx: &mut Context<Self>) {
        if self.terminal_visible && self.terminal.read(cx).has_focus(window, cx) {
            self.terminal.update(cx, |t, cx| t.kill_active(window, cx));
            cx.notify();
            return;
        }
        if self.diff.take().is_some() || self.image.take().is_some() || self.doc.take().is_some() {
            self.sync_scm_active(cx);
            self.restore_focus(window, cx);
            cx.notify();
            return;
        }
        if let Some(ix) = self.files.len().checked_sub(1) {
            self.save_file(ix, cx);
            if let Some(f) = self.files.pop() {
                self.lsp.update(cx, |m, _| m.close(&f.path));
            }
            cx.defer(crate::session::save);
            self.restore_focus(window, cx);
            cx.notify();
        } else {
            // VS Code: ⌘W with no editor open closes the window (only this one)
            window.remove_window();
        }
    }

    /// ⇧⌘W: closes this window (other ferrum windows stay).
    fn on_close_window(&mut self, _: &CloseWindow, window: &mut Window, _: &mut Context<Self>) {
        window.remove_window();
    }

    /// VS Code: clicking a change in Source Control opens a diff editor.
    fn open_diff(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = crate::repos::repo_for(&self.repos, path).cloned() else {
            return self.open(path, window, cx);
        };
        // diff the unsaved buffer if the file is open
        let current = self
            .files
            .iter()
            .find(|f| f.path == path)
            .map(|f| f.editor.read(cx).value().to_string());
        let inline = self.state.diff_inline();
        let view = cx.new(|cx| DiffView::new(repo, path.to_path_buf(), current, inline, cx));
        let sub = cx.subscribe_in(
            &view,
            window,
            |this, _, ev: &DiffViewEvent, window, cx| match ev {
                DiffViewEvent::OpenFile(p) => {
                    let p = p.clone();
                    if p.is_file() {
                        this.open(&p, window, cx);
                        this.explorer.update(cx, |e, cx| e.reveal(&p, cx));
                    }
                }
                DiffViewEvent::ModeChanged(inline) => {
                    this.state.set_diff_inline(*inline);
                    this.state.save();
                }
            },
        );
        view.update(cx, |v, cx| v.focus(window, cx));
        self.diff_title = path.file_name().map(|n| n.to_string_lossy().into_owned());
        self.diff = Some((view, sub));
        self.sync_scm_active(cx);
        cx.notify();
    }

    /// Selects the open diff's file in Source Control.
    fn sync_scm_active(&mut self, cx: &mut Context<Self>) {
        let path = self.diff.as_ref().map(|(v, _)| v.read(cx).path.clone());
        self.scm.update(cx, |s, cx| s.set_active(path, cx));
    }

    fn reload_diff(&mut self, cx: &mut Context<Self>) {
        if let Some((view, _)) = &self.diff {
            let path = view.read(cx).path.clone();
            let current = self
                .files
                .iter()
                .find(|f| f.path == path)
                .map(|f| f.editor.read(cx).value().to_string());
            view.update(cx, |v, cx| v.reload(current, cx));
        }
    }

    /// Key bindings live on the workspace, so focus must always be inside it:
    /// the active editor, or the workspace itself when no file is open.
    fn restore_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((view, _)) = &self.image {
            let h = view.read(cx).focus_handle();
            window.focus(&h, cx);
            return;
        }
        if let Some((view, _)) = &self.diff {
            view.update(cx, |v, cx| v.focus(window, cx));
            return;
        }
        if let Some((view, _)) = &self.doc {
            let h = view.read(cx).focus_handle(cx);
            window.focus(&h, cx);
            return;
        }
        match self.active() {
            Some(OpenFile {
                previewing: true,
                preview: Some(preview),
                ..
            }) => {
                let h = preview.focus_handle(cx);
                window.focus(&h, cx);
            }
            Some(f) => {
                let e = f.editor.clone();
                e.update(cx, |s, cx| s.focus(window, cx));
            }
            None => window.focus(&self.focus, cx),
        }
    }

    fn on_explorer_event(
        &mut self,
        ev: &ExplorerEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match ev {
            ExplorerEvent::Open(p) => self.open(p, window, cx),
            ExplorerEvent::Remove(root) => {
                let roots = self
                    .linked_roots(cx)
                    .into_iter()
                    .filter(|r| r != root)
                    .collect();
                self.set_linked(roots, window, cx);
            }
            ExplorerEvent::Create { path, dir } => {
                // "a/b/c.rs" creates the folders on the way; never overwrites
                let made = if *dir {
                    std::fs::create_dir_all(path)
                } else {
                    path.parent()
                        .map_or(Ok(()), std::fs::create_dir_all)
                        .and_then(|_| {
                            std::fs::OpenOptions::new()
                                .write(true)
                                .create_new(true)
                                .open(path)
                                .map(drop)
                        })
                };
                match made {
                    Ok(()) => {
                        self.refresh_trees(Some(path), cx);
                        if !*dir {
                            self.open(path, window, cx);
                        }
                    }
                    Err(e) => self.fs_error(
                        &format!("Unable to create {}", path.display()),
                        &e.to_string(),
                        window,
                        cx,
                    ),
                }
            }
            ExplorerEvent::Rename { from, to } => {
                let renamed = self.move_path(from, to, window, cx);
                self.refresh_trees(renamed.is_ok().then_some(to), cx);
                if let Err(e) = renamed {
                    self.fs_error(
                        &format!("Unable to rename {}", from.display()),
                        &e.to_string(),
                        window,
                        cx,
                    );
                }
            }
            ExplorerEvent::Paste { from, dir, cut } => {
                self.paste_files(from, dir, *cut, window, cx)
            }
            ExplorerEvent::AddToChat(path) => {
                let mention = crate::agent_input::mention_text(path, &self.root, None);
                self.show_agent(cx);
                self.agent
                    .update(cx, |a, cx| a.insert_text(format!("{mention} "), window, cx));
            }
            ExplorerEvent::Delete(path) => match trash::delete(path) {
                Ok(()) => {
                    // unsaved changes go with the file: saving would bring it back
                    self.close_files_under(path, false, cx);
                    self.refresh_trees(None, cx);
                    self.restore_focus(window, cx);
                }
                Err(e) => self.fs_error(
                    &format!("Unable to delete {}", path.display()),
                    &e.to_string(),
                    window,
                    cx,
                ),
            },
        }
        cx.notify();
    }

    /// Closes the editors of `path` (a file, or a folder with its files) and
    /// returns their paths, oldest first. `save`: write unsaved changes first.
    /// Moves a file or folder; its open editors are saved, closed and
    /// reopened under the new path.
    fn move_path(
        &mut self,
        from: &Path,
        to: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> std::io::Result<()> {
        let open = self.close_files_under(from, true, cx);
        let moved = std::fs::rename(from, to);
        for p in &open {
            let p = match (&moved, p.strip_prefix(from)) {
                (Ok(()), Ok(rel)) if rel.as_os_str().is_empty() => to.to_path_buf(),
                (Ok(()), Ok(rel)) => to.join(rel),
                _ => p.clone(),
            };
            self.open(&p, window, cx);
        }
        moved
    }

    /// Paste / drop into `dir`: moves (`cut`) or copies; a copy next to the
    /// original gets VS Code's "name copy" name, a move never overwrites.
    fn paste_files(
        &mut self,
        from: &[PathBuf],
        dir: &Path,
        cut: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut last = None;
        let mut errors = Vec::new();
        for src in from {
            let Some(name) = src.file_name() else {
                continue;
            };
            if dir.starts_with(src) {
                errors.push(format!(
                    "Cannot put '{}' inside itself.",
                    name.to_string_lossy()
                ));
                continue;
            }
            let res = if cut {
                let to = dir.join(name);
                if to == *src {
                    continue;
                }
                if std::fs::symlink_metadata(&to).is_ok() {
                    Err(std::io::Error::new(
                        std::io::ErrorKind::AlreadyExists,
                        format!(
                            "'{}' already exists in the destination folder.",
                            name.to_string_lossy()
                        ),
                    ))
                } else {
                    self.move_path(src, &to, window, cx).map(|_| to)
                }
            } else {
                let to = files::copy_target(dir, name);
                files::copy_recursive(src, &to).map(|_| to)
            };
            match res {
                Ok(to) => last = Some(to),
                Err(e) => errors.push(format!("{}: {e}", src.display())),
            }
        }
        self.refresh_trees(last.as_deref(), cx);
        if !errors.is_empty() {
            let what = if cut { "move" } else { "copy" };
            self.fs_error(&format!("Unable to {what}"), &errors.join("\n"), window, cx);
        }
    }

    /// The file shown in the editor area (an editor, image or diff).
    fn active_path(&self, cx: &App) -> Option<PathBuf> {
        if let Some((view, _)) = &self.diff {
            return Some(view.read(cx).path.clone());
        }
        if let Some((view, _)) = &self.image {
            return Some(view.read(cx).path.clone());
        }
        if let Some((view, _)) = &self.doc {
            return Some(view.read(cx).path.clone());
        }
        self.active().map(|f| f.path.clone())
    }

    fn close_files_under(
        &mut self,
        path: &Path,
        save: bool,
        cx: &mut Context<Self>,
    ) -> Vec<PathBuf> {
        let mut closed = Vec::new();
        let mut ix = 0;
        while ix < self.files.len() {
            if !self.files[ix].path.starts_with(path) {
                ix += 1;
                continue;
            }
            if save {
                self.save_file(ix, cx);
            }
            let f = self.files.remove(ix); // dropping it cancels a pending autosave
            self.lsp.update(cx, |m, _| m.close(&f.path));
            closed.push(f.path);
        }
        if !closed.is_empty() {
            cx.defer(crate::session::save);
        }
        closed
    }

    /// Re-reads the trees after a change made here, selecting `reveal`.
    fn refresh_trees(&mut self, reveal: Option<&Path>, cx: &mut Context<Self>) {
        let trees = std::iter::once(self.explorer.clone())
            .chain(self.linked.iter().map(|(e, _)| e.clone()));
        for tree in trees.collect::<Vec<_>>() {
            tree.update(cx, |e, cx| {
                e.refresh(cx);
                if let Some(p) = reveal.filter(|p| p.starts_with(e.root())) {
                    e.reveal(p, cx);
                }
            });
        }
        self.refresh_git(cx);
    }

    fn fs_error(&self, message: &str, detail: &str, window: &mut Window, cx: &mut Context<Self>) {
        drop(window.prompt(PromptLevel::Critical, message, Some(detail), &["OK"], cx));
    }

    fn on_refresh(&mut self, _: &Refresh, _: &mut Window, cx: &mut Context<Self>) {
        self.explorer.update(cx, |e, cx| e.refresh(cx));
        self.refresh_git(cx);
    }

    fn show(&mut self, view: SideView, cx: &mut Context<Self>) {
        // Clicking the active icon toggles the sidebar, like VS Code.
        if self.side == view && self.sidebar_visible {
            self.sidebar_visible = false;
        } else {
            self.side = view;
            self.sidebar_visible = true;
        }
        cx.notify();
    }

    // ---------- quick input (⌘P / ⇧⌘P / ⌃G / ⌘R) ----------

    fn commands(&self) -> Vec<Command> {
        let c = |id, title, keys| Command { id, title, keys };
        let mut v = vec![
            c("workbench.action.quickOpen", "Go to File...", "⌘P"),
            c("workbench.action.showCommands", "Show All Commands", "⇧⌘P"),
            c("workbench.action.gotoLine", "Go to Line/Column...", "⌃G"),
            c(
                "workbench.action.gotoSymbol",
                "Go to Symbol in Editor...",
                "⇧⌘O",
            ),
            c("workbench.action.openRecent", "File: Open Recent...", "⌃R"),
            c("workbench.action.newWindow", "New Window", "⇧⌘N"),
            c(
                "workbench.action.files.openFolder",
                "File: Open Folder...",
                "⌘O",
            ),
            c("workbench.action.files.save", "File: Save", "⌘S"),
            c(
                "workbench.action.closeActiveEditor",
                "View: Close Editor",
                "⌘W",
            ),
            c(
                "workbench.action.reopenClosedEditor",
                "View: Reopen Closed Editor",
                "⇧⌘T",
            ),
            c("workbench.view.explorer", "View: Show Explorer", "⇧⌘E"),
            c("workbench.view.scm", "View: Show Source Control", "⌃⇧G"),
            c(
                "workbench.action.selectTheme",
                "Preferences: Color Theme",
                "⌘K ⌘T",
            ),
            c("actions.find", "Find", "⌘F"),
            c("editor.action.startFindReplaceAction", "Replace", "⌥⌘F"),
            c(
                "workbench.action.findInFiles",
                "Search: Find in Files",
                "⇧⌘F",
            ),
            c(
                "workbench.action.replaceInFiles",
                "Search: Replace in Files",
                "⇧⌘H",
            ),
            c(
                "workbench.action.toggleSidebarVisibility",
                "View: Toggle Primary Side Bar Visibility",
                "⌘B",
            ),
            c(
                "workbench.action.toggleAuxiliaryBar",
                "View: Toggle Secondary Side Bar Visibility",
                "⌥⌘B",
            ),
            c(
                "claude-vscode.insertAtMention",
                "Claude Code: Add Selection to Chat",
                "⌘L",
            ),
            c(
                "workbench.action.terminal.toggleTerminal",
                "View: Toggle Terminal",
                "⌃`",
            ),
            c(
                "workbench.action.togglePanel",
                "View: Toggle Panel Visibility",
                "⌘J",
            ),
            c(
                "workbench.action.terminal.new",
                "Terminal: Create New Terminal",
                "⌃⇧`",
            ),
            // off macOS Ctrl+W in a terminal belongs to the shell
            c(
                "workbench.action.terminal.kill",
                "Terminal: Kill the Active Terminal Instance",
                if cfg!(target_os = "macos") {
                    "⌘W"
                } else {
                    ""
                },
            ),
            c(
                "workbench.action.terminal.killAll",
                "Terminal: Kill All Terminals",
                "",
            ),
            c(
                "workbench.action.addRootFolder",
                "Workspaces: Add Folder to Workspace...",
                "",
            ),
            c(
                "workbench.action.terminal.runSelectedText",
                "Terminal: Run Selected Text in Active Terminal",
                "",
            ),
            c(
                "workbench.files.action.refreshFilesExplorer",
                "File: Refresh Explorer",
                "",
            ),
            c("git.refresh", "Git: Refresh", ""),
            c("git.commit", "Git: Commit", ""),
            c(
                "claude-vscode.newConversation",
                "Claude Code: New Conversation",
                "",
            ),
            c(
                "claude-vscode.pastConversations",
                "Claude Code: Open Past Conversations",
                "",
            ),
            c("claude-vscode.focus", "Claude Code: Focus Input", ""),
        ];
        v.push(c("toggleVim", "Vim: Toggle Vim Mode", ""));
        v.push(c("editor.action.formatDocument", "Format Document", "⇧⌥F"));
        v.push(c("editor.action.commentLine", "Toggle Line Comment", "⌘/"));
        v.push(c(
            "editor.action.referenceSearch.trigger",
            "Peek References",
            "⇧F12",
        ));
        v.push(c(
            "references-view.findReferences",
            "Find All References",
            "⇧⌥F12",
        ));
        v.push(c(
            "editor.action.marker.next",
            "Go to Next Problem (Error, Warning, Info)",
            "F8",
        ));
        v.push(c(
            "editor.action.marker.prev",
            "Go to Previous Problem (Error, Warning, Info)",
            "⇧F8",
        ));
        v.push(c(
            "editor.action.organizeImports",
            "Organize Imports",
            "⇧⌥O",
        ));
        v.push(c(
            "ferrum.installLanguageServers",
            "Install Language Servers",
            "",
        ));
        v.push(c(
            "ferrum.restartLanguageServers",
            "Restart Language Servers (LSP)",
            "",
        ));
        v.push(c(
            "ferrum.importVSCodeSettings",
            "Preferences: Import VS Code Settings",
            "",
        ));
        v.push(c(
            "markdown.showPreview",
            "View: Toggle Preview (Markdown, CSV)",
            "⇧⌘V",
        ));
        v.push(c(
            "workbench.action.files.copyPathOfActiveFile",
            "File: Copy Path of Active File",
            "⌥⌘C",
        ));
        v.push(c(
            "workbench.action.files.copyRelativePathOfActiveFile",
            "File: Copy Relative Path of Active File",
            "⇧⌥⌘C",
        ));
        v.push(c(
            "workbench.action.files.revealActiveFileInWindows",
            "File: Reveal Active File in Finder",
            "⌥⌘R",
        ));
        v.push(c(
            "ferrum.openInDefaultApp",
            "File: Open in Default App",
            "⌥⌘O",
        ));
        v.push(c(
            "toggle.diff.renderSideBySide",
            "Diff Editor: Toggle Inline View",
            "",
        ));
        v
    }

    fn open_quick(&mut self, prefix: &str, window: &mut Window, cx: &mut Context<Self>) {
        let recent_files: Vec<PathBuf> = self
            .state
            .file_history(&self.root)
            .into_iter()
            .filter(|p| self.active().is_none_or(|f| &f.path != p))
            .collect();
        let recent_cmds: Vec<&'static str> = {
            let cmds = self.commands();
            self.state
                .recent_commands()
                .iter()
                .filter_map(|id| cmds.iter().find(|c| c.id == id).map(|c| c.id))
                .collect()
        };
        let (root, cmds) = (self.root.clone(), self.commands());
        let extra = self.linked_roots(cx);
        let quick = cx.new(|cx| {
            QuickOpen::new(root, prefix, recent_files, cmds, recent_cmds, window, cx)
                .with_extra_roots(extra)
        });
        // symbols of the active file for `@` (typed now or later)
        let symbols = match self.active() {
            Some(f) => self.lsp.read(cx).document_symbols(&f.path, cx),
            None => Task::ready(Vec::new()),
        };
        let weak = quick.downgrade();
        cx.spawn(async move |_, cx| {
            let symbols = symbols.await;
            let _ = weak.update(cx, |q, cx| q.set_symbols(symbols, cx));
        })
        .detach();
        self.show_quick(quick, window, cx);
    }

    /// ⌘K ⌘T: Preferences: Color Theme.
    fn open_theme_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let themes = vscode_theme::list_themes();
        let current = vscode_theme::current_theme_name();
        let quick = cx.new(|cx| QuickOpen::themes(themes, current, window, cx));
        self.show_quick(quick, window, cx);
    }

    fn open_recent_folders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let folders = self.state.recent_folders(&self.root);
        let quick = cx.new(|cx| QuickOpen::recent_folders(folders, window, cx));
        self.show_quick(quick, window, cx);
    }

    fn show_quick(
        &mut self,
        quick: Entity<QuickOpen>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sub = cx.subscribe_in(
            &quick,
            window,
            |this, _, ev: &QuickOpenEvent, window, cx| {
                if let QuickOpenEvent::PreviewTheme(name) = ev {
                    // after this event (the picker is being updated right now)
                    let name = name.clone();
                    cx.defer(move |cx| vscode_theme::apply_theme(Some(&name), cx));
                    return;
                }
                this.close_quick(window, cx);
                match ev {
                    QuickOpenEvent::PreviewTheme(_) => {}
                    QuickOpenEvent::SetTheme(name) => {
                        let name = name.clone();
                        vscode_theme::save_theme_choice(&name);
                        cx.defer(move |cx| {
                            vscode_theme::apply_theme(None, cx);
                            // the other ferrum windows (processes) follow
                            for other in crate::ipc::others() {
                                crate::ipc::send(
                                    &other.socket,
                                    &serde_json::json!({ "reload_theme": true }),
                                );
                            }
                        });
                    }
                    QuickOpenEvent::OpenFile(p) => {
                        let p = p.clone();
                        this.open(&p, window, cx);
                        this.explorer.update(cx, |e, cx| e.reveal(&p, cx));
                    }
                    QuickOpenEvent::OpenFolder(p, new_window) => {
                        // We're inside this workspace's update, and looking for the
                        // folder in other windows reads every workspace (this one
                        // too): do it after the update.
                        let (p, new_window) = (p.clone(), *new_window);
                        let ws = cx.entity();
                        window.defer(cx, move |window, cx| {
                            if new_window {
                                crate::session::open_window(p, None, cx);
                            } else if !crate::session::activate_existing(&p, cx) {
                                ws.update(cx, |this, cx| this.switch_project(p, window, cx));
                            }
                        });
                    }
                    QuickOpenEvent::Run(id) => this.run_command(id, window, cx),
                    QuickOpenEvent::GotoLine(line, col) => {
                        this.show_source(window, cx);
                        if let Some(f) = this.active() {
                            let pos = gpui_component::input::Position::new(
                                line.saturating_sub(1),
                                col.unwrap_or(1).saturating_sub(1),
                            );
                            f.editor
                                .update(cx, |s, cx| s.set_cursor_position(pos, window, cx));
                        }
                    }
                    QuickOpenEvent::GotoSymbol(line, col) => {
                        if let Some(path) = this.active().map(|f| f.path.clone()) {
                            let pos = lsp::lsp_types::Position::new(*line, *col);
                            this.open_at(&path, pos, window, cx);
                            if this
                                .vim
                                .as_ref()
                                .is_some_and(|v| v.engine.mode() == vim::Mode::Normal)
                                && let Some(e) = this.active().map(|f| f.editor.clone())
                            {
                                let c = e.read(cx).selected_range().start;
                                crate::vim_mode::apply(
                                    &e,
                                    vec![vim::Effect::Cursor(c)],
                                    window,
                                    cx,
                                );
                            }
                        }
                    }
                    QuickOpenEvent::Dismiss => {}
                }
            },
        );
        quick.update(cx, |q, cx| q.focus(window, cx));
        self.quick = Some((quick, sub));
        cx.notify();
    }

    fn close_quick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.quick.take().is_some() {
            self.restore_focus(window, cx);
            cx.notify();
        }
    }

    fn run_command(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.state.touch_command(id);
        self.state.save();
        match id {
            "workbench.action.quickOpen" => self.open_quick("", window, cx),
            "workbench.action.showCommands" => self.open_quick(">", window, cx),
            "workbench.action.gotoLine" => self.open_quick(":", window, cx),
            "workbench.action.gotoSymbol" => self.open_quick("@", window, cx),
            "workbench.action.openRecent" => self.open_recent_folders(window, cx),
            "workbench.action.selectTheme" => self.open_theme_picker(window, cx),
            "workbench.action.newWindow" => pick_folder(true, None, cx),
            "workbench.action.files.openFolder" => {
                pick_folder(false, Some(cx.entity().downgrade()), cx)
            }
            "workbench.action.files.save" => self.on_save(&Save, window, cx),
            "workbench.action.closeActiveEditor" => self.on_close(&CloseEditor, window, cx),
            "workbench.action.reopenClosedEditor" => self.reopen_closed(window, cx),
            "workbench.view.explorer" => self.reveal_side(SideView::Explorer, cx),
            "workbench.view.scm" | "git.commit" => self.reveal_side(SideView::Scm, cx),
            "markdown.showPreview" => self.toggle_preview(window, cx),
            "workbench.action.files.copyPathOfActiveFile" => {
                window.dispatch_action(Box::new(CopyPath), cx)
            }
            "workbench.action.files.copyRelativePathOfActiveFile" => {
                window.dispatch_action(Box::new(CopyRelativePath), cx)
            }
            "workbench.action.files.revealActiveFileInWindows" => {
                window.dispatch_action(Box::new(RevealInFinder), cx)
            }
            "ferrum.openInDefaultApp" => window.dispatch_action(Box::new(OpenInDefaultApp), cx),
            "actions.find" | "editor.action.startFindReplaceAction" => {
                self.show_source(window, cx);
                if let Some(f) = self.active() {
                    let editor = f.editor.clone();
                    editor.update(cx, |s, cx| s.focus(window, cx));
                    let replace = id == "editor.action.startFindReplaceAction";
                    // after the focus change lands, so the editor receives it
                    window.defer(cx, move |window, cx| {
                        if replace {
                            window.dispatch_action(Box::new(gpui_component::input::Replace), cx);
                        } else {
                            window.dispatch_action(Box::new(gpui_component::input::Search), cx);
                        }
                    });
                }
            }
            "workbench.view.search" | "workbench.action.findInFiles" => {
                self.show_search(false, window, cx)
            }
            "workbench.action.replaceInFiles" => self.show_search(true, window, cx),
            "workbench.action.toggleSidebarVisibility" => self.toggle_sidebar(window, cx),
            "workbench.action.toggleAuxiliaryBar" => self.toggle_agent(window, cx),
            "claude-vscode.insertAtMention" => self.add_selection_to_chat(window, cx),
            "workbench.action.terminal.toggleTerminal" => self.toggle_terminal(window, cx),
            "workbench.action.togglePanel" => self.toggle_panel(window, cx),
            "workbench.action.terminal.new" => self.new_terminal(window, cx),
            "workbench.action.terminal.kill" => {
                self.terminal.update(cx, |t, cx| t.kill_active(window, cx))
            }
            "workbench.action.terminal.killAll" => {
                self.terminal.update(cx, |t, cx| t.kill_all(window, cx))
            }
            "workbench.action.addRootFolder" => self.add_folder(window, cx),
            "workbench.action.terminal.runSelectedText" => {
                self.run_selection_in_terminal(window, cx)
            }
            "workbench.files.action.refreshFilesExplorer" | "git.refresh" => {
                self.on_refresh(&Refresh, window, cx)
            }
            "claude-vscode.newConversation" => {
                self.show_agent(cx);
                self.agent
                    .update(cx, |a, cx| a.new_conversation(window, cx))
            }
            "claude-vscode.pastConversations" => {
                self.show_agent(cx);
                self.agent.update(cx, |a, cx| a.toggle_history(cx))
            }
            "claude-vscode.focus" => {
                self.show_agent(cx);
                self.agent.update(cx, |a, cx| a.focus_input(window, cx))
            }
            "editor.action.formatDocument" => {
                self.run_editor_step(crate::formatter::Step::Format { server: None }, window, cx)
            }
            "editor.action.organizeImports" => self.run_editor_step(
                crate::formatter::Step::OrganizeImports {
                    server: None,
                    kind: "source.organizeImports",
                },
                window,
                cx,
            ),
            "editor.action.commentLine" => self.toggle_line_comment(window, cx),
            "ferrum.installLanguageServers" => self.install_servers(cx),
            "ferrum.restartLanguageServers" => self.lsp.update(cx, |m, cx| m.restart(|_| true, cx)),
            "editor.action.referenceSearch.trigger" | "references-view.findReferences" => {
                self.peek_references(window, cx)
            }
            "editor.action.marker.next" => self.goto_problem(true, window, cx),
            "editor.action.marker.prev" => self.goto_problem(false, window, cx),
            "ferrum.importVSCodeSettings" => {
                if let Err(e) = crate::config::import_from_vscode(true) {
                    eprintln!("[config] import failed: {e:#}");
                }
                vscode_theme::apply(cx);
                let root = self.root.clone();
                self.switch_project(root, window, cx); // reload with the new settings
            }
            "toggle.diff.renderSideBySide" => {
                if let Some((view, _)) = &self.diff {
                    view.update(cx, |v, cx| v.toggle_inline(cx));
                } else {
                    let inline = !self.state.diff_inline();
                    self.state.set_diff_inline(inline);
                    self.state.save();
                }
            }
            "toggleVim" => {
                self.vim = match self.vim.take() {
                    Some(_) => {
                        // back to a plain caret
                        if let Some(f) = self.active() {
                            let e = f.editor.clone();
                            e.update(cx, |s, cx| {
                                let c = s.selected_range().start;
                                s.set_selected_range(c..c, cx)
                            });
                        }
                        None
                    }
                    None => Some(crate::vim_mode::build(
                        vscode_theme::workbench(cx).settings(),
                    )),
                };
                if let Some(e) = self.active().map(|f| f.editor.clone()) {
                    self.sync_block_cursor(&e, cx);
                }
                cx.notify();
            }
            _ => {}
        }
    }

    /// Installs every auto-installable server/formatter (npm, uv) up front.
    fn install_servers(&mut self, cx: &mut Context<Self>) {
        self.lsp.update(cx, |m, cx| {
            m.status = Some("Installing language servers…".into());
            cx.notify();
        });
        let lsp = self.lsp.downgrade();
        cx.spawn(async move |_, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let mut errors = Vec::new();
                    let mut done = std::collections::HashSet::new();
                    for spec in crate::servers::SERVERS {
                        let key = format!(
                            "{:?}",
                            match spec.install {
                                crate::servers::Install::Npm(p) => p.join(","),
                                crate::servers::Install::Uv(p) => p.to_string(),
                                crate::servers::Install::Manual(_) => continue,
                            }
                        );
                        if done.insert(key)
                            && crate::servers::which(spec.binary).is_none()
                            && let Err(e) = crate::servers::install(spec)
                        {
                            errors.push(format!("{e:#}"));
                        }
                    }
                    if crate::servers::bundled_prettier().is_none() {
                        let npm = crate::servers::Install::Npm(&["prettier"]);
                        let spec = crate::servers::ServerSpec {
                            name: "prettier",
                            binary: "prettier",
                            args: &[],
                            languages: &[],
                            root_markers: &[],
                            install: npm,
                        };
                        if let Err(e) = crate::servers::install(&spec) {
                            errors.push(format!("{e:#}"));
                        }
                    }
                    errors
                })
                .await;
            let _ = lsp.update(cx, |m, cx| {
                m.status = (!res.is_empty()).then(|| res.join("; "));
                cx.notify();
            });
        })
        .detach();
    }

    // ---------- search (⇧⌘F) ----------

    /// Open editors' text, searched instead of the files on disk.
    fn open_buffers(&self, cx: &App) -> Vec<(PathBuf, String)> {
        self.files
            .iter()
            .map(|f| (f.path.clone(), f.editor.read(cx).value().to_string()))
            .collect()
    }

    fn show_search(&mut self, replace: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.side = SideView::Search;
        self.sidebar_visible = true;
        // like VS Code: the editor's selection becomes the query
        let seed = self.active().and_then(|f| {
            let s = f.editor.read(cx);
            let r = s.selected_range();
            let text = s.value();
            (!r.is_empty() && r.end <= text.len())
                .then(|| text.get(r).unwrap_or_default().to_string())
        });
        self.search
            .update(cx, |s, cx| s.focus(seed, replace, window, cx));
        cx.notify();
    }

    fn on_search_event(&mut self, ev: &SearchEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev {
            SearchEvent::Open(path, pos, range) => {
                self.open(path, window, cx);
                self.show_source(window, cx);
                if let Some(f) = self.files.last() {
                    let editor = f.editor.clone();
                    let len = editor.read(cx).value().len();
                    let (pos, range) = (*pos, range.clone());
                    editor.update(cx, |s, cx| {
                        s.set_cursor_position(pos, window, cx);
                        if range.end <= len {
                            s.set_selected_range(range, cx);
                        }
                    });
                }
                self.explorer.update(cx, |e, cx| e.reveal(path, cx));
            }
            SearchEvent::Replace {
                files,
                re,
                replacement,
                regex,
            } => {
                for path in files {
                    self.replace_in_file(
                        path,
                        |t| crate::search_engine::replace_all(t, re, replacement, *regex),
                        window,
                        cx,
                    );
                }
                self.after_replace(cx);
            }
            SearchEvent::ReplaceOne {
                path,
                range,
                found,
                with,
            } => {
                self.replace_in_file(
                    path,
                    |t| match t.get(range.clone()) {
                        Some(cur) if cur == found => {
                            let mut t = t.to_string();
                            t.replace_range(range.clone(), with);
                            t
                        }
                        _ => t.to_string(), // file changed since the search
                    },
                    window,
                    cx,
                );
                self.after_replace(cx);
            }
        }
    }

    /// Open editors change through their buffer (undoable, autosaved);
    /// other files are rewritten on disk.
    fn replace_in_file(
        &mut self,
        path: &Path,
        f: impl Fn(&str) -> String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ix) = self.files.iter().position(|o| o.path == path) {
            let old = self.files[ix].editor.read(cx).value().to_string();
            let new = f(&old);
            if let Some(rep) = crate::formatter::diff_replacement(&old, &new) {
                // also updates the gutter, autosave and the language servers
                self.apply_replacements(path, &old, vec![rep], window, cx);
            }
        } else if let Ok(old) = std::fs::read_to_string(path) {
            let new = f(&old);
            if new != old {
                let _ = std::fs::write(path, new);
            }
        }
    }

    fn after_replace(&mut self, cx: &mut Context<Self>) {
        self.refresh_git(cx);
        self.search.update(cx, |s, cx| s.rerun(cx));
        cx.notify();
    }

    fn reveal_side(&mut self, view: SideView, cx: &mut Context<Self>) {
        self.side = view;
        self.sidebar_visible = true;
        cx.notify();
    }

    fn reopen_closed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let open: Vec<PathBuf> = self.files.iter().map(|f| f.path.clone()).collect();
        if let Some(p) = self
            .state
            .file_history(&self.root)
            .into_iter()
            .find(|p| !open.contains(p) && p.is_file())
        {
            self.open(&p, window, cx);
        }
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

    fn on_keystroke(&mut self, ev: &KeystrokeEvent, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(steps) = self.user_steps(&ev.keystroke, false, window, cx) {
            cx.stop_propagation();
            let path = self.active().map(|f| f.path.clone()).unwrap_or_default();
            self.run_steps(path, steps, window, cx);
            return;
        }
        let Some(file) = self.files.last() else {
            return;
        };
        let editor = file.editor.clone();
        if !editor.read(cx).focus_handle(cx).is_focused(window) {
            return;
        }
        let Some(vimc) = self.vim.as_mut() else {
            return;
        };
        let Some(key) = crate::vim_mode::token(&ev.keystroke) else {
            return;
        };
        if vimc.passthrough.contains(&key) {
            return;
        }
        let (text, cursor) = {
            let s = editor.read(cx);
            (
                s.value().to_string(),
                crate::vim_mode::cursor_for(s, vimc.engine.mode()),
            )
        };
        let clipboard = cx.read_from_clipboard().and_then(|c| c.text());
        let out = vimc.engine.key(
            &key,
            &vim::Ctx {
                text: &text,
                cursor,
                clipboard,
                page_lines: 30,
            },
        );
        if !out.handled {
            self.sync_block_cursor(&editor, cx); // mode may still have changed
            cx.notify();
            return;
        }
        cx.stop_propagation();
        let edited = out.effects.iter().any(|e| {
            matches!(
                e,
                vim::Effect::Replace { .. } | vim::Effect::Undo | vim::Effect::Redo
            )
        });
        let (save, close) = crate::vim_mode::apply(&editor, out.effects, window, cx);
        let ix = self.files.len() - 1;
        if edited {
            self.update_gutter(ix, cx);
            self.schedule_autosave(ix, cx);
        }
        if save {
            self.before_save(ix, false, window, cx);
            self.save_file(ix, cx);
        }
        if close {
            self.on_close(&CloseEditor, window, cx);
        }
        self.sync_block_cursor(&editor, cx);
        cx.notify();
    }

    fn render_title_bar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let active = window.is_window_active();
        div()
            .id("title-bar")
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .h(px(TITLE_BAR_H))
            .w_full()
            .bg(wb(
                cx,
                if active {
                    "titleBar.activeBackground"
                } else {
                    "titleBar.inactiveBackground"
                },
            ))
            .border_b_1()
            .border_color(wb(cx, "titleBar.border"))
            .text_size(px(13.))
            .text_color(wb(
                cx,
                if active {
                    "titleBar.activeForeground"
                } else {
                    "titleBar.inactiveForeground"
                },
            ))
            .window_control_area(WindowControlArea::Drag)
            .on_click(|ev, window, _| {
                if ev.click_count() == 2 {
                    // Linux has no titlebar_double_click: maximize like its window managers
                    if cfg!(target_os = "linux") {
                        window.zoom_window()
                    } else {
                        window.titlebar_double_click()
                    }
                }
            })
            // Linux: nothing moves the window for us (WindowControlArea is not
            // used there), so a drag that starts on the bar does.
            .when(cfg!(target_os = "linux"), |d| {
                d.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, _| this.title_drag = true),
                )
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _, _, _| this.title_drag = false),
                )
                .on_mouse_down_out(cx.listener(|this, _, _, _| this.title_drag = false))
                .on_mouse_move(cx.listener(|this, _, window, _| {
                    if this.title_drag {
                        this.title_drag = false;
                        window.start_window_move();
                    }
                }))
            })
            .relative()
            .child(self.window_title(cx))
            .child(
                div()
                    .absolute()
                    .right(px(8.))
                    .top_0()
                    .bottom_0()
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .child(self.layout_button(
                        "toggle-left",
                        if self.sidebar_visible {
                            "layout-sidebar-left"
                        } else {
                            "layout-sidebar-left-off"
                        },
                        |this, window, cx| this.toggle_sidebar(window, cx),
                        cx,
                    ))
                    .child(self.layout_button(
                        "toggle-right",
                        if self.agent_visible {
                            "layout-sidebar-right"
                        } else {
                            "layout-sidebar-right-off"
                        },
                        |this, window, cx| this.toggle_agent(window, cx),
                        cx,
                    ))
                    // Where the compositor draws no title bar (GNOME on
                    // Wayland) the window buttons are ours to provide.
                    .when(
                        matches!(window.window_decorations(), Decorations::Client { .. }),
                        |d| {
                            let controls = window.window_controls();
                            let maximize = if window.is_maximized() {
                                "chrome-restore"
                            } else {
                                "chrome-maximize"
                            };
                            d.child(div().w(px(6.)))
                                .when(controls.minimize, |d| {
                                    d.child(self.layout_button(
                                        "win-minimize",
                                        "chrome-minimize",
                                        |_, w, _| w.minimize_window(),
                                        cx,
                                    ))
                                })
                                .when(controls.maximize, |d| {
                                    d.child(self.layout_button(
                                        "win-maximize",
                                        maximize,
                                        |_, w, _| w.zoom_window(),
                                        cx,
                                    ))
                                })
                                .child(self.layout_button(
                                    "win-close",
                                    "chrome-close",
                                    |_, w, cx| w.dispatch_action(Box::new(CloseWindow), cx),
                                    cx,
                                ))
                        },
                    ),
            )
    }

    fn layout_button(
        &self,
        id: &'static str,
        icon: &'static str,
        on_click: fn(&mut Self, &mut Window, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let hover = wb(cx, "toolbar.hoverBackground");
        div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .size(px(22.))
            .rounded(px(4.))
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .child(ui::codicon_sized(
                cx,
                icon,
                16.,
                wb(cx, "titleBar.activeForeground"),
            ))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                on_click(this, window, cx);
            }))
    }

    fn toggle_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_visible = !self.sidebar_visible;
        if !self.sidebar_visible {
            self.restore_focus(window, cx);
        }
        cx.defer(crate::session::save);
        cx.notify();
    }

    fn toggle_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.agent_visible = !self.agent_visible;
        if self.agent_visible {
            self.agent.update(cx, |a, cx| a.focus_input(window, cx));
        } else {
            self.restore_focus(window, cx);
        }
        cx.defer(crate::session::save);
        cx.notify();
    }

    fn add_selection_to_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(f) = self.active() else { return };
        let path = f.path.clone();
        let (text, range) = {
            let e = f.editor.read(cx);
            (e.value().to_string(), e.selected_range())
        };
        let lines = (!range.is_empty()).then(|| selection_lines(&text, range));
        let mention = crate::agent_input::mention_text(&path, &self.root, lines);
        self.show_agent(cx);
        self.agent
            .update(cx, |a, cx| a.insert_text(format!("{mention} "), window, cx));
    }

    fn fix_diagnostic(
        &mut self,
        editor: &Entity<EditorState>,
        d: &gpui_component::highlighter::DiagnosticEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(f) = self.files.iter().find(|f| f.editor == *editor) else {
            return;
        };
        let path = f.path.clone();
        let total = f.editor.read(cx).value().lines().count().max(1);
        let (first, last) = (
            d.diagnostic.range.start.line as usize + 1,
            d.diagnostic.range.end.line as usize + 1,
        );
        let context = (first.saturating_sub(5).max(1), (last + 5).min(total));
        let mention = crate::agent_input::mention_text(&path, &self.root, Some(context));
        let line = if first == last {
            format!("line {first}")
        } else {
            format!("lines {first}-{last}")
        };
        let source = d
            .source
            .as_ref()
            .map(|s| format!(" ({s})"))
            .unwrap_or_default();
        let text = format!(
            "Fix this problem{source} at {line}: {}\n{mention}",
            d.message
        );
        self.show_agent(cx);
        self.agent.update(cx, |a, cx| a.send_text(text, window, cx));
    }

    fn folders(&self, cx: &App) -> Vec<PathBuf> {
        let mut out = vec![self.root.clone()];
        out.extend(self.linked_roots(cx));
        out
    }

    fn linked_roots(&self, cx: &App) -> Vec<PathBuf> {
        self.linked
            .iter()
            .map(|(e, _)| e.read(cx).root().to_path_buf())
            .collect()
    }

    fn set_linked(&mut self, roots: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let mut old = std::mem::take(&mut self.linked);
        for root in roots {
            if root == self.root || self.linked.iter().any(|(e, _)| e.read(cx).root() == root) {
                continue;
            }
            if let Some(i) = old.iter().position(|(e, _)| e.read(cx).root() == root) {
                self.linked.push(old.remove(i));
                continue;
            }
            let repos = discover_repos(&root, vscode_theme::workbench(cx).settings());
            let explorer = cx.new(|cx| Explorer::new(root.clone(), repos, cx).removable());
            let sub = cx.subscribe_in(
                &explorer,
                window,
                |this, _, ev: &ExplorerEvent, window, cx| this.on_explorer_event(ev, window, cx),
            );
            self.linked.push((explorer, sub));
        }
        let folders = self.folders(cx);
        let linked = self.linked_roots(cx);
        self.terminal.update(cx, |t, cx| t.set_folders(folders, cx));
        self.agent.update(cx, |a, cx| a.set_directories(linked, cx));
        cx.defer(crate::session::save);
        cx.notify();
    }

    fn add_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: true,
            prompt: Some("Add".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                let mut roots = this.linked_roots(cx);
                roots.extend(paths.into_iter().map(|p| p.canonicalize().unwrap_or(p)));
                this.set_linked(roots, window, cx);
            });
        })
        .detach();
    }

    fn toggle_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.terminal_visible {
            self.terminal_visible = false;
            self.restore_focus(window, cx);
            cx.notify();
        } else {
            self.toggle_terminal(window, cx);
        }
    }

    fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focused = self.terminal.read(cx).has_focus(window, cx);
        if self.terminal_visible && focused {
            self.terminal_visible = false;
            self.restore_focus(window, cx);
        } else {
            self.terminal_visible = true;
            self.terminal.update(cx, |t, cx| {
                t.ensure_terminal(window, cx);
                t.focus(window, cx);
            });
        }
        cx.notify();
    }

    fn run_selection_in_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.active().map(|f| f.editor.clone()) else {
            return;
        };
        let (text, range) = {
            let e = editor.read(cx);
            (e.value().to_string(), e.selected_range())
        };
        let command = if range.is_empty() {
            let starts = line_starts(&text);
            let line = starts
                .partition_point(|&s| s <= range.start)
                .saturating_sub(1);
            let end = starts.get(line + 1).copied().unwrap_or(text.len());
            text[starts[line]..end].trim_end().to_string()
        } else {
            text[range].to_string()
        };
        if command.trim().is_empty() {
            return;
        }
        self.terminal_visible = true;
        self.terminal.update(cx, |t, cx| {
            t.send_to_active(&format!("{}\r", command.trim_end()), window, cx)
        });
        editor.update(cx, |e, cx| e.focus(window, cx));
        cx.notify();
    }

    fn new_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.terminal_visible = true;
        let root = self.root.clone();
        self.terminal
            .update(cx, |t, cx| t.new_terminal(root, window, cx));
        cx.notify();
    }

    fn show_agent(&mut self, cx: &mut Context<Self>) {
        if !self.agent_visible {
            self.agent_visible = true;
            cx.defer(crate::session::save);
            cx.notify();
        }
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.scm.read(cx).count();
        let item = |id: &'static str,
                    icon: &'static str,
                    view: SideView,
                    badge: usize,
                    cx: &mut Context<Self>| {
            let active = self.side == view;
            let fg = wb(
                cx,
                if active {
                    "activityBarTop.foreground"
                } else {
                    "activityBarTop.inactiveForeground"
                },
            );
            let hover_fg = wb(cx, "activityBarTop.foreground");
            div()
                .id(id)
                .relative()
                .flex()
                .items_center()
                .justify_center()
                .w(px(32.))
                .h_full()
                .cursor_pointer()
                .text_color(fg)
                .hover(move |s| s.text_color(hover_fg))
                .when(active, |d| {
                    d.child(
                        div()
                            .absolute()
                            .bottom_0()
                            .left(px(4.))
                            .right(px(4.))
                            .h(px(1.))
                            .bg(wb(cx, "activityBarTop.activeBorder")),
                    )
                })
                .child(ui::codicon(cx, icon, fg))
                .when(badge > 0, |d| {
                    d.child(
                        div()
                            .absolute()
                            .top(px(4.))
                            .right(px(0.))
                            .px(px(3.))
                            .min_w(px(14.))
                            .h(px(14.))
                            .rounded(px(7.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(9.))
                            .bg(wb(cx, "activityBarBadge.background"))
                            .text_color(wb(cx, "activityBarBadge.foreground"))
                            .child(badge.to_string()),
                    )
                })
                .on_click(cx.listener(move |this, _, _, cx| this.show(view, cx)))
        };
        let activity = div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(35.))
            .px(px(4.))
            .child(item("act-explorer", "files", SideView::Explorer, 0, cx))
            .child(item("act-search", "search", SideView::Search, 0, cx))
            .child(item("act-scm", "source-control", SideView::Scm, count, cx));

        let body = match self.side {
            SideView::Explorer if !self.linked.is_empty() => {
                let section = |e: &Entity<Explorer>, cx: &App| {
                    let open = e.read(cx).is_open();
                    div()
                        .flex()
                        .flex_col()
                        .min_h(px(22.))
                        .when(open, |d| d.flex_1().min_h_0())
                        .when(!open, |d| d.flex_none().h(px(22.)))
                        .child(e.clone())
                };
                let mut col = div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(section(&self.explorer, cx));
                for (e, _) in &self.linked {
                    col = col.child(section(e, cx));
                }
                col.into_any_element()
            }
            SideView::Explorer => self.explorer.clone().into_any_element(),
            SideView::Search => self.search.clone().into_any_element(),
            SideView::Scm => self.scm.clone().into_any_element(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(wb(cx, "sideBar.background"))
            .text_color(wb(cx, "sideBar.foreground"))
            .border_r_1()
            .border_color(wb(cx, "sideBar.border"))
            .child(activity)
            .child(div().flex_1().min_h_0().child(body))
    }

    fn render_editor(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some((peek, _)) = &self.peek
            && let Some(f) = self.active()
        {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .bg(wb(cx, "editor.background"))
                .child(
                    div().flex_1().min_h_0().child(
                        Editor::new(&f.editor)
                            .h_full()
                            .bordered(false)
                            .appearance(false),
                    ),
                )
                .child(div().h(relative(0.42)).flex_none().child(peek.clone()))
                .into_any_element();
        }
        if let Some((view, _)) = &self.diff {
            return view.clone().into_any_element();
        }
        if let Some((i, _)) = &self.image {
            return i.clone().into_any_element();
        }
        if let Some((view, _)) = &self.doc {
            return view.clone().into_any_element();
        }
        match self.active() {
            Some(f) => {
                let body = match &f.preview {
                    Some(Preview::Markdown(v, _)) if f.previewing => v.clone().into_any_element(),
                    Some(Preview::Table(v)) if f.previewing => v.clone().into_any_element(),
                    _ => Editor::new(&f.editor)
                        .h_full()
                        .bordered(false)
                        .appearance(false)
                        .into_any_element(),
                };
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .bg(wb(cx, "editor.background"))
                    .when(has_preview(&f.path), |d| {
                        d.child(self.render_preview_bar(f, cx))
                    })
                    .child(div().flex_1().min_h_0().child(body))
                    .into_any_element()
            }
            None => self.render_watermark(cx),
        }
    }

    /// Above a Markdown or CSV file: the Edit | Preview switch.
    fn render_preview_bar(&self, f: &OpenFile, cx: &mut Context<Self>) -> impl IntoElement {
        let fg = wb(cx, "foreground");
        let secondary = wb(cx, "descriptionForeground");
        let on_bg = wb(cx, "list.activeSelectionBackground");
        let on_fg = wb(cx, "list.activeSelectionForeground");
        let previewing = f.previewing;
        let side = |id: &'static str, icon: &'static str, label: &'static str, preview: bool| {
            let on = previewing == preview;
            let color = if on { on_fg } else { secondary };
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(px(4.))
                .h(px(20.))
                .px(px(8.))
                .rounded(px(4.))
                .cursor_pointer()
                .text_color(color)
                .when(on, |d| d.bg(on_bg))
                .when(!on, |d| d.hover(move |s| s.text_color(fg)))
                .child(ui::codicon_sized(cx, icon, 14., color))
                .child(label)
        };
        let edit = side("md-edit", "edit", "Edit", false);
        let preview = side("md-preview", "open-preview", "Preview", true);
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_end()
            .h(px(30.))
            .px(px(8.))
            .text_size(px(12.))
            .border_b_1()
            .border_color(wb(cx, "editorGroup.border").opacity(0.5))
            .child(
                div()
                    .flex()
                    .gap(px(2.))
                    .p(px(1.))
                    .rounded(px(5.))
                    .bg(wb(cx, "input.background"))
                    .child(edit.on_click(cx.listener(move |this, _, window, cx| {
                        if previewing {
                            this.toggle_preview(window, cx)
                        }
                    })))
                    .child(preview.on_click(cx.listener(move |this, _, window, cx| {
                        if !previewing {
                            this.toggle_preview(window, cx)
                        }
                    }))),
            )
    }

    /// The empty editor area: VS Code's shortcut watermark.
    fn render_watermark(&self, cx: &mut Context<Self>) -> AnyElement {
        let fg = wb(cx, "editor.foreground").opacity(0.6);
        let key_bg = wb(cx, "editorWidget.background");
        let row = |label: &str, keys: &[&str]| {
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .child(
                    div()
                        .w(px(160.))
                        .flex()
                        .justify_end()
                        .child(label.to_string()),
                )
                .child(div().flex().gap(px(3.)).children(
                    ui::keycaps(&keys.concat()).into_iter().map(|k| {
                        div()
                            .px(px(5.))
                            .py(px(1.))
                            .rounded(px(3.))
                            .bg(key_bg)
                            .text_size(px(11.))
                            .child(k)
                    }),
                ))
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.))
            .bg(wb(cx, "editor.background"))
            .text_size(px(13.))
            .text_color(fg)
            .child(row("Show All Commands", &["⇧", "⌘", "P"]))
            .child(row("Go to File", &["⌘", "P"]))
            .child(row("Open Recent", &["⌘", "R"]))
            .child(row("Show Explorer", &["⇧", "⌘", "E"]))
            .child(row("Show Source Control", &["⌃", "⇧", "G"]))
            .into_any_element()
    }

    fn update_blame(&mut self, cx: &mut Context<Self>) {
        let Some(f) = self.active() else { return };
        let Some(repo) = crate::repos::repo_for(&self.repos, &f.path) else {
            return;
        };
        let path = f.path.clone();
        let text = f.editor.read(cx).value().to_string();
        let dirty = text != f.saved;
        let key = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            text.hash(&mut h);
            h.finish()
        };
        let current =
            |k: &Option<(PathBuf, u64)>| k.as_ref().is_some_and(|(p, h)| *p == path && *h == key);
        if self
            .blame
            .as_ref()
            .is_some_and(|(p, h, _)| *p == path && *h == key)
            || current(&self.blame_pending)
        {
            return;
        }
        self.blame_pending = Some((path.clone(), key));
        let root = repo.root().to_path_buf();
        let rel = path.strip_prefix(&root).unwrap_or(&path).to_path_buf();
        cx.spawn(async move |this, cx| {
            let lines = cx
                .background_executor()
                .spawn(async move {
                    let repo = git::Repo::discover(&root).ok().flatten()?;
                    repo.blame(&rel, dirty.then_some(text.as_str())).ok()
                })
                .await
                .unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                if this
                    .blame_pending
                    .as_ref()
                    .is_some_and(|(p, h)| *p == path && *h == key)
                {
                    this.blame_pending = None;
                }
                this.blame = Some((path, key, lines));
                cx.notify();
            });
        })
        .detach();
    }

    fn blame_label(&self, line: usize) -> Option<String> {
        let f = self.active()?;
        let (path, _, lines) = self.blame.as_ref()?;
        if *path != f.path || lines.is_empty() {
            return None;
        }
        Some(match lines.get(line) {
            Some(Some(b)) => {
                let summary: String = b.summary.chars().take(60).collect();
                format!("{}, {} · {}", b.author, time_ago(b.time), summary)
            }
            _ => "You, uncommitted".to_string(),
        })
    }

    fn render_status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let fg = wb(cx, "statusBar.foreground");
        let hover = wb(cx, "statusBarItem.hoverBackground");
        let item = |id: &'static str| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(px(3.))
                .h_full()
                .px(px(5.))
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
        };
        let mut left = div().flex().items_center().h_full().pl(px(5.));
        if let (Some(v), Some(_)) = (&self.vim, self.active()) {
            left = left.child(item("sb-vim").child(v.engine.status()));
        }
        // branch of the active file's repository (VS Code's "active repository")
        let active_repo = self
            .active()
            .and_then(|f| crate::repos::repo_for(&self.repos, &f.path))
            .or_else(|| crate::repos::repo_for(&self.repos, &self.root))
            .or_else(|| (self.repos.len() == 1).then(|| &self.repos[0]));
        if let Some(branch) = active_repo.and_then(|r| r.branch()) {
            let branch = if self.repos.len() > 1 {
                format!(
                    "{} ({})",
                    branch,
                    active_repo.map(|r| r.name()).unwrap_or_default()
                )
            } else {
                branch
            };
            left = left.child(
                item("sb-branch")
                    .child(ui::codicon_sized(cx, "git-branch", 14., fg))
                    .child(branch),
            );
        }
        left = left.child({
            let (e, w) = self
                .lsp
                .read(cx)
                .problem_counts()
                .values()
                .fold((0, 0), |(e, w), (pe, pw)| (e + pe, w + pw));
            item("sb-problems")
                .child(ui::codicon_sized(cx, "error", 14., fg))
                .child(e.to_string())
                .child(ui::codicon_sized(cx, "warning", 14., fg))
                .child(w.to_string())
        });
        if let Some(status) = self.lsp.read(cx).status.clone() {
            left = left.child(
                item("sb-lsp")
                    .child(ui::codicon_sized(cx, "server-process", 14., fg))
                    .child(status),
            );
        }

        let mut right = div().flex().items_center().h_full().pr(px(5.));
        if let Some(f) = self.active() {
            let state = f.editor.read(cx);
            let pos = state.cursor_position();
            let text = state.value();
            if let Some(label) = self.blame_label(pos.line as usize) {
                right = right.child(
                    item("sb-blame")
                        .max_w(px(420.))
                        .child(ui::codicon_sized(cx, "git-commit", 14., fg))
                        .child(div().min_w_0().truncate().child(label)),
                );
            }
            right = right
                .child(item("sb-pos").child(format!(
                    "Ln {}, Col {}",
                    pos.line + 1,
                    pos.character + 1
                )))
                .child(item("sb-indent").child(f.indent.label()))
                .child(item("sb-enc").child("UTF-8"))
                .child(item("sb-eol").child(if text.contains("\r\n") { "CRLF" } else { "LF" }))
                .child(item("sb-lang").child(assets(cx).language_name(&f.path)));
        }
        right = right.child(item("sb-bell").child(ui::codicon_sized(cx, "bell", 14., fg)));

        div()
            .flex()
            .flex_none()
            .justify_between()
            .items_center()
            .h(px(22.))
            .w_full()
            .text_size(px(12.))
            .bg(wb(cx, "statusBar.background"))
            .text_color(fg)
            .border_t_1()
            .border_color(wb(cx, "statusBar.border"))
            .child(left)
            .child(right)
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_window_title(&self.window_title(cx));
        self.update_blame(cx);
        // Safety net: if focus fell out of the window (a focused view was
        // dropped), bring it back so shortcuts keep working.
        if window.focused(cx).is_none() {
            cx.defer_in(window, |this, window, cx| {
                if window.focused(cx).is_none() {
                    this.restore_focus(window, cx);
                }
            });
        }
        let group_border = wb(cx, "editorGroup.border");
        let mut main = h_resizable("main");
        if self.sidebar_visible {
            main = main.child(
                resizable_panel()
                    .size(px(300.))
                    .size_range(px(170.)..px(800.))
                    .child(self.render_sidebar(cx)),
            );
        }
        let center = if self.terminal_visible {
            v_resizable("editor-terminal")
                .child(resizable_panel().child(self.render_editor(cx)))
                .child(
                    resizable_panel()
                        .size(px(280.))
                        .size_range(px(80.)..px(2000.))
                        .child(self.terminal.clone()),
                )
                .into_any_element()
        } else {
            self.render_editor(cx)
        };
        main = main.child(resizable_panel().child(center));
        if self.agent_visible {
            main = main.child(
                resizable_panel()
                    .size(px(520.))
                    .size_range(px(300.)..px(1200.))
                    .child(
                        div()
                            .size_full()
                            .border_l_1()
                            .border_color(group_border)
                            .bg(wb(cx, "editor.background"))
                            .child(self.agent.clone()),
                    ),
            );
        }

        div()
            .key_context("Workspace")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::on_save))
            .on_action(cx.listener(Self::on_close))
            .on_action(cx.listener(Self::on_refresh))
            .on_action(
                cx.listener(|this, _: &QuickOpenFile, window, cx| this.open_quick("", window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &GoToSymbol, window, cx| this.open_quick("@", window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &CommandPalette, window, cx| {
                    this.open_quick(">", window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &GoToLine, window, cx| this.open_quick(":", window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &OpenRecent, window, cx| {
                    this.open_recent_folders(window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &ToggleMarkdownPreview, window, cx| {
                this.toggle_preview(window, cx)
            }))
            .on_action(cx.listener(|this, _: &ReopenClosedEditor, window, cx| {
                this.reopen_closed(window, cx)
            }))
            .on_action(cx.listener(|this, _: &FormatDocument, window, cx| {
                this.run_command("editor.action.formatDocument", window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &NextProblem, window, cx| {
                    this.goto_problem(true, window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &PeekReferences, window, cx| {
                    this.peek_references(window, cx)
                }),
            )
            .on_action(cx.listener(|_, _: &NewWindow, _, cx| pick_folder(true, None, cx)))
            .on_action(cx.listener(Self::on_close_window))
            .on_action(
                cx.listener(|this, _: &SelectTheme, window, cx| this.open_theme_picker(window, cx)),
            )
            .on_action(cx.listener(|_, _: &OpenFolder, _, cx| {
                pick_folder(false, Some(cx.entity().downgrade()), cx)
            }))
            .on_action(
                cx.listener(|this, _: &PrevProblem, window, cx| {
                    this.goto_problem(false, window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &OrganizeImports, window, cx| {
                this.run_command("editor.action.organizeImports", window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &ToggleSidebar, window, cx| this.toggle_sidebar(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ToggleAgentPanel, window, cx| this.toggle_agent(window, cx)),
            )
            .on_action(cx.listener(|this, _: &CopyPath, _, cx| {
                if let Some(p) = this.active_path(cx) {
                    cx.write_to_clipboard(ClipboardItem::new_string(p.display().to_string()));
                }
            }))
            .on_action(cx.listener(|this, _: &CopyRelativePath, _, cx| {
                if let Some(p) = this.active_path(cx) {
                    let rel = p
                        .strip_prefix(&this.root)
                        .unwrap_or(&p)
                        .display()
                        .to_string();
                    cx.write_to_clipboard(ClipboardItem::new_string(rel));
                }
            }))
            .on_action(cx.listener(|this, _: &RevealInFinder, _, cx| {
                if let Some(p) = this.active_path(cx) {
                    files::reveal_in_os(&p);
                }
            }))
            .on_action(cx.listener(|this, _: &OpenInDefaultApp, _, cx| {
                if let Some(p) = this.active_path(cx) {
                    files::open_default(&p);
                }
            }))
            .on_action(cx.listener(|this, _: &AddSelectionToChat, window, cx| {
                this.add_selection_to_chat(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &ToggleTerminal, window, cx| {
                    this.toggle_terminal(window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &TogglePanel, window, cx| this.toggle_panel(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &NewTerminal, window, cx| this.new_terminal(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &AddFolderToWorkspace, window, cx| {
                    this.add_folder(window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &ShowExplorer, _, cx| {
                this.side = SideView::Explorer;
                this.sidebar_visible = true;
                cx.notify();
            }))
            .on_action(
                cx.listener(|this, _: &ShowSearch, window, cx| this.show_search(false, window, cx)),
            )
            .on_action(cx.listener(|this, _: &ReplaceInFiles, window, cx| {
                this.show_search(true, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleLineComment, window, cx| {
                this.toggle_line_comment(window, cx)
            }))
            .on_action(cx.listener(|this, _: &ShowScm, _, cx| {
                this.side = SideView::Scm;
                this.sidebar_visible = true;
                cx.notify();
            }))
            .size_full()
            .flex()
            .flex_col()
            .bg(wb(cx, "editor.background"))
            .text_color(wb(cx, "foreground"))
            .font_family(".SystemUIFont")
            .child(self.render_title_bar(window, cx))
            .child(div().flex_1().min_h_0().child(main))
            .child(self.render_status_bar(cx))
            .relative()
            .when_some(self.quick.as_ref().map(|q| q.0.clone()), |d, quick| {
                // VS Code's quick input: centered under the title bar
                d.child(
                    div()
                        .absolute()
                        .top(px(TITLE_BAR_H + 4.))
                        .left_0()
                        .right_0()
                        .flex()
                        .justify_center()
                        .child(quick),
                )
            })
    }
}

/// Byte offset of the start of each line.
fn time_ago(secs: i64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let d = (now - secs).max(0);
    let (n, unit) = match d {
        0..60 => return "just now".into(),
        60..3600 => (d / 60, "minute"),
        3600..86400 => (d / 3600, "hour"),
        86400..2_592_000 => (d / 86400, "day"),
        2_592_000..31_536_000 => (d / 2_592_000, "month"),
        _ => (d / 31_536_000, "year"),
    };
    format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" })
}

fn selection_lines(text: &str, range: std::ops::Range<usize>) -> (usize, usize) {
    let starts = line_starts(text);
    let line_of = |off: usize| starts.partition_point(|&s| s <= off);
    let first = line_of(range.start);
    let end = if range.end > range.start && starts.contains(&range.end) {
        range.end - 1
    } else {
        range.end
    };
    (first, line_of(end).max(first))
}

fn line_starts(text: &str) -> Vec<usize> {
    std::iter::once(0)
        .chain(text.match_indices('\n').map(|(i, _)| i + 1))
        .collect()
}

/// VS Code's repository detection settings: git.autoRepositoryDetection,
/// git.repositoryScanMaxDepth (default 1), git.repositoryScanIgnoredFolders.
fn discover_repos(root: &Path, settings: &serde_json::Value) -> Vec<Rc<git::Repo>> {
    let auto = settings.get("git.autoRepositoryDetection");
    let scan = !matches!(
        auto,
        Some(serde_json::Value::Bool(false)) | Some(serde_json::Value::String(_))
    ) || auto.and_then(|v| v.as_str()) == Some("subFolders");
    let depth = if scan {
        settings
            .get("git.repositoryScanMaxDepth")
            .and_then(|v| v.as_i64())
            .map_or(1, |d| if d < 0 { 8 } else { d as usize })
    } else {
        0
    };
    let ignored: Vec<String> = settings
        .get("git.repositoryScanIgnoredFolders")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_else(|| vec!["node_modules".into()]);
    git::Repo::discover_all(root, depth, &ignored)
        .into_iter()
        .map(Rc::new)
        .collect()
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

#[cfg(test)]
mod selection_tests {
    #[test]
    fn selection_lines() {
        let t = "a\nbb\nccc\n";
        assert_eq!(super::selection_lines(t, 2..4), (2, 2));
        assert_eq!(super::selection_lines(t, 0..5), (1, 2));
        assert_eq!(super::selection_lines(t, 2..9), (2, 3));
    }
}
