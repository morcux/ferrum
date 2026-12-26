//! What the agent reports, applied to the conversation.

use super::*;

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

pub(super) fn subagent_type(raw: Option<&serde_json::Value>) -> Option<String> {
    raw?.get("subagent_type")?
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// `_meta.claudeCode.parentToolUseId`: set on updates made inside a subagent.
fn parent_tool_use(meta: &Option<agent::schema::Meta>) -> Option<String> {
    meta.as_ref()?
        .get("claudeCode")?
        .get("parentToolUseId")?
        .as_str()
        .map(str::to_string)
}

impl AgentPanel {
    /// The signed-in account as of this poll. When it is no longer the one
    /// the agent started under, the agent is restarted (see `account.rs`).
    pub(super) fn on_account(&mut self, seen: Option<(String, String)>, cx: &mut Context<Self>) {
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
        self.clear_tasks();
        self.mcp = None;
        self.mcp_were_connected.clear();
        self.mcp_queue.clear();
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

    pub(super) fn start(&mut self, cx: &mut Context<Self>) {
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

    fn mark_tool(&mut self, call: &str) {
        let card = self
            .items
            .iter()
            .rposition(|it| matches!(it, Item::Tool { id, .. } if id.to_string() == call));
        if let Some(ix) = card {
            self.mark(ix);
        }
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
            AgentEvent::Task(t) => {
                // its card gains or loses the "Run in background" button
                let id = match &t {
                    TaskEvent::Started { id, .. }
                    | TaskEvent::Background { id, .. }
                    | TaskEvent::Ended { id, .. } => Some(id.clone()),
                    _ => None,
                };
                let call = |tasks: &crate::agent_tasks::Tasks| {
                    let id = id.as_deref()?;
                    tasks.tool_call(id).map(str::to_string)
                };
                let before = call(&self.tasks);
                self.tasks.apply(t, std::time::Instant::now());
                if let Some(call) = before.or_else(|| call(&self.tasks)) {
                    self.mark_tool(&call);
                }
            }
            AgentEvent::Backgrounded { tool_call, moved } => {
                self.mark_tool(&tool_call);
                self.backgrounding.insert(tool_call, moved);
            }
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
                self.clear_tasks();
                self.mcp_queue.clear();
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

    /// Wraps a timeline entry: dot at left 9px, connector line at left 12px.
    /// Starts / stops the elapsed-time clock with the busy state.
    pub(super) fn track_busy(&mut self, cx: &mut Context<Self>) {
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
}
