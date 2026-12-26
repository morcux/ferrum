//! Claude panel styled after the Claude Code VS Code extension: timeline with
//! status dots, markdown replies, tool rows, permission cards, rounded input
//! with mode pill and send button, and a past-conversations list.

mod completion;
mod events;
mod history;
mod input;
mod items;
mod mcp_menu;
mod process;
mod questions;

use std::path::PathBuf;
use std::sync::Arc;

use agent::schema::{
    AvailableCommand, CompactionStatus, ContentBlock, NoticeSeverity, PermissionOptionId,
    SessionConfigId, SessionConfigKind, SessionConfigOption, SessionConfigOptionCategory,
    SessionConfigOptionValue, SessionId, SessionInfo, SessionMode, SessionModeId, SessionUpdate,
    ToolCallContent, ToolCallId, ToolCallStatus, ToolKind,
};
use agent::{AgentCommand, AgentEvent, TaskEvent};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::{
    ActiveTheme as _,
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    text::{TextView, TextViewStyle},
};
use tokio::sync::{mpsc, oneshot};

use crate::agent_input::{self as ai, Attachment, TokenKind};
use crate::ui::{self, wb};

use completion::Completion;
use input::input_border;
use items::markdown_style;
use process::agent_command;

// Claude extension palette
const CLAUDE_ORANGE: u32 = 0xd97757;
const CLAY_BUTTON: u32 = 0xc6613f;
const IVORY: u32 = 0xfaf9f5;
const DOT_SUCCESS: u32 = 0x74c991;
const DOT_FAILURE: u32 = 0xc74e39;
const DOT_WARNING: u32 = 0xe1c08d;

pub enum PanelEvent {
    /// Files the agent changed on disk; editor should reload them.
    FilesChanged(Vec<PathBuf>),
    /// "+" pressed: start a new conversation (in a new tab when this one has
    /// a conversation going).
    NewConversation,
    /// Open a past conversation while this tab is busy: use another tab.
    OpenElsewhere(String, Option<String>),
    /// Title / busy state changed (tab strip).
    Changed,
}

struct SubTool {
    id: ToolCallId,
    kind: ToolKind,
    title: String,
    status: ToolCallStatus,
}

/// A Task/Agent tool call: a subagent Claude started.
struct Subagent {
    /// `subagent_type` (general-purpose, Explore, ...)
    kind: Option<String>,
}

struct DiffBlock {
    path: String,
    old: String,
    new: String,
}

enum Item {
    User(String),
    Agent(String),
    Thought {
        text: String,
        open: bool,
    },
    Tool {
        id: ToolCallId,
        kind: ToolKind,
        title: String,
        status: ToolCallStatus,
        output: String,
        diffs: Vec<DiffBlock>,
        open: bool,
        /// a subagent's (Task/Agent) own tool calls, nested under it
        children: Vec<SubTool>,
        /// set when this call is a subagent (Task/Agent)
        agent: Option<Subagent>,
    },
    /// Claude asks the user (AskUserQuestion): pick options / type an answer.
    Question {
        message: String,
        fields: Vec<ai::FormField>,
        picks: Vec<Vec<usize>>,
        /// "Other" / text boxes, per field
        texts: Vec<Option<Entity<InputState>>>,
        reply: Option<oneshot::Sender<serde_json::Value>>,
        answered: Option<String>,
    },
    Notice {
        severity: NoticeSeverity,
        title: String,
        description: Option<String>,
    },
    /// "Compacting conversation…" (auto-compaction or /compact)
    Compaction {
        id: String,
        status: CompactionStatus,
        summary: String,
        error: Option<String>,
        open: bool,
    },
    Permission {
        title: String,
        diffs: Vec<DiffBlock>,
        options: Vec<(PermissionOptionId, String)>,
        reply: Option<oneshot::Sender<Option<PermissionOptionId>>>,
        answered: Option<String>,
    },
    /// An MCP server's sign-in page (OAuth), asked after a reconnect.
    SignIn {
        message: String,
        url: String,
        reply: Option<oneshot::Sender<serde_json::Value>>,
        answered: Option<String>,
    },
    Error(String),
}

