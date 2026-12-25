//! Claude panel styled after the Claude Code VS Code extension: timeline with
//! status dots, markdown replies, tool rows, permission cards, rounded input
//! with mode pill and send button, and a past-conversations list.

use std::path::PathBuf;
use std::sync::Arc;

use agent::schema::{
    AvailableCommand, CompactionStatus, ContentBlock, NoticeSeverity, PermissionOptionId,
    SessionConfigId, SessionConfigKind, SessionConfigOption, SessionConfigOptionCategory,
    SessionConfigOptionValue, SessionId, SessionInfo, SessionMode, SessionModeId, SessionUpdate,
    ToolCallContent, ToolCallId, ToolCallStatus, ToolKind,
};
use agent::{AgentCommand, AgentEvent};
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

/// The ACP adapter for Claude Code (formerly `@zed-industries/claude-agent-acp`,
/// which is deprecated and stuck on an old SDK / default model).
const AGENT_PKG: &str = "@agentclientprotocol/claude-agent-acp";

const AGENT_BIN: &str = "node_modules/.bin/claude-agent-acp";

/// Adapter installs live in `<servers>/agent/<version>/`; `agent/current` is a
/// symlink to the one in use.
fn agent_root() -> PathBuf {
    crate::servers::install_dir().join("agent")
}

/// Installs the latest adapter next to the one in use and then switches the
/// `current` symlink with a rename. An install is never modified in place:
/// agents load their modules lazily, so rewriting the package under a
/// starting agent kills it ("Incoming transport closed" on `initialize`).
/// node resolves the symlink at startup, so running agents keep their version.
fn update_agent(npm: &std::path::Path) -> Option<()> {
    use std::process::{Command, Stdio};
    let root = agent_root();
    std::fs::create_dir_all(&root).ok()?;
    let out = Command::new(npm)
        .args(["view", &format!("{AGENT_PKG}@latest"), "version"])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let version = String::from_utf8(out.stdout).ok()?.trim().to_string();
    let valid = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+');
    if !out.status.success()
        || version.is_empty()
        || version.starts_with('.')
        || !version.chars().all(valid)
    {
        return None;
    }

    let dir = root.join(&version);
    if !dir.join(AGENT_BIN).is_file() {
        let tmp = root.join(format!(".{version}.{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).ok()?;
        let installed = Command::new(npm)
            .args(["install", "--no-fund", "--no-audit", "--prefix"])
            .arg(&tmp)
            .arg(format!("{AGENT_PKG}@{version}"))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        let _ = std::fs::remove_dir_all(&dir); // a broken leftover, if any
        if !installed || !tmp.join(AGENT_BIN).is_file() || std::fs::rename(&tmp, &dir).is_err() {
            let _ = std::fs::remove_dir_all(&tmp);
            return None;
        }
    }

    let link = root.join("current");
    let previous = std::fs::read_link(&link).ok();
    if previous.as_deref() != Some(std::path::Path::new(&version)) {
        let tmp = root.join(format!(".current.{}", std::process::id()));
        let _ = std::fs::remove_file(&tmp);
        std::os::unix::fs::symlink(&version, &tmp).ok()?;
        std::fs::rename(&tmp, &link).ok()?;
    }

    // Keep the previous version too: agents started before the switch still
    // load modules from it.
    let previous = previous.and_then(|p| p.file_name().map(|n| n.to_os_string()));
    for entry in std::fs::read_dir(&root).ok()?.flatten() {
        let name = entry.file_name();
        let keep =
            name == "current" || name == version.as_str() || Some(&name) == previous.as_ref();
        if !keep && !name.to_string_lossy().starts_with('.') {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
    Some(())
}

/// The adapter installed in ferrum's own dir (started directly: no npx/registry
/// round-trip), else npx. Every app run checks for a new version in the
/// background, so the next start picks it up like the VS Code extension does.
fn agent_command() -> String {
    static UPDATE: std::sync::Once = std::sync::Once::new();
    UPDATE.call_once(|| {
        std::thread::spawn(|| {
            if let Some(npm) = crate::servers::which("npm") {
                update_agent(&npm);
            }
        });
    });
    // the shared servers dir is where older ferrum versions installed it
    [agent_root().join("current"), crate::servers::install_dir()]
        .into_iter()
        .map(|dir| dir.join(AGENT_BIN))
        .find(|bin| bin.is_file())
        .map_or_else(
            || format!("npx -y {AGENT_PKG}@latest"),
            |bin| bin.display().to_string(),
        )
}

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

/// `/command` or `@file` suggestions shown above the input.
struct Completion {
    kind: TokenKind,
    /// byte offset of the `/` or `@`
    start: usize,
    rows: Vec<CompletionRow>,
    selected: usize,
}

struct CompletionRow {
    insert: String,
    label: String,
    detail: String,
}

const MAX_COMPLETIONS: usize = 50;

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
    slash_commands: Vec<AvailableCommand>,
    completion: Option<Completion>,
    /// The MCP servers list above the input is open.
    mcp_open: bool,
    /// Servers as of the last `/mcp` answer.
    mcp: Option<crate::mcp::Status>,
    /// The `/mcp` command in flight, as shown ("Disabling demo…").
    mcp_running: Option<SharedString>,
    mcp_error: Option<SharedString>,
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
            slash_commands: Vec::new(),
            completion: None,
            mcp_open: false,
            mcp: None,
            mcp_running: None,
            mcp_error: None,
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
        self.mcp_open = false;
        let blocks = ai::prompt_blocks(&text, &self.cwd, &self.attachments);
        let mut shown = text.clone();
        for a in self.attachments.drain(..) {
            if !shown.is_empty() {
                shown.push('\n');
            }
            shown.push_str(&format!("[image: {}]", a.name));
        }
        self.completion = None;
        self.open_menu = None;
        self.settings_open = false;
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

    /// Opens / closes the MCP servers list; opening re-reads the servers.
    fn toggle_mcp(&mut self, cx: &mut Context<Self>) {
        self.mcp_open = !self.mcp_open;
        self.open_menu = None;
        self.settings_open = false;
        self.completion = None;
        if self.mcp_open {
            self.mcp_polls = 5;
            self.run_mcp("/mcp".into(), "Loading…".into(), cx);
        }
        cx.notify();
    }

    /// Runs an `/mcp ...` command outside the chat; the answer (the new
    /// server list) arrives as `AgentEvent::Mcp`.
    fn run_mcp(&mut self, command: String, label: SharedString, cx: &mut Context<Self>) {
        if self.mcp_running.is_some() {
            return;
        }
        if self.busy {
            self.mcp_error =
                Some("Claude is working: servers can be changed when it finishes.".into());
            cx.notify();
            return;
        }
        self.mcp_error = None;
        self.mcp_running = Some(label);
        self.send(AgentCommand::Mcp(command), cx);
        cx.notify();
    }

    /// Switches a server on or off (remembered by Claude Code for the project).
    fn set_mcp_enabled(&mut self, name: String, on: bool, cx: &mut Context<Self>) {
        let (verb, doing) = if on {
            ("enable", "Enabling")
        } else {
            ("disable", "Disabling")
        };
        self.mcp_polls = 5;
        self.run_mcp(
            format!("/mcp {verb} {name}"),
            format!("{doing} {name}…").into(),
            cx,
        );
    }

    /// Reconnects one server, or with `None` every server that is not
    /// connected. A server that needs it then asks to sign in (a card in the chat).
    fn reconnect_mcp(&mut self, name: Option<String>, cx: &mut Context<Self>) {
        self.mcp_polls = 5;
        let (command, label) = match name {
            Some(n) => (format!("/mcp reconnect {n}"), format!("Reconnecting {n}…")),
            None => ("/mcp reconnect".to_string(), "Reconnecting…".to_string()),
        };
        self.run_mcp(command, label.into(), cx);
    }

    fn on_mcp(&mut self, result: Result<String, String>, cx: &mut Context<Self>) {
        self.mcp_running = None;
        match result {
            Ok(markdown) => {
                let status = crate::mcp::parse(&markdown);
                let connecting = status
                    .servers
                    .iter()
                    .any(|s| s.state == crate::mcp::State::Connecting);
                self.mcp = Some(status);
                // servers connect in the background: look again shortly
                if connecting && self.mcp_open && self.mcp_polls > 0 {
                    self.mcp_polls -= 1;
                    cx.spawn(async move |this, cx| {
                        cx.background_executor()
                            .timer(std::time::Duration::from_secs(2))
                            .await;
                        let _ = this.update(cx, |this, cx| {
                            if this.mcp_open && !this.busy && this.mcp_running.is_none() {
                                // keeps the last action's result on screen
                                let messages =
                                    this.mcp.as_mut().map(|m| std::mem::take(&mut m.messages));
                                this.run_mcp("/mcp".into(), "Connecting…".into(), cx);
                                this.mcp_kept = messages.filter(|m| !m.is_empty());
                            }
                        });
                    })
                    .detach();
                }
                if let (Some(kept), Some(m)) = (self.mcp_kept.take(), self.mcp.as_mut())
                    && m.messages.is_empty()
                {
                    m.messages = kept;
                }
            }
            Err(e) => self.mcp_error = Some(e.into()),
        }
    }

    /// Answers a sign-in card: open the page in the browser, or dismiss it.
    fn answer_sign_in(&mut self, ix: usize, open: bool, cx: &mut Context<Self>) {
        if let Some(Item::SignIn {
            url,
            reply,
            answered,
            ..
        }) = self.items.get_mut(ix)
            && let Some(tx) = reply.take()
        {
            if open {
                cx.open_url(url);
            }
            *answered = Some(
                if open {
                    "Opened in the browser"
                } else {
                    "Cancelled"
                }
                .into(),
            );
            let action = if open { "accept" } else { "cancel" };
            let _ = tx.send(serde_json::json!({ "action": action }));
            // the server connects once the sign-in is done
            self.mcp_polls = 5;
            self.mark(ix);
            self.sync_list();
            cx.notify();
        }
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        self.send(AgentCommand::Cancel, cx);
        cx.notify();
    }

    pub fn focus_input(&self, window: &mut Window, cx: &mut App) {
        self.input.update(cx, |s, cx| s.focus(window, cx));
    }

    pub fn toggle_history(&mut self, cx: &mut Context<Self>) {
        self.show_history = !self.show_history;
        self.history_focus = true;
        if self.show_history {
            self.sessions_loading = true;
            self.send(AgentCommand::ListSessions, cx);
        }
        cx.notify();
    }

    /// The search box text, as it is matched.
    fn history_needle(&self, cx: &App) -> String {
        self.history_query.read(cx).value().trim().to_lowercase()
    }

    /// Past conversations for query `q`: first the ones whose title has all
    /// its words, then the ones whose text has it (with the text around it).
    fn history_matches(&self, q: &str) -> Vec<(&SessionInfo, Option<&String>)> {
        let words: Vec<&str> = q.split_whitespace().collect();
        let mut found: Vec<_> = self
            .sessions
            .iter()
            .filter_map(|s| {
                let title = s.title.as_deref().unwrap_or("").to_lowercase();
                if words.iter().all(|w| title.contains(w)) {
                    Some((s, None))
                } else {
                    let hit = self.history_hits.get(&s.session_id.to_string())?;
                    Some((s, Some(hit)))
                }
            })
            .collect();
        // stable: each group stays newest first
        found.sort_by_key(|(_, hit)| hit.is_some());
        found
    }

    /// Reads the transcripts for the search box text, one at a time off the
    /// main thread; a newer query drops the search in flight.
    fn search_history(&mut self, cx: &mut Context<Self>) {
        let q = self.history_needle(cx);
        self.history_hits.clear();
        self._history_search = None;
        self.history_searching = q.chars().count() >= 2 && !self.sessions.is_empty();
        if self.history_searching {
            let sessions: Vec<(String, PathBuf)> = self
                .sessions
                .iter()
                .map(|s| {
                    let cwd = if s.cwd.as_os_str().is_empty() {
                        self.cwd.clone()
                    } else {
                        s.cwd.clone()
                    };
                    (s.session_id.to_string(), cwd)
                })
                .collect();
            self._history_search = Some(cx.spawn(async move |this, cx| {
                // wait for a pause in typing
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(150))
                    .await;
                for (id, cwd) in sessions {
                    let q = q.clone();
                    let sid = id.clone();
                    let hit = cx
                        .background_executor()
                        .spawn(async move {
                            let path = crate::transcript::path_for(&cwd, &sid)?;
                            crate::transcript::find(&path, &q)
                        })
                        .await;
                    if let Some(hit) = hit {
                        let ok = this.update(cx, |this, cx| {
                            this.history_hits.insert(id, hit);
                            cx.notify();
                        });
                        if ok.is_err() {
                            return;
                        }
                    }
                }
                let _ = this.update(cx, |this, cx| {
                    this.history_searching = false;
                    cx.notify();
                });
            }));
        }
        cx.notify();
    }

    /// Tab label: the conversation title.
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

    /// Shows conversation `id` unless it's already the open one.
    pub fn open_session(&mut self, id: String, cx: &mut Context<Self>) {
        if self.session.as_ref().is_some_and(|s| s.to_string() == id)
            || self.resuming.as_ref().is_some_and(|(r, _)| *r == id)
        {
            self.show_history = false;
            cx.notify();
            return;
        }
        let title = self
            .sessions
            .iter()
            .find(|s| s.session_id.to_string() == id)
            .and_then(|s| s.title.clone());
        self.resume(id, title, cx);
    }

    /// Reopens a conversation saved in the window session.
    pub fn resume(&mut self, id: String, title: Option<String>, cx: &mut Context<Self>) {
        self.resuming = Some((id.clone(), title.clone()));
        let mut info = SessionInfo::new(id, self.cwd.clone());
        info.title = title;
        self.load(&info, cx);
    }

    fn load(&mut self, info: &SessionInfo, cx: &mut Context<Self>) {
        if self.busy {
            self.show_history = false;
            cx.emit(PanelEvent::OpenElsewhere(
                info.session_id.to_string(),
                info.title.clone(),
            ));
            cx.notify();
            return;
        }
        self.clear_items();
        self.tasks.clear();
        self.session = None;
        self.title = info.title.clone();
        self.history_focus = self.show_history;
        self.show_history = false;
        self.status = "Loading conversation…".into();

        // Show the transcript right away (parsed off the main thread); the
        // agent resumes the session in the background for follow-ups.
        let cwd = if info.cwd.as_os_str().is_empty() {
            self.cwd.clone()
        } else {
            info.cwd.clone()
        };
        if let Some(path) = crate::transcript::path_for(&cwd, &info.session_id.to_string()) {
            self.replaying = true;
            let id = info.session_id.clone();
            cx.spawn(async move |this, cx| {
                let parsed = cx
                    .background_executor()
                    .spawn(async move { crate::transcript::load(&path, &cwd) })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    match parsed {
                        Ok(items) => {
                            this.items = items.into_iter().map(Item::from).collect();
                            this.list.reset(this.items.len());
                            this.list.scroll_to_end();
                            if this.session.as_ref() != Some(&id) {
                                this.status = "Connecting to Claude…".into();
                            }
                        }
                        Err(e) => this
                            .items
                            .push(Item::Error(format!("Couldn't read transcript: {e}"))),
                    }
                    this.sync_list();
                    cx.notify();
                });
            })
            .detach();
        } else {
            self.busy = true;
        }
        self.send(AgentCommand::LoadSession(info.session_id.clone()), cx);
        cx.notify();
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

    /// The signed-in account as of this poll. When it is no longer the one
    /// the agent started under, the agent is restarted (see `account.rs`).
    fn on_account(&mut self, seen: Option<(String, String)>, cx: &mut Context<Self>) {
        let Some((id, email)) = seen else { return };
        if self.commands.is_none() || self.account.as_ref() == Some(&id) {
            self.account_next = None;
            self.account_settled = false;
            return;
        }
        if self.account.is_none() {
            // signed in after the agent started: nothing listed to go stale
            self.account = Some(id);
            return;
        }
        // seen twice in a row: a switch writes the login in several steps
        self.account_settled = self
            .account_next
            .as_ref()
            .is_some_and(|(next, _)| *next == id);
        self.account_next = Some((id, email));
        self.restart_for_account(cx);
    }

    /// Restarts the agent under the account switched to, keeping the
    /// conversation; waits while a turn, a load or an `/mcp` command runs.
    fn restart_for_account(&mut self, cx: &mut Context<Self>) {
        let idle = self.turns == 0
            && !self.is_busy()
            && !self.replaying
            && self.resuming.is_none()
            && self.mcp_running.is_none();
        if !self.account_settled || !idle || self.commands.is_none() {
            return;
        }
        let Some((_, email)) = self.account_next.take() else {
            return;
        };
        self.account_settled = false;
        // the old process ends with its command channel
        self.commands = None;
        self.tasks.clear();
        self.mcp = None;
        self.mcp_error = None;
        let open = self.session.clone().filter(|_| !self.items.is_empty());
        self.start(cx);
        match open {
            Some(id) => {
                // the conversation stays on screen: drop the agent's replay
                self.replaying = true;
                self.resuming = Some((id.to_string(), self.title.clone()));
                self.status = format!("Account changed to {email}: reconnecting…").into();
                self.send(AgentCommand::LoadSession(id), cx);
            }
            None => {
                self.session = None;
                self.send(AgentCommand::NewSession, cx);
            }
        }
        if self.mcp_open {
            self.run_mcp("/mcp".into(), "Connecting…".into(), cx);
        }
        cx.notify();
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        let handle = {
            let _guard = crate::runtime().enter();
            agent::spawn(&agent_command(), self.cwd.clone())
        };
        // Only `self.commands` keeps the agent alive: dropping it ends the process.
        let agent::AgentHandle {
            commands,
            mut events,
        } = match handle {
            Ok(h) => h,
            Err(e) => {
                self.items
                    .push(Item::Error(format!("Failed to start Claude: {e}")));
                return;
            }
        };
        self.account = crate::account::current().map(|(id, _)| id);
        self.account_next = None;
        self.account_settled = false;
        self.agent_gen += 1;
        let generation = self.agent_gen;
        let _ = commands.send(AgentCommand::SetDirectories(self.dirs.clone()));
        // the model / effort / ... picked before applies to new sessions too
        for (id, value) in ai::load_prefs() {
            let _ = commands.send(AgentCommand::SetConfig(id, value));
        }
        self.commands = Some(commands);
        cx.spawn(async move |this, cx| {
            // Replaying a long conversation sends thousands of events: handle
            // everything already queued in one update and render once.
            while let Some(ev) = events.recv().await {
                let mut batch = vec![ev];
                while batch.len() < 2048 {
                    match events.try_recv() {
                        Ok(ev) => batch.push(ev),
                        Err(_) => break,
                    }
                }
                let res = this.update(cx, |this, cx| {
                    // a replaced agent's last words ("exited") are not this one's
                    if this.agent_gen != generation {
                        return false;
                    }
                    for ev in batch {
                        this.on_event(ev, cx);
                    }
                    // an account switch waited for the work to end
                    this.restart_for_account(cx);
                    this.sync_list();
                    cx.emit(PanelEvent::Changed);
                    cx.notify();
                    true
                });
                if !res.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    fn on_event(&mut self, ev: AgentEvent, cx: &mut Context<Self>) {
        // appending changes the previous item's timeline connector too
        self.mark(self.items.len().saturating_sub(1));
        match ev {
            AgentEvent::Ready { .. } => {}
            AgentEvent::SessionStarted { id, loaded } => {
                self.resuming = None;
                // remember the conversation in the window session
                cx.defer(crate::session::save);
                self.session = Some(id);
                if loaded {
                    self.busy = self.turns > 0;
                    self.replaying = false;
                    self.status = SharedString::default();
                }
            }
            AgentEvent::Modes(m) => {
                self.mode = Some(m.current_mode_id);
                self.modes = m.available_modes;
            }
            AgentEvent::ConfigOptions(o) => self.config = o,
            AgentEvent::SessionsListed(mut list) => {
                list.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
                self.sessions = list;
                self.sessions_loading = false;
                if self.show_history {
                    self.search_history(cx);
                }
            }
            AgentEvent::Update(u) => self.on_update(u),
            AgentEvent::Permission { request, reply } => {
                self.items.push(Item::Permission {
                    title: request
                        .tool_call
                        .fields
                        .title
                        .clone()
                        .unwrap_or_else(|| "use a tool".into()),
                    diffs: diffs_of(request.tool_call.fields.content.iter().flatten()),
                    options: request
                        .options
                        .iter()
                        .map(|o| (o.option_id.clone(), o.name.clone()))
                        .collect(),
                    reply: Some(reply),
                    answered: None,
                });
                self.status = "Waiting for permission".into();
                let title = match self.items.last() {
                    Some(Item::Permission { title, .. }) => title.clone(),
                    _ => String::new(),
                };
                self.attention(format!("Permission needed: {title}"), cx);
            }
            AgentEvent::Mcp(result) => self.on_mcp(result, cx),
            AgentEvent::Elicitation { request, reply }
                if request.get("mode").and_then(|m| m.as_str()) == Some("url") =>
            {
                let text = |key: &str| {
                    request
                        .get(key)
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string()
                };
                let (message, url) = (text("message"), text("url"));
                // only web pages are opened
                if !url.starts_with("https://") && !url.starts_with("http://") {
                    let _ = reply.send(serde_json::json!({ "action": "decline" }));
                    return;
                }
                self.attention(message.clone(), cx);
                self.items.push(Item::SignIn {
                    message,
                    url,
                    reply: Some(reply),
                    answered: None,
                });
            }
            AgentEvent::Elicitation { request, reply } => {
                let message = request
                    .get("message")
                    .and_then(|m| m.as_str())
                    .unwrap_or("Claude has a question")
                    .to_string();
                let fields = ai::form_fields(
                    request
                        .get("requestedSchema")
                        .unwrap_or(&serde_json::Value::Null),
                );
                let texts = fields
                    .iter()
                    .map(|f| f.text_key.as_ref().and_then(|_| self.text_box(f, cx)))
                    .collect();
                self.items.push(Item::Question {
                    picks: vec![Vec::new(); fields.len()],
                    message: message.clone(),
                    fields,
                    texts,
                    reply: Some(reply),
                    answered: None,
                });
                self.status = "Waiting for your answer".into();
                self.attention(format!("Question: {message}"), cx);
            }
            AgentEvent::FileWritten { path, .. } => cx.emit(PanelEvent::FilesChanged(vec![path])),
            AgentEvent::FilesChanged(paths) => cx.emit(PanelEvent::FilesChanged(paths)),
            AgentEvent::Task(t) => self.tasks.apply(t, std::time::Instant::now()),
            AgentEvent::TurnStarted => {
                self.turns += 1;
                self.busy = true;
            }
            AgentEvent::TurnEnded(reason) => {
                self.turns = self.turns.saturating_sub(1);
                self.busy = self.turns > 0;
                if !self.busy {
                    self.status = match reason {
                        agent::schema::StopReason::Cancelled => "Interrupted".into(),
                        _ => SharedString::default(),
                    };
                }
            }
            AgentEvent::TurnFailed(e) => {
                self.turns = self.turns.saturating_sub(1);
                self.busy = self.turns > 0;
                if !self.busy {
                    self.status = SharedString::default();
                }
                self.items.push(Item::Error(e));
            }
            AgentEvent::Error(e) => {
                self.busy = self.turns > 0;
                self.replaying = false;
                self.sessions_loading = false;
                self.status = SharedString::default();
                self.items.push(Item::Error(e));
            }
            AgentEvent::Exited => {
                self.tasks.clear();
                self.turns = 0;
                self.busy = false;
                self.commands = None;
                self.session = None;
                self.mcp_running = None;
                self.status = "Claude exited".into();
            }
        }
    }

    fn on_update(&mut self, u: SessionUpdate) {
        // The transcript is already on screen; ignore the agent's replay of it.
        if self.replaying
            && matches!(
                u,
                SessionUpdate::UserMessageChunk(_)
                    | SessionUpdate::AgentMessageChunk(_)
                    | SessionUpdate::AgentThoughtChunk(_)
                    | SessionUpdate::ToolCall(_)
                    | SessionUpdate::ToolCallUpdate(_)
                    | SessionUpdate::Plan(_)
                    | SessionUpdate::Notice(_)
                    | SessionUpdate::CompactionUpdate(_)
                    | SessionUpdate::CompactionSummaryChunk(_)
            )
        {
            return;
        }
        let text_of = |c: ContentBlock| match c {
            ContentBlock::Text(t) => Some(t.text),
            _ => None,
        };
        match u {
            SessionUpdate::UserMessageChunk(c) => {
                if let Some(t) = text_of(c.content) {
                    match self.items.last_mut() {
                        Some(Item::User(s)) => s.push_str(&t),
                        _ => self.items.push(Item::User(t)),
                    }
                }
            }
            // a subagent's own text: its result arrives in the Task tool call
            SessionUpdate::AgentMessageChunk(c) | SessionUpdate::AgentThoughtChunk(c)
                if parent_tool_use(&c.meta).is_some() => {}
            SessionUpdate::AgentMessageChunk(c) => {
                if let Some(t) = text_of(c.content) {
                    match self.items.last_mut() {
                        Some(Item::Agent(s)) => s.push_str(&t),
                        _ => self.items.push(Item::Agent(t)),
                    }
                }
            }
            SessionUpdate::AgentThoughtChunk(c) => {
                if let Some(t) = text_of(c.content) {
                    match self.items.last_mut() {
                        Some(Item::Thought { text, .. }) => text.push_str(&t),
                        _ => self.items.push(Item::Thought {
                            text: t,
                            open: false,
                        }),
                    }
                }
            }
            SessionUpdate::ToolCall(t) if self.nest_child(&t) => {}
            SessionUpdate::ToolCall(t) => {
                let agent = is_agent_tool(&t.meta).then(|| Subagent {
                    kind: subagent_type(t.raw_input.as_ref()),
                });
                self.items.push(Item::Tool {
                    id: t.tool_call_id,
                    kind: t.kind,
                    title: t.title,
                    status: t.status,
                    output: text_content(t.content.iter()),
                    diffs: diffs_of(t.content.iter()),
                    open: false,
                    children: Vec::new(),
                    agent,
                });
            }
            SessionUpdate::ToolCallUpdate(u) if self.update_child(&u) => {}
            SessionUpdate::ToolCallUpdate(u) => {
                if let Some(ix) = self
                    .items
                    .iter()
                    .rposition(|it| matches!(it, Item::Tool { id, .. } if *id == u.tool_call_id))
                {
                    self.mark(ix);
                }
                let found = self.items.iter_mut().rev().find_map(|it| match it {
                    Item::Tool {
                        id,
                        kind,
                        title,
                        status,
                        output,
                        diffs,
                        agent,
                        ..
                    } if *id == u.tool_call_id => Some((kind, title, status, output, diffs, agent)),
                    _ => None,
                });
                if let Some((kind, title, status, output, diffs, agent)) = found {
                    if agent.is_none() && is_agent_tool(&u.meta) {
                        *agent = Some(Subagent { kind: None });
                    }
                    if let Some(a) = agent
                        && let Some(k) = subagent_type(u.fields.raw_input.as_ref())
                    {
                        a.kind = Some(k);
                    }
                    if let Some(k) = u.fields.kind {
                        *kind = k;
                    }
                    if let Some(t) = u.fields.title {
                        *title = t;
                    }
                    if let Some(s) = u.fields.status {
                        *status = s;
                    }
                    if let Some(c) = u.fields.content {
                        let out = text_content(c.iter());
                        if !out.is_empty() {
                            *output = out;
                        }
                        let d = diffs_of(c.iter());
                        if !d.is_empty() {
                            *diffs = d;
                        }
                    }
                }
            }
            SessionUpdate::CurrentModeUpdate(m) => self.mode = Some(m.current_mode_id),
            SessionUpdate::ConfigOptionUpdate(u) => self.config = u.config_options,
            SessionUpdate::UsageUpdate(u) => self.usage = Some((u.used, u.size)),
            SessionUpdate::Notice(n) => self.items.push(Item::Notice {
                severity: n.severity,
                title: n.title,
                description: n.description,
            }),
            SessionUpdate::CompactionUpdate(c) => {
                let id = c.compaction_id.to_string();
                let summary = match c.summary {
                    agent::MaybeUndefined::Value(blocks) => Some(
                        blocks
                            .into_iter()
                            .filter_map(|b| match b {
                                ContentBlock::Text(t) => Some(t.text),
                                _ => None,
                            })
                            .collect::<Vec<_>>()
                            .join("\n"),
                    ),
                    _ => None,
                };
                let error = match c.error {
                    agent::MaybeUndefined::Value(e) => Some(e),
                    _ => None,
                };
                let found = self
                    .items
                    .iter()
                    .rposition(|it| matches!(it, Item::Compaction { id: i, .. } if *i == id));
                match found {
                    Some(ix) => {
                        self.mark(ix);
                        if let Item::Compaction {
                            status,
                            summary: s,
                            error: e,
                            ..
                        } = &mut self.items[ix]
                        {
                            *status = c.status;
                            if let Some(sum) = summary {
                                *s = sum;
                            }
                            if error.is_some() {
                                *e = error;
                            }
                        }
                    }
                    None => self.items.push(Item::Compaction {
                        id,
                        status: c.status,
                        summary: summary.unwrap_or_default(),
                        error,
                        open: false,
                    }),
                }
            }
            SessionUpdate::CompactionSummaryChunk(c) => {
                let id = c.compaction_id.to_string();
                if let Some(ix) = self
                    .items
                    .iter()
                    .rposition(|it| matches!(it, Item::Compaction { id: i, .. } if *i == id))
                {
                    self.mark(ix);
                    if let (Item::Compaction { summary, .. }, ContentBlock::Text(t)) =
                        (&mut self.items[ix], c.content)
                    {
                        summary.push_str(&t.text);
                    }
                }
            }
            SessionUpdate::AvailableCommandsUpdate(u) => self.slash_commands = u.available_commands,
            SessionUpdate::SessionInfoUpdate(info) => {
                if let agent::MaybeUndefined::Value(title) = info.title {
                    self.title = Some(title);
                }
            }
            _ => {}
        }
    }

    fn answer(
        &mut self,
        ix: usize,
        choice: Option<(PermissionOptionId, String)>,
        cx: &mut Context<Self>,
    ) {
        if let Some(Item::Permission {
            reply, answered, ..
        }) = self.items.get_mut(ix)
            && let Some(tx) = reply.take()
        {
            *answered = Some(choice.as_ref().map_or("Cancelled".into(), |c| c.1.clone()));
            let _ = tx.send(choice.map(|c| c.0));
            self.status = "Thinking…".into();
            self.mark(ix);
            self.sync_list();
            cx.notify();
        }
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

    // ---------- subagents, questions, attention ----------

    /// A subagent's tool call goes under its Task/Agent call (like the
    /// extension) instead of into the main timeline.
    fn nest_child(&mut self, t: &agent::schema::ToolCall) -> bool {
        let Some(parent) = parent_tool_use(&t.meta) else {
            return false;
        };
        self.tasks.touch(&parent, std::time::Instant::now());
        let Some(ix) = self
            .items
            .iter()
            .rposition(|it| matches!(it, Item::Tool { id, .. } if id.to_string() == parent))
        else {
            return false;
        };
        self.mark(ix);
        if let Item::Tool { children, .. } = &mut self.items[ix] {
            children.push(SubTool {
                id: t.tool_call_id.clone(),
                kind: t.kind,
                title: t.title.clone(),
                status: t.status,
            });
        }
        true
    }

    fn update_child(&mut self, u: &agent::schema::ToolCallUpdate) -> bool {
        let found = self
            .items
            .iter()
            .enumerate()
            .rev()
            .find_map(|(ix, it)| match it {
                Item::Tool { children, .. } => children
                    .iter()
                    .position(|c| c.id == u.tool_call_id)
                    .map(|ci| (ix, ci)),
                _ => None,
            });
        let Some((ix, ci)) = found else { return false };
        self.mark(ix);
        if let Item::Tool { id, .. } = &self.items[ix] {
            self.tasks.touch(&id.to_string(), std::time::Instant::now());
        }
        if let Item::Tool { children, .. } = &mut self.items[ix] {
            let c = &mut children[ci];
            if let Some(k) = u.fields.kind {
                c.kind = k;
            }
            if let Some(t) = &u.fields.title {
                c.title = t.clone();
            }
            if let Some(st) = u.fields.status {
                c.status = st;
            }
        }
        true
    }

    /// A one-line text box for a form field ("Other…" under a question).
    fn text_box(
        &self,
        field: &ai::FormField,
        cx: &mut Context<Self>,
    ) -> Option<Entity<InputState>> {
        let placeholder = if field.options.is_empty() {
            "Type your answer…"
        } else {
            "Other…"
        };
        self.window
            .update(cx, |_, window, cx| {
                cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
            })
            .ok()
    }

    fn toggle_pick(&mut self, ix: usize, fi: usize, oi: usize, cx: &mut Context<Self>) {
        if let Some(Item::Question {
            fields,
            picks,
            answered: None,
            ..
        }) = self.items.get_mut(ix)
        {
            let multi = fields.get(fi).is_some_and(|f| f.multi);
            if let Some(p) = picks.get_mut(fi) {
                if multi {
                    if let Some(pos) = p.iter().position(|&x| x == oi) {
                        p.remove(pos);
                    } else {
                        p.push(oi);
                        p.sort_unstable();
                    }
                } else {
                    *p = vec![oi];
                }
            }
            self.mark(ix);
            self.sync_list();
            cx.notify();
        }
    }

    /// Sends the form: `skip` declines (Claude goes on without an answer).
    fn answer_question(&mut self, ix: usize, skip: bool, cx: &mut Context<Self>) {
        let Some(Item::Question {
            fields,
            picks,
            texts,
            reply,
            answered,
            ..
        }) = self.items.get_mut(ix)
        else {
            return;
        };
        let Some(tx) = reply.take() else { return };
        let typed: Vec<String> = texts
            .iter()
            .map(|t| {
                t.as_ref()
                    .map(|t| t.read(cx).value().to_string())
                    .unwrap_or_default()
            })
            .collect();
        let (answer, summary) = if skip {
            (
                serde_json::json!({ "action": "decline" }),
                "Skipped".to_string(),
            )
        } else {
            (
                ai::form_answer(fields, picks, &typed),
                ai::form_summary(fields, picks, &typed),
            )
        };
        let _ = tx.send(answer);
        *answered = Some(summary);
        self.status = "Thinking…".into();
        self.mark(ix);
        self.sync_list();
        cx.notify();
    }

    /// Claude waits for the user (permission, question): if ferrum isn't the
    /// frontmost app, run the user's Claude Code `Notification` hooks (e.g.
    /// ~/.claude/hooks/notify.sh) like the CLI / VS Code extension do.
    fn attention(&self, message: String, cx: &mut Context<Self>) {
        let active = self
            .window
            .update(cx, |_, window, _| window.is_window_active())
            .unwrap_or(true);
        if active {
            return;
        }
        let session = self
            .session
            .as_ref()
            .map(|s| s.to_string())
            .unwrap_or_default();
        let transcript = crate::transcript::path_for(&self.cwd, &session)
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let input = serde_json::json!({
            "hook_event_name": "Notification",
            "notification_type": "permission_prompt",
            "message": message,
            "session_id": session,
            "cwd": self.cwd,
            "transcript_path": transcript,
        });
        let cwd = self.cwd.clone();
        std::thread::spawn(move || ai::run_notification_hooks(&input, &cwd));
    }

    // ---------- composer: completion, attachments, options ----------

    /// Shows `/command` / `@file` suggestions for the token at the cursor.
    fn update_completion(&mut self, cx: &mut Context<Self>) {
        let (text, cursor) = {
            let s = self.input.read(cx);
            (s.value().to_string(), s.cursor())
        };
        let Some((kind, start, query)) = ai::token_at(&text, cursor) else {
            if self.completion.take().is_some() {
                cx.notify();
            }
            return;
        };
        let rows = match kind {
            TokenKind::Slash => self.slash_rows(&query),
            TokenKind::Mention => self.mention_rows(&query, cx),
        };
        let selected = self
            .completion
            .as_ref()
            .filter(|c| c.kind == kind && c.start == start)
            .map_or(0, |c| c.selected.min(rows.len().saturating_sub(1)));
        self.completion = Some(Completion {
            kind,
            start,
            rows,
            selected,
        });
        cx.notify();
    }

    fn slash_rows(&self, q: &str) -> Vec<CompletionRow> {
        let mut scored: Vec<(i64, &AvailableCommand)> = self
            .slash_commands
            .iter()
            .filter_map(|c| {
                if q.is_empty() {
                    Some((0, c))
                } else {
                    crate::fuzzy::score(q, &c.name).map(|(s, _)| (s, c))
                }
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
        scored
            .into_iter()
            .take(MAX_COMPLETIONS)
            .map(|(_, c)| CompletionRow {
                insert: format!("/{} ", c.name),
                label: format!("/{}", c.name),
                detail: c.description.clone(),
            })
            .collect()
    }

    fn mention_rows(&mut self, q: &str, cx: &mut Context<Self>) -> Vec<CompletionRow> {
        let Some(index) = self.file_index.clone() else {
            if !self.indexing {
                self.indexing = true;
                let root = self.cwd.clone();
                cx.spawn(async move |this, cx| {
                    let files = cx
                        .background_executor()
                        .spawn(async move { crate::quick_open::index_files(&root) })
                        .await;
                    let _ = this.update(cx, |this, cx| {
                        this.file_index = Some(Arc::new(files));
                        this.indexing = false;
                        this.update_completion(cx);
                    });
                })
                .detach();
            }
            return Vec::new();
        };
        let mut scored: Vec<(i64, &String)> = if q.is_empty() {
            index.iter().map(|r| (0, r)).collect()
        } else {
            index
                .iter()
                .filter_map(|r| crate::fuzzy::score(q, r).map(|(s, _)| (s, r)))
                .collect()
        };
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.len().cmp(&b.1.len())));
        scored
            .into_iter()
            .take(MAX_COMPLETIONS)
            .map(|(_, rel)| {
                let (dir, name) = rel.rsplit_once('/').unwrap_or(("", rel));
                CompletionRow {
                    insert: format!("@{rel} "),
                    label: name.to_string(),
                    detail: dir.to_string(),
                }
            })
            .collect()
    }

    fn move_completion(&mut self, delta: isize, cx: &mut Context<Self>) {
        if let Some(c) = &mut self.completion {
            let n = c.rows.len() as isize;
            if n > 0 {
                c.selected = (c.selected as isize + delta).rem_euclid(n) as usize;
            }
        }
        cx.notify();
    }

    fn accept_completion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(c) = self.completion.take() else {
            return;
        };
        let Some(row) = c.rows.get(c.selected) else {
            return;
        };
        let insert = row.insert.clone();
        let cursor = self.input.read(cx).cursor();
        self.input.update(cx, |s, cx| {
            s.set_selected_range(c.start..cursor, cx);
            s.replace(insert, window, cx);
        });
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
        if k.key == "escape" && (self.open_menu.is_some() || self.mcp_open || self.settings_open) {
            self.open_menu = None;
            self.mcp_open = false;
            self.settings_open = false;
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

    // ---------- rendering ----------

    fn mode_label(&self) -> (String, &'static str) {
        let id = self
            .mode
            .as_ref()
            .map(|m| m.to_string())
            .unwrap_or_else(|| "default".into());
        match id.as_str() {
            "default" => ("Ask before edits".into(), "shield"),
            "acceptEdits" => ("Edit automatically".into(), "edit"),
            "plan" => ("Plan mode".into(), "checklist"),
            "bypassPermissions" => ("Bypass permissions".into(), "warning"),
            other => (
                self.modes
                    .iter()
                    .find(|m| m.id.to_string() == other)
                    .map(|m| m.name.clone())
                    .unwrap_or(other.into()),
                "settings",
            ),
        }
    }

    /// Wraps a timeline entry: dot at left 9px, connector line at left 12px.
    /// Starts / stops the elapsed-time clock with the busy state.
    fn track_busy(&mut self, cx: &mut Context<Self>) {
        if !self.busy {
            self.busy_since = None;
        } else if self.busy_since.is_none() {
            self.busy_since = Some(std::time::Instant::now());
        }
        if !self.is_busy() && !self.tasks.any_running() {
            self.ticker = None;
            return;
        }
        if self.ticker.is_none() {
            self.ticker = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(1))
                        .await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            }));
        }
    }

    /// Subagents and background commands above the input: what each is doing
    /// and for how long. They stay while they run, also past the end of the
    /// turn; once all are done one line remains until the next message. Click
    /// a row to scroll to its card.
    fn render_agents(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.show_history || self.tasks.listed().next().is_none() {
            return None;
        }
        let now = std::time::Instant::now();
        let running = self.tasks.any_running();
        let secondary = wb(cx, "descriptionForeground");
        let orange: Hsla = rgb(CLAUDE_ORANGE).into();
        let mono = cx.theme().mono_font_family.clone();
        let hover = wb(cx, "list.hoverBackground");
        let mut col = div()
            .id("agents-strip")
            .w_full()
            .flex()
            .flex_col()
            .flex_none()
            .max_h(px(180.))
            .overflow_y_scroll()
            .px(px(10.))
            .pb(px(4.))
            .text_size(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(4.))
                    .child(ui::codicon(
                        cx,
                        "organization",
                        if running { orange } else { secondary },
                    ))
                    .child(
                        div()
                            .when(running, |d| d.font_weight(FontWeight::SEMIBOLD))
                            .when(!running, |d| d.text_color(secondary))
                            .child(self.tasks.summary()),
                    ),
            );
        for (row, t) in self.tasks.listed().enumerate() {
            let run = t.running();
            let failed = t.ended.is_some_and(|(_, e)| e == agent::TaskEnd::Failed);
            if !running && !failed {
                continue;
            }
            let dot: Hsla = match t.ended {
                None => orange,
                Some((_, agent::TaskEnd::Completed)) => rgb(DOT_SUCCESS).into(),
                Some((_, agent::TaskEnd::Failed)) => rgb(DOT_FAILURE).into(),
                Some((_, agent::TaskEnd::Stopped)) => secondary,
            };
            // its card in the chat, and the latest tool call shown there
            let card = t.tool_call.as_ref().and_then(|call| {
                self.items
                    .iter()
                    .rposition(|it| matches!(it, Item::Tool { id, .. } if id.to_string() == *call))
            });
            let last = card.and_then(|ix| match &self.items[ix] {
                Item::Tool { children, .. } => children.last(),
                _ => None,
            });
            let doing = run.then(|| match last {
                Some(c) => {
                    let (name, args) = tool_label(&c.kind, &c.title);
                    format!("{name} {args}").trim_end().to_string()
                }
                None => t.doing.clone().unwrap_or_default(),
            });
            let mut facts = Vec::new();
            if let Some(q) = t.quiet(now) {
                facts.push(format!("quiet {}", fmt_secs(q.as_secs())));
            }
            if t.is_agent() {
                facts.push(format!("{} tools", t.tools));
            }
            facts.push(fmt_secs(t.elapsed(now).as_secs()));
            let kind = t
                .agent_type
                .clone()
                .or_else(|| (!t.is_agent()).then(|| "background".to_string()));
            col = col.child(
                div()
                    .id(("agent-row", row))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .min_w_0()
                    .px(px(4.))
                    .py(px(1.))
                    .rounded(px(4.))
                    .child(pulsing(
                        div().flex_none().size(px(7.)).rounded_full().bg(dot),
                        ("agent-dot", row),
                        // a server left running for hours needs no animation
                        run && t.is_agent(),
                    ))
                    .children(kind.map(|k| {
                        div()
                            .flex_none()
                            .px(px(4.))
                            .rounded(px(3.))
                            .text_size(px(11.))
                            .bg(wb(cx, "badge.background"))
                            .text_color(wb(cx, "badge.foreground"))
                            .child(k)
                    }))
                    .child(
                        div()
                            .flex_none()
                            .max_w(px(220.))
                            .truncate()
                            .child(t.name.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(mono.clone())
                            .text_size(px(11.))
                            .text_color(secondary)
                            .child(doing.unwrap_or_default()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(secondary)
                            .child(facts.join(" · ")),
                    )
                    .when_some(card, |d, ix| {
                        d.cursor_pointer()
                            .hover(move |s| s.bg(hover))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.list.scroll_to_reveal_item(ix);
                                cx.notify();
                            }))
                    }),
            );
        }
        Some(col.into_any_element())
    }

    /// Claude works though no message of the user is being answered, e.g. it
    /// reacts to a background command that finished.
    fn background_turn(&self) -> Option<std::time::Instant> {
        self.tasks
            .session_since()
            .filter(|_| !self.busy && self.mcp_running.is_none())
    }

    /// "✻ Thinking… 12s · stop with ■" above the input while Claude works, so
    /// it is always clear whether it is still going.
    fn render_working(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.show_history {
            return None;
        }
        let background = self.background_turn();
        let since = self.busy_since.filter(|_| self.busy).or(background)?;
        let secondary = wb(cx, "descriptionForeground");
        let orange: Hsla = rgb(CLAUDE_ORANGE).into();
        let status = if background.is_some() {
            SharedString::from("Working in the background…")
        } else if self.status.is_empty() {
            SharedString::from("Working…")
        } else {
            self.status.clone()
        };
        let waiting = status.starts_with("Waiting");
        let elapsed = fmt_secs(since.elapsed().as_secs());
        Some(
            div()
                .w_full()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.))
                .px(px(14.))
                .pb(px(4.))
                .text_size(px(12.))
                .child(pulsing(
                    div().text_color(orange).child("✻"),
                    "working-star",
                    true,
                ))
                .child(
                    div()
                        .text_color(if waiting {
                            orange
                        } else {
                            wb(cx, "foreground")
                        })
                        .child(status),
                )
                .child(div().text_color(secondary).child(elapsed))
                .into_any_element(),
        )
    }

    fn timeline(&self, ix: usize, dot: Hsla, child: AnyElement, cx: &App) -> AnyElement {
        self.timeline_dot(ix, dot, false, child, cx)
    }

    /// `pulse`: the step is still running (the extension blinks its dot).
    fn timeline_dot(
        &self,
        ix: usize,
        dot: Hsla,
        pulse: bool,
        child: AnyElement,
        cx: &App,
    ) -> AnyElement {
        let prev = ix > 0 && self.items[ix - 1].on_timeline();
        let next = self.items.get(ix + 1).is_some_and(Item::on_timeline);
        let line = wb(cx, "descriptionForeground").opacity(0.3);
        div()
            .relative()
            .pl(px(30.))
            .py(px(8.))
            .when(prev || next, |d| {
                d.child(
                    div()
                        .absolute()
                        .left(px(12.))
                        .w(px(1.))
                        .bg(line)
                        .top(if prev { px(0.) } else { px(18.) })
                        .when(next, |d| d.bottom_0())
                        .when(!next, |d| d.h(px(18.))),
                )
            })
            .child(pulsing(
                div()
                    .absolute()
                    .left(px(9.))
                    .top(px(15.))
                    .size(px(7.))
                    .rounded_full()
                    .bg(dot),
                ("dot", ix),
                pulse,
            ))
            .child(child)
            .into_any_element()
    }

    fn render_item(&self, ix: usize, item: &Item, cx: &mut Context<Self>) -> AnyElement {
        let secondary = wb(cx, "descriptionForeground");
        let border = input_border(cx);
        match item {
            Item::User(t) => div()
                .py(px(8.))
                .child(
                    div()
                        .px(px(6.))
                        .py(px(4.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(border)
                        .bg(wb(cx, "input.background"))
                        .relative()
                        .group("user-message")
                        // a markdown view (of the text escaped) for its mouse
                        // selection and ⌘C, like the replies
                        .child(
                            TextView::markdown(("user-md", ix), crate::mcp::plain_markdown(t))
                                .style(markdown_style()),
                        )
                        .child({
                            let text = t.clone();
                            let hover = wb(cx, "list.hoverBackground");
                            div()
                                .id(("copy-user", ix))
                                .absolute()
                                .top(px(2.))
                                .right(px(2.))
                                .p(px(3.))
                                .rounded(px(4.))
                                .cursor_pointer()
                                .bg(wb(cx, "input.background"))
                                .invisible()
                                .group_hover("user-message", |s| s.visible())
                                .hover(move |s| s.bg(hover))
                                .child(ui::codicon_sized(cx, "copy", 13., secondary))
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()))
                                })
                        }),
                )
                .into_any_element(),
            Item::Agent(t) => {
                let body = TextView::markdown(("md", ix), t.clone())
                    .style(markdown_style())
                    .into_any_element();
                self.timeline(ix, secondary, body, cx)
            }
            Item::Thought { text, open } => {
                let body = div()
                    .id(("thought", ix))
                    .cursor_pointer()
                    .text_color(secondary)
                    .italic()
                    .child(if *open {
                        text.clone()
                    } else {
                        "Thinking…".to_string()
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_open(ix, cx)))
                    .into_any_element();
                self.timeline(ix, secondary, body, cx)
            }
            Item::Error(e) => {
                let body = div()
                    .text_color(wb(cx, "errorForeground"))
                    .child(e.clone())
                    .into_any_element();
                self.timeline(ix, rgb(DOT_FAILURE).into(), body, cx)
            }
            Item::Tool {
                id,
                kind,
                title,
                status,
                output,
                diffs,
                open,
                children,
                agent,
                ..
            } => {
                // an agent's call completes at its launch: ask whether it still runs
                let running = (self.busy
                    && matches!(status, ToolCallStatus::Pending | ToolCallStatus::InProgress))
                    || (agent.is_some() && self.tasks.runs(&id.to_string()));
                let failed = matches!(status, ToolCallStatus::Failed);
                let dot: Hsla = match status {
                    _ if running && agent.is_some() => rgb(CLAUDE_ORANGE).into(),
                    ToolCallStatus::Completed => rgb(DOT_SUCCESS).into(),
                    ToolCallStatus::Failed => rgb(DOT_FAILURE).into(),
                    _ if running => rgb(CLAUDE_ORANGE).into(),
                    _ => secondary,
                };
                let (name, args) = match agent {
                    Some(a) => (
                        "Agent".to_string(),
                        match &a.kind {
                            Some(k) => format!("{k} · {title}"),
                            None => title.clone(),
                        },
                    ),
                    None => tool_label(kind, title),
                };
                let mono = cx.theme().mono_font_family.clone();
                let has_body = !output.is_empty() || !diffs.is_empty() || !children.is_empty();
                let head = div()
                    .id(("tool", ix))
                    .flex()
                    .items_start()
                    .gap(px(4.))
                    .when(has_body, |d| d.cursor_pointer())
                    .child(div().flex_none().font_weight(FontWeight::BOLD).child(name))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .pt(px(1.))
                            .font_family(mono.clone())
                            .text_size(px(11.)) // .85em of 13px
                            .text_color(secondary)
                            .child(args),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_open(ix, cx)));
                let mut col = div().flex().flex_col().child(head);
                if !children.is_empty() {
                    // a subagent's tool calls: the last few while collapsed, all when open
                    let shown = if *open {
                        0
                    } else {
                        children.len().saturating_sub(3)
                    };
                    let mut sub = div()
                        .flex()
                        .flex_col()
                        .gap(px(1.))
                        .pl(px(10.))
                        .py(px(4.))
                        .text_size(px(12.));
                    if shown > 0 {
                        sub = sub.child(
                            div()
                                .text_color(secondary)
                                .child(format!("+{shown} more tool uses")),
                        );
                    }
                    for c in &children[shown..] {
                        let dot: Hsla = match c.status {
                            ToolCallStatus::Completed => rgb(DOT_SUCCESS).into(),
                            ToolCallStatus::Failed => rgb(DOT_FAILURE).into(),
                            _ => secondary,
                        };
                        let (name, args) = tool_label(&c.kind, &c.title);
                        sub = sub.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .min_w_0()
                                .child(div().flex_none().size(px(5.)).rounded_full().bg(dot))
                                .child(
                                    div()
                                        .flex_none()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(name),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .font_family(mono.clone())
                                        .text_size(px(11.))
                                        .text_color(secondary)
                                        .child(args),
                                ),
                        );
                    }
                    col = col.child(sub);
                }
                if *open || !diffs.is_empty() {
                    for d in diffs {
                        col = col.child(diff_box(d, &mono, cx));
                    }
                }
                // a failure shows its error right away (first lines), like the extension
                if (*open || failed) && !output.is_empty() {
                    let max = if *open { 40 } else { 6 };
                    let shown: String = output.lines().take(max).collect::<Vec<_>>().join("\n");
                    col = col.child(
                        div()
                            .my(px(8.))
                            .p(px(6.))
                            .rounded(px(5.))
                            .border_1()
                            .border_color(border)
                            .font_family(mono)
                            .text_size(px(12.))
                            .text_color(if failed {
                                wb(cx, "errorForeground")
                            } else {
                                secondary
                            })
                            .child(shown),
                    );
                }
                self.timeline_dot(ix, dot, running, col.into_any_element(), cx)
            }
            Item::Notice {
                severity,
                title,
                description,
            } => {
                let dot: Hsla = match severity {
                    NoticeSeverity::Error => rgb(DOT_FAILURE).into(),
                    NoticeSeverity::Warning => rgb(DOT_WARNING).into(),
                    _ => secondary,
                };
                let body = div()
                    .flex()
                    .flex_col()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title.clone()))
                    .when_some(description.clone(), |d, desc| {
                        d.child(div().text_color(secondary).child(desc))
                    })
                    .into_any_element();
                self.timeline(ix, dot, body, cx)
            }
            Item::Compaction {
                status,
                summary,
                error,
                open,
                ..
            } => {
                let (label, dot): (String, Hsla) = match status {
                    CompactionStatus::Completed => {
                        ("Conversation compacted".into(), rgb(DOT_SUCCESS).into())
                    }
                    CompactionStatus::Failed => (
                        format!(
                            "Compacting failed{}",
                            error.as_ref().map(|e| format!(": {e}")).unwrap_or_default()
                        ),
                        rgb(DOT_FAILURE).into(),
                    ),
                    CompactionStatus::Cancelled => ("Compacting cancelled".into(), secondary),
                    _ => ("Compacting conversation…".into(), rgb(DOT_WARNING).into()),
                };
                let has_summary = !summary.trim().is_empty();
                let body = div()
                    .id(("compaction", ix))
                    .flex()
                    .flex_col()
                    .when(has_summary, |d| d.cursor_pointer())
                    .child(div().italic().text_color(secondary).child(label))
                    .when(*open && has_summary, |d| {
                        d.child(
                            TextView::markdown(("compaction-md", ix), summary.clone())
                                .style(markdown_style())
                                .text_color(secondary),
                        )
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_open(ix, cx)))
                    .into_any_element();
                self.timeline(ix, dot, body, cx)
            }
            Item::Question {
                message,
                fields,
                picks,
                texts,
                answered,
                ..
            } => {
                let hover = wb(cx, "list.hoverBackground");
                let mut card = div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .p(px(8.))
                    .mb(px(6.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(if answered.is_none() {
                        rgb(DOT_WARNING).into()
                    } else {
                        border
                    })
                    .bg(wb(cx, "editorWidget.background"))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(div().flex_none().child(ui::codicon(
                                cx,
                                "question",
                                rgb(CLAUDE_ORANGE).into(),
                            )))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(message.clone()),
                            ),
                    );
                if let Some(a) = answered {
                    card = card.child(div().text_color(secondary).child(a.clone()));
                    return card.into_any_element();
                }
                for (fi, f) in fields.iter().enumerate() {
                    let mut q = div().flex().flex_col().gap(px(2.));
                    if fields.len() > 1 || f.title.is_some() {
                        let head = f.title.clone().unwrap_or_default();
                        q = q.child(
                            div()
                                .flex()
                                .gap(px(6.))
                                .items_start()
                                .when(!head.is_empty(), |d| {
                                    d.child(
                                        div()
                                            .flex_none()
                                            .mt(px(2.))
                                            .px(px(5.))
                                            .rounded(px(3.))
                                            .text_size(px(11.))
                                            .bg(wb(cx, "badge.background"))
                                            .text_color(wb(cx, "badge.foreground"))
                                            .child(head),
                                    )
                                })
                                .when_some(f.description.clone(), |d, desc| {
                                    d.child(div().flex_1().min_w_0().child(desc))
                                }),
                        );
                    }
                    for (oi, (_, label, desc)) in f.options.iter().enumerate() {
                        let on = picks.get(fi).is_some_and(|p| p.contains(&oi));
                        let icon = match (f.multi, on) {
                            (true, true) => "pass-filled",
                            (true, false) => "circle-large-outline",
                            (false, true) => "circle-large-filled",
                            (false, false) => "circle-large-outline",
                        };
                        let fg: Hsla = if on {
                            rgb(CLAUDE_ORANGE).into()
                        } else {
                            secondary
                        };
                        q = q.child(
                            div()
                                .id(("q-opt", ix * 1024 + fi * 32 + oi))
                                .flex()
                                .items_start()
                                .gap(px(8.))
                                .px(px(8.))
                                .py(px(4.))
                                .rounded(px(4.))
                                .cursor_pointer()
                                .bg(wb(cx, "input.background"))
                                .hover(move |s| s.bg(hover))
                                .child(
                                    div()
                                        .flex_none()
                                        .pt(px(1.))
                                        .child(ui::codicon(cx, icon, fg)),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .flex_1()
                                        .min_w_0()
                                        .child(label.clone())
                                        .when_some(desc.clone(), |d, desc| {
                                            d.child(
                                                div()
                                                    .text_size(px(12.))
                                                    .text_color(secondary)
                                                    .child(desc),
                                            )
                                        }),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_pick(ix, fi, oi, cx)
                                })),
                        );
                    }
                    if let Some(Some(t)) = texts.get(fi) {
                        q = q.child(
                            div()
                                .px(px(4.))
                                .rounded(px(4.))
                                .border_1()
                                .border_color(border)
                                .bg(wb(cx, "input.background"))
                                .child(Input::new(t).appearance(false)),
                        );
                    }
                    card = card.child(q);
                }
                let button = |id: &'static str, label: &'static str, primary: bool| {
                    div()
                        .id((id, ix))
                        .px(px(10.))
                        .py(px(3.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .when(primary, |d| d.bg(rgb(CLAY_BUTTON)).text_color(rgb(IVORY)))
                        .when(!primary, |d| d.border_1().border_color(border))
                        .child(label)
                };
                card.child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .child(button("q-submit", "Submit", true).on_click(
                            cx.listener(move |this, _, _, cx| this.answer_question(ix, false, cx)),
                        ))
                        .child(button("q-skip", "Skip", false).on_click(
                            cx.listener(move |this, _, _, cx| this.answer_question(ix, true, cx)),
                        )),
                )
                .into_any_element()
            }
            Item::SignIn {
                message,
                url,
                answered,
                ..
            } => {
                let host = url
                    .split("://")
                    .nth(1)
                    .and_then(|r| r.split(['/', '?']).next())
                    .unwrap_or_default()
                    .to_string();
                let mut card = div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .p(px(8.))
                    .mb(px(6.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(if answered.is_none() {
                        rgb(DOT_WARNING).into()
                    } else {
                        border
                    })
                    .bg(wb(cx, "editorWidget.background"))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(message.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(secondary)
                            .child(format!(
                                "Sign in on {host}; the server connects when you finish."
                            )),
                    );
                if let Some(a) = answered {
                    card = card.child(div().text_color(secondary).child(format!("→ {a}")));
                } else {
                    let button = |id: &'static str, label: &'static str, primary: bool| {
                        div()
                            .id((id, ix))
                            .px(px(10.))
                            .py(px(3.))
                            .rounded(px(4.))
                            .cursor_pointer()
                            .when(primary, |d| d.bg(rgb(CLAY_BUTTON)).text_color(rgb(IVORY)))
                            .when(!primary, |d| d.border_1().border_color(border))
                            .child(label)
                    };
                    card = card.child(
                        div()
                            .flex()
                            .gap(px(6.))
                            .child(button("sign-in-open", "Open sign-in page", true).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.answer_sign_in(ix, true, cx)
                                }),
                            ))
                            .child(button("sign-in-cancel", "Cancel", false).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.answer_sign_in(ix, false, cx)
                                }),
                            )),
                    );
                }
                card.into_any_element()
            }
            Item::Permission {
                title,
                diffs,
                options,
                answered,
                ..
            } => {
                let mono = cx.theme().mono_font_family.clone();
                let mut card = div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .p(px(8.))
                    .mb(px(6.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(if answered.is_none() {
                        rgb(DOT_WARNING).into()
                    } else {
                        border
                    })
                    .bg(wb(cx, "editorWidget.background"))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("Allow Claude to {}?", lower_first(title))),
                    );
                for d in diffs {
                    card = card.child(diff_box(d, &mono, cx));
                }
                if let Some(a) = answered {
                    card = card.child(div().text_color(secondary).child(format!("→ {a}")));
                } else {
                    let hover = wb(cx, "list.hoverBackground");
                    for (i, (id, name)) in options.iter().enumerate() {
                        let choice = (id.clone(), name.clone());
                        card = card.child(
                            div()
                                .id(("perm", ix * 16 + i))
                                .flex()
                                .gap(px(8.))
                                .px(px(8.))
                                .py(px(4.))
                                .rounded(px(4.))
                                .cursor_pointer()
                                .bg(wb(cx, "input.background"))
                                .hover(move |s| s.bg(hover))
                                .child(div().text_color(secondary).child(format!("{}", i + 1)))
                                .child(name.clone())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.answer(ix, Some(choice.clone()), cx)
                                })),
                        );
                    }
                }
                card.into_any_element()
            }
        }
    }

    fn render_history(&self, cx: &mut Context<Self>) -> AnyElement {
        let secondary = wb(cx, "descriptionForeground");
        let hover = wb(cx, "list.hoverBackground");
        let active_bg = wb(cx, "list.activeSelectionBackground");
        let q = self.history_needle(cx);
        let matches = self.history_matches(&q);
        let search = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .h(px(28.))
            .mx(px(8.))
            .mt(px(8.))
            .pl(px(8.))
            .rounded(px(6.))
            .border_1()
            .border_color(input_border(cx))
            .bg(wb(cx, "input.background"))
            .child(ui::codicon(cx, "search", secondary))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&self.history_query).appearance(false)),
            );
        let mut list = div()
            .id("history")
            .flex()
            .flex_col()
            .gap(px(2.))
            .p(px(8.))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        let note = if self.sessions_loading {
            Some("Loading…")
        } else if self.sessions.is_empty() {
            Some("No previous conversations in this workspace")
        } else if self.history_searching {
            Some("Searching in conversations…")
        } else if matches.is_empty() {
            Some("No conversations match")
        } else {
            None
        };
        list = list.child(
            div()
                .px(px(8.))
                .pb(px(4.))
                .text_size(px(11.))
                .text_color(secondary)
                .child(if q.is_empty() {
                    "Past conversations"
                } else {
                    "Matching conversations"
                }),
        );
        for (i, (s, excerpt)) in matches.into_iter().enumerate() {
            let info = s.clone();
            let current = self.session.as_ref() == Some(&s.session_id);
            let title = s
                .title
                .clone()
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| "Untitled".into());
            list = list.child(
                div()
                    .id(("session", i))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(8.))
                    .min_h(px(28.))
                    .px(px(8.))
                    .when(excerpt.is_some(), |d| d.py(px(4.)))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(move |st| st.bg(hover))
                    .when(current, |d| d.bg(active_bg))
                    .child(ui::codicon(cx, "comment-discussion", secondary))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().child(title))
                            .children(excerpt.map(|e| {
                                div()
                                    .truncate()
                                    .text_size(px(11.))
                                    .text_color(secondary)
                                    .child(e.clone())
                            })),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.))
                            .text_color(secondary)
                            .child(
                                s.updated_at
                                    .as_deref()
                                    .map(relative_time)
                                    .unwrap_or_default(),
                            ),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.load(&info, cx))),
            );
        }
        if let Some(note) = note {
            list = list.child(div().px(px(8.)).text_color(secondary).child(note));
        }
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(search)
            .child(list)
            .into_any_element()
    }

    fn render_empty(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(12.))
            .pt(px(120.))
            .child(
                div()
                    .text_size(px(40.))
                    .text_color(rgb(CLAUDE_ORANGE))
                    .child("✻"),
            )
            .child(
                div()
                    .text_color(wb(cx, "descriptionForeground"))
                    .child("Ask Claude to build, fix or explain code in this workspace."),
            )
            .into_any_element()
    }

    fn pill(
        id: impl Into<ElementId>,
        icon: Option<&'static str>,
        label: String,
        active: bool,
        cx: &App,
    ) -> Stateful<Div> {
        let secondary = wb(cx, "descriptionForeground");
        let hover = wb(cx, "list.hoverBackground");
        let fg = if active {
            rgb(CLAUDE_ORANGE).into()
        } else {
            secondary
        };
        div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .h(px(22.))
            .px(px(6.))
            .rounded(px(4.))
            .cursor_pointer()
            .text_size(px(12.))
            .text_color(fg)
            .hover(move |s| s.bg(hover))
            .when_some(icon, |d, icon| {
                d.child(ui::codicon_sized(cx, icon, 14., fg))
            })
            .child(label)
    }

    /// "42% context": how full the context window is (warns when high, like
    /// the extension; Claude compacts automatically near the limit).
    fn usage_pill(&self, cx: &App) -> Option<AnyElement> {
        let (used, size) = self.usage?;
        if size == 0 || used == 0 {
            return None;
        }
        let pct = (used as f64 / size as f64 * 100.).round() as u64;
        let fg: Hsla = if pct >= 90 {
            rgb(DOT_FAILURE).into()
        } else if pct >= 75 {
            rgb(DOT_WARNING).into()
        } else {
            wb(cx, "descriptionForeground")
        };
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(4.))
                .h(px(22.))
                .px(px(6.))
                .text_size(px(12.))
                .text_color(fg)
                .child(ui::codicon_sized(cx, "pie-chart", 13., fg))
                .child(format!("{pct}% context"))
                .into_any_element(),
        )
    }

    /// The ⚙ list: one row per setting (mode, model, effort, fast mode, ...)
    /// with its current value, and MCP. A choice opens that setting's values.
    fn render_settings(&self, mut list: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        let secondary = wb(cx, "descriptionForeground");
        let hover = wb(cx, "list.hoverBackground");
        let row = |id: ElementId, name: String, value: String, more: bool, cx: &App| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(px(8.))
                .h(px(24.))
                .px(px(8.))
                .rounded(px(4.))
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .child(div().flex_1().min_w_0().truncate().child(name))
                .child(
                    div()
                        .flex_none()
                        .text_size(px(12.))
                        .text_color(secondary)
                        .child(value),
                )
                .when(more, |d| {
                    d.child(ui::codicon_sized(cx, "chevron-right", 12., secondary))
                })
        };
        let (mode, _) = self.mode_label();
        list = list.child(
            row("set-mode".into(), "Mode".into(), mode, false, cx)
                .tooltip(|window, cx| {
                    gpui_component::tooltip::Tooltip::new("Next mode (⇧Tab)").build(window, cx)
                })
                .on_click(cx.listener(|this, _, _, cx| this.cycle_mode(cx))),
        );
        for (i, opt) in self.config.iter().enumerate() {
            let is_mode = matches!(opt.category, Some(SessionConfigOptionCategory::Mode))
                || opt.id.to_string() == "mode";
            if is_mode {
                continue;
            }
            let id = opt.id.clone();
            match &opt.kind {
                SessionConfigKind::Select(sel) => {
                    let current = ai::select_values(sel)
                        .into_iter()
                        .find(|v| v.0 == sel.current_value.to_string())
                        .map_or_else(|| sel.current_value.to_string(), |v| v.1);
                    list = list.child(
                        row(("set-cfg", i).into(), opt.name.clone(), current, true, cx).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.settings_open = false;
                                this.open_menu = Some(id.clone());
                                cx.notify();
                            }),
                        ),
                    );
                }
                SessionConfigKind::Boolean(b) => {
                    let on = b.current_value;
                    let value = if on { "On" } else { "Off" };
                    list = list.child(
                        row(
                            ("set-cfg", i).into(),
                            opt.name.clone(),
                            value.into(),
                            false,
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_config(id.clone(), SessionConfigOptionValue::boolean(!on), cx);
                            // stay in the list to flip more
                            this.settings_open = true;
                        })),
                    );
                }
                _ => {}
            }
        }
        list.child(
            row(
                "set-mcp".into(),
                "MCP servers".into(),
                String::new(),
                true,
                cx,
            )
            .on_click(cx.listener(|this, _, _, cx| this.toggle_mcp(cx))),
        )
    }

    /// Floating list above the input: completion rows or an option's values.
    fn render_popup(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let secondary = wb(cx, "descriptionForeground");
        let hover = wb(cx, "list.hoverBackground");
        let sel_bg = wb(cx, "list.activeSelectionBackground");
        let sel_fg = wb(cx, "list.activeSelectionForeground");
        let row = |id: ElementId, selected: bool, label: String, detail: String| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(px(8.))
                .h(px(24.))
                .px(px(8.))
                .rounded(px(4.))
                .cursor_pointer()
                .when(selected, |d| d.bg(sel_bg).text_color(sel_fg))
                .when(!selected, |d| d.hover(move |s| s.bg(hover)))
                .child(div().flex_none().child(label))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(secondary)
                        .child(detail),
                )
        };
        let mut list = div()
            .id("popup-list")
            .flex()
            .flex_col()
            .p(px(4.))
            .max_h(px(320.))
            .overflow_y_scroll();
        if let Some(c) = &self.completion {
            if c.rows.is_empty() {
                let msg = match c.kind {
                    TokenKind::Mention if self.file_index.is_none() => "Indexing files…",
                    TokenKind::Mention => "No matching files",
                    TokenKind::Slash if self.slash_commands.is_empty() => {
                        "Commands load when Claude starts…"
                    }
                    TokenKind::Slash => "No matching commands",
                };
                list = list.child(div().px(px(8.)).py(px(4.)).text_color(secondary).child(msg));
            }
            for (i, r) in c.rows.iter().enumerate() {
                list = list.child(
                    row(
                        ("completion", i).into(),
                        i == c.selected,
                        r.label.clone(),
                        r.detail.clone(),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(c) = &mut this.completion {
                            c.selected = i;
                        }
                        this.accept_completion(window, cx);
                    })),
                );
            }
        } else if let Some(id) = &self.open_menu {
            let opt = self.config.iter().find(|o| &o.id == id)?;
            let SessionConfigKind::Select(sel) = &opt.kind else {
                return None;
            };
            list = list.child(
                div()
                    .px(px(8.))
                    .py(px(2.))
                    .text_size(px(11.))
                    .text_color(secondary)
                    .child(opt.name.clone()),
            );
            for (i, (value, name, desc)) in ai::select_values(sel).into_iter().enumerate() {
                let current = value == sel.current_value.to_string();
                let id = id.clone();
                let label = if current {
                    format!("✓ {name}")
                } else {
                    format!("   {name}")
                };
                list = list.child(
                    row(("option", i).into(), false, label, desc.unwrap_or_default()).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.set_config(
                                id.clone(),
                                SessionConfigOptionValue::value_id(value.clone()),
                                cx,
                            )
                        }),
                    ),
                );
            }
        } else if self.mcp_open {
            list = self.render_mcp(list, cx);
        } else if self.settings_open {
            list = self.render_settings(list, cx);
        } else {
            return None;
        }
        Some(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom(relative(1.))
                .mb(px(4.))
                .occlude()
                .rounded(px(6.))
                .border_1()
                .border_color(input_border(cx))
                .bg(wb(cx, "editorWidget.background"))
                .shadow(vec![BoxShadow {
                    color: hsla(0., 0., 0., 0.3),
                    offset: point(px(0.), px(2.)),
                    blur_radius: px(8.),
                    spread_radius: px(0.),
                    inset: false,
                }])
                .text_size(px(13.))
                .child(list)
                .into_any_element(),
        )
    }

    /// The MCP servers list: status, what each offers or why it failed, a
    /// switch to turn it off / on, reconnect.
    fn render_mcp(&self, mut list: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        use crate::mcp::State;
        let secondary = wb(cx, "descriptionForeground");
        let hover = wb(cx, "list.hoverBackground");
        let fg = wb(cx, "foreground");
        let idle = self.mcp_running.is_none() && !self.busy;
        let icon_btn = |id: ElementId, icon: &'static str, cx: &App| {
            div()
                .id(id)
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(20.))
                .rounded(px(4.))
                .when(idle, |d| d.cursor_pointer().hover(move |s| s.bg(hover)))
                .when(!idle, |d| d.opacity(0.4))
                .child(ui::codicon_sized(cx, icon, 13., secondary))
        };
        let note: Option<SharedString> = self
            .mcp_running
            .clone()
            .or_else(|| self.busy.then(|| "Claude is working…".into()));
        list = list.child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .h(px(22.))
                .px(px(8.))
                .text_size(px(11.))
                .text_color(secondary)
                .child("MCP servers")
                .child(div().flex_1().min_w_0().truncate().children(note))
                .child(
                    icon_btn("mcp-reconnect-all".into(), "debug-disconnect", cx)
                        .tooltip(|window, cx| {
                            gpui_component::tooltip::Tooltip::new(
                                "Reconnect all that are not connected",
                            )
                            .build(window, cx)
                        })
                        .on_click(cx.listener(|this, _, _, cx| this.reconnect_mcp(None, cx))),
                )
                .child(
                    icon_btn("mcp-refresh".into(), "refresh", cx).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.mcp_polls = 5;
                            this.run_mcp("/mcp".into(), "Loading…".into(), cx)
                        },
                    )),
                ),
        );
        let line = |text: SharedString, color: Hsla| {
            div()
                .px(px(8.))
                .py(px(3.))
                .text_size(px(12.))
                .text_color(color)
                .child(text)
        };
        if let Some(e) = &self.mcp_error {
            list = list.child(line(e.clone(), wb(cx, "errorForeground")));
        }
        let Some(status) = &self.mcp else {
            return list;
        };
        for m in &status.messages {
            list = list.child(line(m.clone().into(), fg));
        }
        if let Some(raw) = &status.raw {
            return list.child(
                div()
                    .px(px(8.))
                    .py(px(4.))
                    .child(TextView::markdown("mcp-raw", raw.clone()).style(markdown_style())),
            );
        }
        if status.servers.is_empty() {
            return list.child(line(
                "No MCP servers. Add them with `claude mcp add` or a project .mcp.json.".into(),
                secondary,
            ));
        }
        for (i, s) in status.servers.iter().enumerate() {
            let on = s.state != State::Disabled;
            let (dot, what): (Hsla, &str) = match s.state {
                State::Connected => (rgb(DOT_SUCCESS).into(), ""),
                State::Connecting => (rgb(DOT_WARNING).into(), "connecting…"),
                State::NeedsAuth => (rgb(DOT_WARNING).into(), "needs sign-in"),
                State::Failed => (rgb(DOT_FAILURE).into(), "failed"),
                State::Disabled => (secondary.opacity(0.5), "disabled"),
                State::Other => (secondary, ""),
            };
            let detail = match (what, s.detail.as_str()) {
                ("", d) => d.to_string(),
                (w, "") => w.to_string(),
                (w, d) => format!("{w}: {d}"),
            };
            let (name, name2) = (s.name.clone(), s.name.clone());
            let retry = matches!(
                s.state,
                State::Failed | State::NeedsAuth | State::Connecting
            );
            let orange: Hsla = rgb(CLAUDE_ORANGE).into();
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .min_h(px(26.))
                    .px(px(8.))
                    .rounded(px(4.))
                    .hover(move |st| st.bg(hover))
                    .child(div().flex_none().size(px(7.)).rounded_full().bg(dot))
                    .child(
                        div()
                            .flex_none()
                            .max_w(relative(0.6))
                            .truncate()
                            .when(!on, |d| d.text_color(secondary))
                            .child(s.name.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(secondary)
                            .child(detail),
                    )
                    .when(retry, |d| {
                        let label = if s.state == State::NeedsAuth {
                            "Sign in"
                        } else {
                            "Reconnect"
                        };
                        d.child(
                            div()
                                .id(("mcp-retry", i))
                                .flex_none()
                                .px(px(6.))
                                .rounded(px(4.))
                                .border_1()
                                .border_color(input_border(cx))
                                .text_size(px(11.))
                                .when(idle, |d| d.cursor_pointer())
                                .when(!idle, |d| d.opacity(0.4))
                                .child(label)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.reconnect_mcp(Some(name2.clone()), cx)
                                })),
                        )
                    })
                    .child(
                        // the on / off switch
                        div()
                            .id(("mcp-switch", i))
                            .flex()
                            .flex_none()
                            .items_center()
                            .w(px(26.))
                            .h(px(14.))
                            .p(px(2.))
                            .rounded_full()
                            .bg(if on { orange } else { secondary.opacity(0.35) })
                            .when(on, |d| d.justify_end())
                            .when(idle, |d| d.cursor_pointer())
                            .when(!idle, |d| d.opacity(0.4))
                            .child(div().size(px(10.)).rounded_full().bg(rgb(IVORY)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_mcp_enabled(name.clone(), !on, cx)
                            })),
                    ),
            );
        }
        list
    }

    fn render_attachments(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.attachments.is_empty() {
            return None;
        }
        let secondary = wb(cx, "descriptionForeground");
        let mut row = div().flex().flex_wrap().gap(px(6.)).px(px(6.)).pt(px(6.));
        for (i, a) in self.attachments.iter().enumerate() {
            row = row.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .p(px(2.))
                    .pr(px(4.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(input_border(cx))
                    .child(img(a.image.clone()).size(px(32.)).rounded(px(3.)))
                    .child(
                        div()
                            .max_w(px(120.))
                            .truncate()
                            .text_size(px(11.))
                            .text_color(secondary)
                            .child(a.name.clone()),
                    )
                    .child(
                        div()
                            .id(("remove-attachment", i))
                            .cursor_pointer()
                            .child(ui::codicon_sized(cx, "close", 12., secondary))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if i < this.attachments.len() {
                                    this.attachments.remove(i);
                                }
                                cx.notify();
                            })),
                    ),
            );
        }
        Some(row.into_any_element())
    }

    fn render_input(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let focused = self.input.read(cx).focus_handle(cx).is_focused(window);
        let orange: Hsla = rgb(CLAUDE_ORANGE).into();
        let secondary = wb(cx, "descriptionForeground");
        // while Claude works: stop, or send (steer) once something is typed
        let typing = !self.input.read(cx).value().trim().is_empty() || !self.attachments.is_empty();
        let stop = self.busy && !typing;
        let send = div()
            .id("send")
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(26.))
            .rounded(px(5.))
            .cursor_pointer()
            .bg(rgb(CLAY_BUTTON))
            .child(ui::codicon(
                cx,
                if stop { "debug-stop" } else { "arrow-up" },
                rgb(IVORY).into(),
            ))
            .on_click(cx.listener(move |this, _, window, cx| {
                if stop {
                    this.stop(cx)
                } else {
                    this.submit(window, cx)
                }
            }));
        let (mode_label, _) = self.mode_label();
        let settings_active = self.settings_open || self.open_menu.is_some() || self.mcp_open;
        // the one mode worth seeing at all times: nothing asks before acting
        let bypass = self
            .mode
            .as_ref()
            .is_some_and(|m| m.to_string() == "bypassPermissions");
        let settings = Self::pill(
            "settings",
            Some(if bypass { "warning" } else { "settings" }),
            if bypass {
                mode_label.clone()
            } else {
                String::new()
            },
            settings_active || bypass,
            cx,
        )
        .tooltip(move |window, cx| {
            gpui_component::tooltip::Tooltip::new(format!("Settings · {mode_label}"))
                .build(window, cx)
        })
        .on_click(cx.listener(|this, _, _, cx| {
            let open = !(this.settings_open || this.open_menu.is_some() || this.mcp_open);
            this.settings_open = open;
            this.open_menu = None;
            this.mcp_open = false;
            this.completion = None;
            cx.notify();
        }));
        div()
            .relative()
            .m(px(8.))
            .flex()
            .flex_col()
            .rounded(px(8.))
            .border_1()
            .border_color(if focused { orange } else { input_border(cx) })
            .when(focused, |d| {
                d.shadow(vec![BoxShadow {
                    color: orange.opacity(0.12),
                    offset: point(px(0.), px(0.)),
                    blur_radius: px(0.),
                    spread_radius: px(3.),
                    inset: false,
                }])
            })
            .bg(wb(cx, "input.background"))
            .children(self.render_attachments(cx))
            .child(
                div()
                    .px(px(6.))
                    .pt(px(4.))
                    .child(Textarea::new(&self.input).appearance(false)),
            )
            .child(
                // one compact row: ⚙ settings, context, status; send at the right
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .px(px(6.))
                    .pb(px(6.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(2.))
                            .child(settings)
                            .children(self.usage_pill(cx))
                            .when(!self.busy && !self.status.is_empty(), |d| {
                                d.child(
                                    div()
                                        .px(px(6.))
                                        .max_w_full()
                                        .text_size(px(12.))
                                        .text_color(secondary)
                                        .truncate()
                                        .child(self.status.clone()),
                                )
                            }),
                    )
                    .child(send),
            )
            .children(self.render_popup(cx))
            .into_any_element()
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
            .children(self.render_agents(cx))
            .children(self.render_working(cx))
            .child(div().w_full().child(self.render_input(window, cx)))
    }
}