impl From<crate::transcript::HistItem> for Item {
    fn from(h: crate::transcript::HistItem) -> Self {
        use crate::transcript::HistItem as H;
        match h {
            H::User(t) => Item::User(t),
            H::Agent(t) => Item::Agent(t),
            H::Thought(t) => Item::Thought {
                text: t,
                open: false,
            },
            H::Tool {
                id,
                title,
                output,
                failed,
                done,
                diff,
            } => Item::Tool {
                id: id.into(),
                kind: ToolKind::Other,
                title,
                status: if failed {
                    ToolCallStatus::Failed
                } else if done {
                    ToolCallStatus::Completed
                } else {
                    ToolCallStatus::Pending
                },
                output,
                diffs: diff
                    .map(|(path, old, new)| DiffBlock { path, old, new })
                    .into_iter()
                    .collect(),
                open: false,
                children: Vec::new(),
                agent: None,
            },
        }
    }
}

/// How often the signed-in account is compared with the agent's.
const ACCOUNT_POLL: std::time::Duration = std::time::Duration::from_secs(3);

impl Item {
    fn on_timeline(&self) -> bool {
        matches!(
            self,
            Item::Agent(_)
                | Item::Thought { .. }
                | Item::Tool { .. }
                | Item::Error(_)
                | Item::Notice { .. }
                | Item::Compaction { .. }
        )
    }
}