/// Fades `el` in and out while `on` (a running step).
fn pulsing(el: Div, id: impl Into<ElementId>, on: bool) -> AnyElement {
    if !on {
        return el.into_any_element();
    }
    el.with_animation(
        id,
        Animation::new(std::time::Duration::from_millis(1200))
            .repeat()
            .with_easing(pulsating_between(0.3, 1.)),
        |el, t| el.opacity(t),
    )
    .into_any_element()
}

fn input_border(cx: &App) -> Hsla {
    let b = wb(cx, "input.border");
    if b.a > 0. {
        b
    } else {
        wb(cx, "descriptionForeground").opacity(0.35)
    }
}

fn diff_box(d: &DiffBlock, mono: &SharedString, cx: &App) -> Div {
    let colors = crate::vscode_theme::editor_colors(cx);
    div()
        .my(px(6.))
        .flex()
        .flex_col()
        .rounded(px(5.))
        .border_1()
        .border_color(input_border(cx))
        .overflow_hidden()
        .font_family(mono.clone())
        .text_size(px(12.))
        .child(
            div()
                .px(px(6.))
                .py(px(2.))
                .text_color(wb(cx, "descriptionForeground"))
                .child(d.path.clone()),
        )
        // `split('\n')` keeps empty lines (`lines()` + an empty div would collapse them)
        .children(diff_lines(&d.old).map(|l| {
            div()
                .px(px(6.))
                .bg(colors.removed_bg)
                .child(format!("- {l}"))
        }))
        .children(diff_lines(&d.new).map(|l| {
            div()
                .px(px(6.))
                .bg(colors.inserted_bg)
                .child(format!("+ {l}"))
        }))
}

fn diff_lines(text: &str) -> impl Iterator<Item = &str> {
    let t = text.strip_suffix('\n').unwrap_or(text);
    t.split('\n').filter(move |_| !text.is_empty())
}

fn diffs_of<'a>(content: impl Iterator<Item = &'a ToolCallContent>) -> Vec<DiffBlock> {
    content
        .filter_map(|c| match c {
            ToolCallContent::Diff(d) => Some(DiffBlock {
                path: d.path.display().to_string(),
                old: d.old_text.clone().unwrap_or_default(),
                new: d.new_text.clone(),
            }),
            _ => None,
        })
        .collect()
}

fn text_content<'a>(content: impl Iterator<Item = &'a ToolCallContent>) -> String {
    content
        .filter_map(|c| match c {
            ToolCallContent::Content(c) => match &c.content {
                ContentBlock::Text(t) => Some(t.text.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// ("Read", "src/main.rs") from the ACP kind + title.
fn tool_label(kind: &ToolKind, title: &str) -> (String, String) {
    let name = match kind {
        ToolKind::Read => "Read",
        ToolKind::Edit => "Edit",
        ToolKind::Delete => "Delete",
        ToolKind::Move => "Move",
        ToolKind::Search => "Search",
        ToolKind::Execute => "Bash",
        ToolKind::Think => "Think",
        ToolKind::Fetch => "Fetch",
        ToolKind::SwitchMode => "Mode",
        _ => {
            let (first, rest) = title.split_once(' ').unwrap_or((title, ""));
            return (first.to_string(), rest.to_string());
        }
    };
    let args = title
        .strip_prefix(name)
        .map(str::trim)
        .unwrap_or(title)
        .trim_matches('`')
        .to_string();
    (name.to_string(), args)
}

fn lower_first(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_lowercase().chain(c).collect(),
        None => String::new(),
    }
}

/// "2026-12-06T10:00:00.000Z" -> "3h ago" (falls back to the date).
fn relative_time(iso: &str) -> String {
    let parse = |s: &str| -> Option<i64> {
        let d: Vec<i64> = s
            .get(..19)?
            .split(['-', 'T', ':'])
            .map(|p| p.parse().ok())
            .collect::<Option<_>>()?;
        let (y, m, day, h, mi, sec) = (d[0], d[1], d[2], d[3], d[4], d[5]);
        let y2 = if m <= 2 { y - 1 } else { y };
        let era = y2.div_euclid(400);
        let yoe = y2 - era * 400;
        let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        Some((era * 146097 + doe - 719468) * 86400 + h * 3600 + mi * 60 + sec)
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    match parse(iso) {
        Some(t) => {
            let ago = (now - t).max(0);
            match ago {
                0..60 => "now".into(),
                60..3600 => format!("{}m", ago / 60),
                3600..86400 => format!("{}h", ago / 3600),
                86400..604800 => format!("{}d", ago / 86400),
                _ => iso.get(..10).unwrap_or(iso).to_string(),
            }
        }
        None => iso.to_string(),
    }
}

/// `_meta.claudeCode.toolName` is Task / Agent: the call starts a subagent.
fn is_agent_tool(meta: &Option<agent::schema::Meta>) -> bool {
    meta.as_ref()
        .and_then(|m| {
            m.get("claudeCode")?
                .get("toolName")?
                .as_str()
                .map(|n| matches!(n, "Task" | "Agent"))
        })
        .unwrap_or(false)
}

/// `subagent_type` from a Task/Agent call's input.
fn subagent_type(raw: Option<&serde_json::Value>) -> Option<String> {
    raw?.get("subagent_type")?
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// 42s, 3m 07s
fn fmt_secs(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else {
        format!("{}m {:02}s", secs / 60, secs % 60)
    }
}

/// `_meta.claudeCode.parentToolUseId`: set on updates made inside a subagent.
fn parent_tool_use(meta: &Option<agent::schema::Meta>) -> Option<String> {
    meta.as_ref()?
        .get("claudeCode")?
        .get("parentToolUseId")?
        .as_str()
        .map(str::to_string)
}

/// Replies' markdown like the VS Code extension: code at 12px (the editor's
/// font size is far too big next to 13px prose), compact padding.
fn markdown_style() -> TextViewStyle {
    let mut code = gpui::StyleRefinement::default()
        .text_size(px(12.))
        .line_height(gpui::relative(1.5));
    code.padding.left = Some(px(12.).into());
    code.padding.right = Some(px(12.).into());
    code.padding.bottom = Some(px(10.).into());
    TextViewStyle::default().code_block(code)
}

#[cfg(test)]
mod tests {
    use super::{ToolKind, tool_label};

    #[test]
    fn tool_labels() {
        assert_eq!(
            tool_label(&ToolKind::Read, "Read src/main.rs"),
            ("Read".into(), "src/main.rs".into())
        );
        assert_eq!(
            tool_label(&ToolKind::Execute, "`ls -la`"),
            ("Bash".into(), "ls -la".into())
        );
        assert_eq!(
            tool_label(&ToolKind::Other, "TodoWrite update"),
            ("TodoWrite".into(), "update".into())
        );
    }
}