pub struct AgentPanel {
    cwd: PathBuf,
    dirs: Vec<PathBuf>,
    input: Entity<TextareaState>,
    items: Vec<Item>,
    commands: Option<mpsc::UnboundedSender<AgentCommand>>,
    status: SharedString,
    busy: bool,
    /// When the current run of work started (for the "Thinking… 12s" row).
    busy_since: Option<std::time::Instant>,
    /// Subagents and background commands, running or just finished.
    tasks: crate::agent_tasks::Tasks,
    /// Tool calls asked to go on in the background; `false`: refused.
    backgrounding: std::collections::HashMap<String, bool>,
    /// Re-renders every second while something runs (elapsed time).
    ticker: Option<Task<()>>,
    show_history: bool,
    session: Option<SessionId>,
    title: Option<String>,
    sessions: Vec<SessionInfo>,
    sessions_loading: bool,
    /// The search box above the past conversations.
    history_query: Entity<InputState>,
    /// Conversations whose text has the query: id -> the text around it.
    history_hits: std::collections::HashMap<String, String>,
    /// Transcripts are still being read for the query.
    history_searching: bool,
    _history_search: Option<Task<()>>,
    /// The history was opened / closed: move the focus on the next render.
    history_focus: bool,
    modes: Vec<SessionMode>,
    mode: Option<SessionModeId>,
    /// Virtualized chat list: only visible messages are laid out.
    list: ListState,
    /// First item whose rendering changed since the last sync.
    dirty_from: Option<usize>,
    /// History already shown from the transcript: drop the agent's replay.
    replaying: bool,
    /// Conversation restored from the window session, until Claude confirms.
    resuming: Option<(String, Option<String>)>,
    /// Session options other than the mode: model, effort, fast mode, ...
    config: Vec<SessionConfigOption>,
    /// Option whose dropdown is open.
    open_menu: Option<SessionConfigId>,
    /// The ⚙ list above the input: mode, model, effort, ... and MCP.
    settings_open: bool,
    /// The list of subagents and background tasks above the input is open.
    agents_open: bool,
    slash_commands: Vec<AvailableCommand>,
    completion: Option<Completion>,
    /// The MCP servers list above the input is open.
    mcp_open: bool,
    /// Servers as of the last `/mcp` answer.
    mcp: Option<crate::mcp::Status>,
    /// The `/mcp` command in flight, as shown ("Disabling demo…").
    mcp_running: Option<SharedString>,
    mcp_error: Option<SharedString>,
    /// Servers seen connected since the agent started.
    mcp_were_connected: std::collections::HashSet<String>,
    /// Servers still to reconnect, one `/mcp` command each.
    mcp_queue: std::collections::VecDeque<String>,
    /// Re-reads left while servers still connect.
    mcp_polls: u8,
    /// The last action's result, kept over a follow-up re-read.
    mcp_kept: Option<Vec<String>>,
    /// Images pasted / dropped into the input.
    attachments: Vec<Attachment>,
    /// Prompt turns in flight (a message sent mid-turn may start another).
    turns: usize,
    /// Workspace files for `@` mentions (built on first use).
    file_index: Option<Arc<Vec<String>>>,
    indexing: bool,
    /// context window: (used, size) tokens
    usage: Option<(u64, u64)>,
    /// the panel's window: is it frontmost (notifications), text boxes
    window: AnyWindowHandle,
    /// The claude.ai account (id) the agent process started under.
    account: Option<String>,
    /// The account another one was last seen: the agent restarts for it
    /// once it is seen twice in a row and nothing is running.
    account_next: Option<(String, String)>,
    account_settled: bool,
    /// Counts agent processes: events of a replaced one are dropped.
    agent_gen: u64,
    _account_watch: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<PanelEvent> for AgentPanel {}

impl AgentPanel {
    pub fn new(cwd: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // Enter sends, shift+Enter adds a line (like the extension)
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 12)
                .submit_on_enter(true)
                .placeholder("Ask Claude to edit, explain or build…  (@ files, / commands)")
        });
        let sub = cx.subscribe_in(
            &input,
            window,
            |this, _, ev: &InputEvent, window, cx| match ev {
                // shift+Enter already inserted a new line; only a plain Enter sends
                InputEvent::PressEnter { shift: false, .. } => this.submit(window, cx),
                InputEvent::Change => this.update_completion(cx),
                _ => {}
            },
        );
        let history_query =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search conversations"));
        let history_sub = cx.subscribe_in(
            &history_query,
            window,
            |this, _, ev: &InputEvent, _, cx| match ev {
                InputEvent::Change => this.search_history(cx),
                InputEvent::PressEnter { .. } => {
                    let q = this.history_needle(cx);
                    if let Some(info) = this.history_matches(&q).first().map(|(s, _)| (*s).clone())
                    {
                        this.load(&info, cx);
                    }
                }
                _ => {}
            },
        );
        // completion navigation, image paste and shift+tab must run before
        // the input's own key bindings
        let weak = cx.entity().downgrade();
        let keys = cx.intercept_keystrokes(move |ev, window, cx| {
            if let Some(panel) = weak.upgrade() {
                panel.update(cx, |this, cx| this.on_keystroke(ev, window, cx));
            }
        });
        let mut this = Self {
            cwd,
            dirs: Vec::new(),
            input,
            items: Vec::new(),
            commands: None,
            status: SharedString::default(),
            busy: false,
            busy_since: None,
            tasks: Default::default(),
            backgrounding: Default::default(),
            ticker: None,
            show_history: false,
            session: None,
            title: None,
            sessions: Vec::new(),
            sessions_loading: false,
            history_query,
            history_hits: Default::default(),
            history_searching: false,
            _history_search: None,
            history_focus: false,
            modes: Vec::new(),
            mode: None,
            list: {
                let l = ListState::new(0, ListAlignment::Top, px(600.));
                l.set_follow_mode(FollowMode::Tail);
                l
            },
            dirty_from: None,
            replaying: false,
            resuming: None,
            config: Vec::new(),
            open_menu: None,
            settings_open: false,
            agents_open: false,
            slash_commands: Vec::new(),
            completion: None,
            mcp_open: false,
            mcp: None,
            mcp_running: None,
            mcp_error: None,
            mcp_were_connected: Default::default(),
            mcp_queue: Default::default(),
            mcp_polls: 0,
            mcp_kept: None,
            attachments: Vec::new(),
            turns: 0,
            file_index: None,
            indexing: false,
            usage: None,
            window: window.window_handle(),
            account: None,
            account_next: None,
            account_settled: false,
            agent_gen: 0,
            _account_watch: None,
            _subs: vec![sub, history_sub, keys],
        };
        this._account_watch = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(ACCOUNT_POLL).await;
                let seen = cx
                    .background_executor()
                    .spawn(async { crate::account::current() })
                    .await;
                if this
                    .update(cx, |this, cx| this.on_account(seen, cx))
                    .is_err()
                {
                    break;
                }
            }
        }));
        // Warm up: start the agent now so the first prompt / history load
        // doesn't wait for Claude to boot.
        this.start(cx);
        // Open a session right away (unless the window session resumes one)
        // so slash commands and the model list are there before the first prompt.
        let weak = cx.entity().downgrade();
        cx.defer(move |cx| {
            let _ = weak.update(cx, |this, cx| {
                if this.session.is_none() && this.resuming.is_none() {
                    this.send(AgentCommand::NewSession, cx);
                }
            });
        });
        this
    }

    /// Marks item `ix` (and everything after it) for re-layout.
    fn mark(&mut self, ix: usize) {
        self.dirty_from = Some(self.dirty_from.map_or(ix, |d| d.min(ix)));
    }

    /// Tells the virtual list which items changed.
    fn sync_list(&mut self) {
        let len = self.items.len();
        let shown = self.list.item_count();
        if len < shown {
            self.list.reset(len);
        } else {
            // Re-measure changed items in place: `splice` would move the
            // scroll position to the top of a changed item (clicking an option
            // in a tall question card jumped back to its first question).
            if let Some(from) = self.dirty_from
                && from < shown
            {
                self.list.remeasure_items(from..shown);
            }
            if len > shown {
                self.list.splice(shown..shown, len - shown);
            }
        }
        self.dirty_from = None;
    }

    fn clear_items(&mut self) {
        self.items.clear();
        self.list.reset(0);
        self.dirty_from = None;
    }

    fn send(&mut self, cmd: AgentCommand, cx: &mut Context<Self>) {
        if self.commands.is_none() {
            self.start(cx);
        }
        if let Some(tx) = &self.commands {
            let _ = tx.send(cmd);
        }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().trim().to_string();
        if text.is_empty() && self.attachments.is_empty() {
            return;
        }
        // `/mcp` opens the servers list instead of printing it into the chat
        if text == "/mcp" && self.attachments.is_empty() {
            self.completion = None;
            self.input.update(cx, |s, cx| s.set_value("", window, cx));
            if !self.mcp_open {
                self.toggle_mcp(cx);
            }
            return;
        }
        let blocks = ai::prompt_blocks(&text, &self.cwd, &self.attachments);
        let mut shown = text.clone();
        for a in self.attachments.drain(..) {
            if !shown.is_empty() {
                shown.push('\n');
            }
            shown.push_str(&format!("[image: {}]", a.name));
        }
        self.completion = None;
        self.close_menus();
        self.tasks.forget_ended();
        self.input.update(cx, |s, cx| s.set_value("", window, cx));
        self.show_history = false;
        if self.title.is_none() {
            self.title = Some(shown.chars().take(60).collect());
        }
        // Claude is working: inject the message into the running turn
        // (Claude Code's steering) instead of making the user wait.
        let cmd = if self.busy {
            AgentCommand::Steer(blocks)
        } else {
            AgentCommand::Prompt(blocks)
        };
        self.send(cmd, cx);
        self.mark(self.items.len().saturating_sub(1));
        self.items.push(Item::User(shown));
        self.busy = true;
        self.status = "Thinking…".into();
        cx.emit(PanelEvent::Changed);
        self.sync_list();
        self.list.scroll_to_end();
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        self.send(AgentCommand::Cancel, cx);
        cx.notify();
    }

    pub fn focus_input(&self, window: &mut Window, cx: &mut App) {
        self.input.update(cx, |s, cx| s.focus(window, cx));
    }

    pub fn tab_title(&self) -> String {
        self.title
            .clone()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| "New conversation".into())
    }

    pub fn is_busy(&self) -> bool {
        self.busy || self.tasks.agents_running() || self.background_turn().is_some()
    }

    /// No conversation yet (a fresh tab).
    pub fn is_empty(&self) -> bool {
        self.items.is_empty() && self.resuming.is_none() && !self.busy
    }

    /// The open conversation (id, title), for window session restore.
    pub fn current_session(&self) -> Option<(String, Option<String>)> {
        // an empty session (opened eagerly) is not a conversation yet
        if self.items.is_empty() && self.resuming.is_none() {
            return None;
        }
        // a conversation being resumed counts before Claude confirms it
        self.session
            .as_ref()
            .map(|id| (id.to_string(), self.title.clone()))
            .or_else(|| self.resuming.clone())
    }

    /// The settings list, or one of the lists it leads to, is open.
    fn settings_shown(&self) -> bool {
        self.settings_open || self.open_menu.is_some() || self.mcp_open
    }

    fn close_menus(&mut self) {
        self.open_menu = None;
        self.settings_open = false;
        self.mcp_open = false;
        self.agents_open = false;
    }

    fn clear_tasks(&mut self) {
        self.tasks.clear();
        self.backgrounding.clear();
        self.agents_open = false;
    }

    /// Like shift+tab in the extension: cycle through the session's modes.
    fn cycle_mode(&mut self, cx: &mut Context<Self>) {
        if self.modes.is_empty() {
            return;
        }
        let ix = self
            .mode
            .as_ref()
            .and_then(|m| self.modes.iter().position(|x| &x.id == m));
        let next = self.modes[ix.map_or(0, |i| (i + 1) % self.modes.len())]
            .id
            .clone();
        self.mode = Some(next.clone());
        self.send(AgentCommand::SetMode(next), cx);
        cx.notify();
    }

    fn toggle_open(&mut self, ix: usize, cx: &mut Context<Self>) {
        match self.items.get_mut(ix) {
            Some(Item::Tool { open, .. })
            | Some(Item::Thought { open, .. })
            | Some(Item::Compaction { open, .. }) => *open = !*open,
            _ => {}
        }
        self.mark(ix);
        self.sync_list();
        cx.notify();
    }

    fn on_keystroke(&mut self, ev: &KeystrokeEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Escape in the history search: clear the query, then close the list
        if self.show_history
            && ev.keystroke.key == "escape"
            && self
                .history_query
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        {
            if self.history_query.read(cx).value().is_empty() {
                self.toggle_history(cx);
            } else {
                self.history_query
                    .update(cx, |s, cx| s.set_value("", window, cx));
            }
            cx.stop_propagation();
            return;
        }
        if !self.input.read(cx).focus_handle(cx).is_focused(window) {
            return;
        }
        let k = &ev.keystroke;
        let m = &k.modifiers;
        let plain = !m.platform && !m.control && !m.alt && !m.shift;
        if self.completion.as_ref().is_some_and(|c| !c.rows.is_empty()) {
            match k.key.as_str() {
                "up" if plain => self.move_completion(-1, cx),
                "down" if plain => self.move_completion(1, cx),
                "enter" | "tab" if plain => self.accept_completion(window, cx),
                "escape" => {
                    self.completion = None;
                    cx.notify();
                }
                _ => return,
            }
            cx.stop_propagation();
            return;
        }
        if k.key == "escape" && (self.settings_shown() || self.agents_open) {
            self.close_menus();
            cx.notify();
            cx.stop_propagation();
            return;
        }
        // shift+tab cycles the permission mode, like the extension
        if k.key == "tab" && m.shift && !m.platform && !m.control && !m.alt {
            self.cycle_mode(cx);
            cx.stop_propagation();
            return;
        }
        // ⌘V with an image (screenshot) or files copied in Finder
        if k.key == "v" && ui::secondary(m) && !m.shift && !m.alt {
            let Some(item) = cx.read_from_clipboard() else {
                return;
            };
            let mut images = Vec::new();
            let mut paths = Vec::new();
            for e in item.entries() {
                match e {
                    ClipboardEntry::Image(i) => images.push(i.clone()),
                    ClipboardEntry::ExternalPaths(p) => paths.extend(p.paths().iter().cloned()),
                    _ => {}
                }
            }
            if images.is_empty() && paths.is_empty() {
                return;
            }
            for i in images {
                self.attachments.push(Attachment {
                    image: Arc::new(i),
                    name: "Pasted image".into(),
                });
            }
            self.add_paths(paths, window, cx);
            cx.stop_propagation();
            cx.notify();
        }
    }

    /// Dropped / pasted files: images are attached, other files and folders
    /// are mentioned as `@path` (relative to the project when inside it).
    fn add_paths(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let mut mentions = String::new();
        for p in paths {
            if let Some(a) = ai::image_from_path(&p) {
                self.attachments.push(a);
                continue;
            }
            let rel = p
                .strip_prefix(&self.cwd)
                .unwrap_or(&p)
                .display()
                .to_string();
            mentions.push_str(&format!("@{rel} "));
        }
        if !mentions.is_empty() {
            self.insert_text(mentions, window, cx);
        }
        self.input.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    pub fn insert_text(&mut self, mut text: String, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.input.read(cx).value().to_string();
        let cursor = self.input.read(cx).cursor();
        if cursor > 0 && !value[..cursor].ends_with(char::is_whitespace) {
            text.insert(0, ' ');
        }
        self.input.update(cx, |s, cx| {
            s.insert(text, window, cx);
            s.focus(window, cx);
        });
        cx.notify();
    }

    pub fn set_directories(&mut self, dirs: Vec<PathBuf>) {
        if dirs == self.dirs {
            return;
        }
        self.dirs = dirs.clone();
        if let Some(tx) = &self.commands {
            let _ = tx.send(AgentCommand::SetDirectories(dirs));
        }
    }

    pub fn send_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.input.read(cx).value().trim().is_empty() {
            self.input.update(cx, |s, cx| s.set_value(text, window, cx));
            self.submit(window, cx);
        } else {
            self.insert_text(text, window, cx);
        }
    }

    /// Picks a value for a session option (model, effort, ...); remembered
    /// for later sessions like the extension's model picker.
    fn set_config(
        &mut self,
        id: SessionConfigId,
        value: SessionConfigOptionValue,
        cx: &mut Context<Self>,
    ) {
        // show the choice right away; the agent confirms with the new options
        if let Some(opt) = self.config.iter_mut().find(|o| o.id == id) {
            match (&mut opt.kind, &value) {
                (SessionConfigKind::Select(sel), SessionConfigOptionValue::ValueId { value }) => {
                    sel.current_value = value.clone();
                }
                (SessionConfigKind::Boolean(b), SessionConfigOptionValue::Boolean { value }) => {
                    b.current_value = *value
                }
                _ => {}
            }
        }
        ai::save_pref(&id, &value);
        self.open_menu = None;
        self.send(AgentCommand::SetConfig(id, value), cx);
        cx.notify();
    }
}

impl Render for AgentPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.track_busy(cx);
        if std::mem::take(&mut self.history_focus) {
            if self.show_history {
                self.history_query.update(cx, |s, cx| {
                    s.set_value("", window, cx);
                    s.focus(window, cx);
                });
            } else {
                self.focus_input(window, cx);
            }
        }
        let fg = wb(cx, "foreground");
        let secondary = wb(cx, "descriptionForeground");
        let hover = wb(cx, "list.hoverBackground");
        let title = self
            .title
            .clone()
            .unwrap_or_else(|| "New conversation".into());
        let icon_btn = |id: &'static str, icon: &'static str, cx: &mut Context<Self>| {
            div()
                .id(id)
                .flex()
                .items_center()
                .justify_center()
                .size(px(24.))
                .rounded(px(4.))
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .child(ui::codicon(cx, icon, fg))
        };
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .h(px(35.))
            .px(px(8.))
            .child(
                div()
                    .id("session-title")
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .min_w_0()
                    .h(px(24.))
                    .px(px(6.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .child(div().min_w_0().truncate().child(title))
                    .child(ui::codicon(cx, "chevron-down", secondary))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_history(cx))),
            )
            .child(div().flex_1())
            .child(
                icon_btn("new-chat", "add", cx)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(PanelEvent::NewConversation))),
            );

        let body = if self.show_history {
            self.render_history(cx)
        } else if self.items.is_empty() {
            self.render_empty(cx)
        } else {
            list(
                self.list.clone(),
                cx.processor(|this, ix: usize, _window, cx| match this.items.get(ix) {
                    Some(item) => div()
                        .w_full()
                        .px(px(16.))
                        .child(this.render_item(ix, item, cx))
                        .into_any_element(),
                    None => div().into_any_element(),
                }),
            )
            .size_full()
            .into_any_element()
        };

        let drop_bg = wb(cx, "list.dropBackground");
        div()
            .id("agent-panel")
            .size_full()
            .flex()
            .flex_col()
            .text_size(px(13.))
            .text_color(fg)
            // drop files/images from Finder or the explorer to attach them
            .drag_over::<ExternalPaths>(move |s, _, _, _| s.bg(drop_bg))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.add_paths(paths.paths().to_vec(), window, cx)
            }))
            .drag_over::<crate::explorer::DraggedPaths>(move |s, _, _, _| s.bg(drop_bg))
            .on_drop(
                cx.listener(|this, d: &crate::explorer::DraggedPaths, window, cx| {
                    this.add_paths(d.paths.clone(), window, cx)
                }),
            )
            .child(header)
            .child(div().flex_1().min_h_0().child(body))
            .children(self.render_working(cx))
            .child(div().w_full().child(self.render_input(window, cx)))
    }
}
