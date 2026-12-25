//! ACP client core: spawns an agent process (e.g. `claude-agent-acp`), speaks
//! ACP over its stdio, and exposes a UI-agnostic channel API.
//!
//! UI  --AgentCommand-->  [this crate]  --ACP/stdio-->  agent process
//! UI  <--AgentEvent----  [this crate]  <-------------  agent process

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::{
    CancelNotification, ClientCapabilities, ContentBlock, CreateElicitationRequest,
    CreateElicitationResponse, FileSystemCapabilities, InitialSessionConfigOption,
    InitializeRequest, ListSessionsRequest, LoadSessionRequest, NewSessionRequest, PromptRequest,
    ReadTextFileRequest, ReadTextFileResponse, RequestPermissionOutcome, RequestPermissionRequest,
    RequestPermissionResponse, SelectedPermissionOutcome, SessionNotification,
    SetSessionConfigOptionRequest, SetSessionModeRequest, WriteTextFileRequest,
    WriteTextFileResponse,
};
use agent_client_protocol::{AcpAgent, Agent, LineDirection, UntypedMessage};
use tokio::sync::{mpsc, oneshot};

mod task;
pub use task::{TaskEnd, TaskEvent};

pub use agent_client_protocol::schema::MaybeUndefined;
pub use agent_client_protocol::v1::schema;

/// What the UI asks the agent to do.
#[derive(Debug)]
pub enum AgentCommand {
    /// Send a prompt (text, file mentions, images); creates a session first if
    /// none is active.
    Prompt(Vec<ContentBlock>),
    /// A message sent while a turn runs: injected into that turn like Claude
    /// Code does (`_session/steering`), or sent as a normal prompt when the
    /// turn already finished.
    Steer(Vec<ContentBlock>),
    Cancel,
    /// Move the command or subagent of this running tool call to the
    /// background; answered by `AgentEvent::Backgrounded`.
    Background(String),
    NewSession,
    /// Resume a previous conversation; its history is replayed as `Update`s.
    LoadSession(schema::SessionId),
    /// Ask for previous conversations in this project.
    ListSessions,
    /// Switch the session's permission mode ("default", "acceptEdits", "plan", ...).
    SetMode(schema::SessionModeId),
    /// Change a session config option (model, effort, fast mode, ...). Also
    /// remembered and applied to sessions started or loaded later.
    SetConfig(schema::SessionConfigId, schema::SessionConfigOptionValue),
    SetDirectories(Vec<PathBuf>),
    /// Run an `/mcp ...` command ("/mcp", "/mcp disable <server>", ...) outside
    /// the conversation: its output comes back as `AgentEvent::Mcp` instead
    /// of chat updates. Refused while a prompt turn runs.
    Mcp(String),
}

/// What the agent tells the UI.
#[derive(Debug)]
pub enum AgentEvent {
    Ready {
        agent_name: Option<String>,
        can_load: bool,
        can_list: bool,
    },
    /// A session became active (new or loaded). Replay of a loaded session's
    /// history happens before this event.
    SessionStarted {
        id: schema::SessionId,
        loaded: bool,
    },
    SessionsListed(Vec<schema::SessionInfo>),
    Modes(schema::SessionModeState),
    /// The session's config options (model, effort, ...) and their values.
    ConfigOptions(Vec<schema::SessionConfigOption>),
    /// Streamed text, thoughts, tool calls, plans, etc.
    Update(schema::SessionUpdate),
    /// Agent wants to run a tool. The UI must answer via `reply`
    /// (Some(option_id) to pick an option, None to cancel).
    Permission {
        request: RequestPermissionRequest,
        reply: oneshot::Sender<Option<schema::PermissionOptionId>>,
    },
    /// Agent asks the user to fill a form (Claude's AskUserQuestion).
    /// `request` is the `elicitation/create` params as JSON (message,
    /// requestedSchema, toolCallId); answer with the response JSON:
    /// `{"action":"accept","content":{...}}`, `{"action":"decline"}` or
    /// `{"action":"cancel"}`.
    Elicitation {
        request: serde_json::Value,
        reply: oneshot::Sender<serde_json::Value>,
    },
    /// Agent wrote a file through us via `fs/write_text_file` (already on disk).
    /// Note: claude-agent-acp does NOT use this; Claude writes files itself.
    FileWritten {
        path: PathBuf,
        old: Option<String>,
        new: String,
    },
    /// An edit-kind tool call completed; these files changed on disk and open
    /// buffers should be reloaded. Works for agents that write files themselves.
    FilesChanged(Vec<PathBuf>),
    /// Subagents and other background work: started, progress, ended.
    Task(TaskEvent),
    /// Whether the tool call's work went to the background as asked.
    Backgrounded {
        tool_call: String,
        moved: bool,
    },
    /// A prompt turn began; pairs with `TurnEnded` / `TurnFailed`.
    TurnStarted,
    TurnEnded(schema::StopReason),
    TurnFailed(String),
    /// Result of `AgentCommand::Mcp`: the adapter's markdown (action results,
    /// then the server list), or why it could not run.
    Mcp(Result<String, String>),
    Error(String),
    Exited,
}

pub struct AgentHandle {
    pub commands: mpsc::UnboundedSender<AgentCommand>,
    pub events: mpsc::UnboundedReceiver<AgentEvent>,
}

const STDERR_TAIL_LINES: usize = 20;

/// Spawn the agent and run the ACP connection on the current tokio runtime.
/// `command` is a shell-like command line, e.g. `"npx -y @agentclientprotocol/claude-agent-acp"`.
pub fn spawn(command: &str, cwd: PathBuf) -> anyhow::Result<AgentHandle> {
    // The last stderr lines of the agent: when it dies, the protocol error
    // ("transport closed") says nothing about why.
    let stderr = Arc::new(Mutex::new(VecDeque::<String>::new()));
    let stderr_tail = stderr.clone();
    let agent = AcpAgent::from_str(command)
        .map_err(|e| anyhow::anyhow!("{e:?}"))?
        .with_debug(move |line, direction| {
            if matches!(direction, LineDirection::Stderr) {
                let mut tail = stderr_tail.lock().unwrap_or_else(|e| e.into_inner());
                if tail.len() == STDERR_TAIL_LINES {
                    tail.pop_front();
                }
                tail.push_back(line.to_string());
            }
        });
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();

    tokio::spawn(async move {
        let done_tx = ev_tx.clone();
        if let Err(e) = run(agent, cwd, cmd_rx, ev_tx).await {
            let tail = stderr.lock().unwrap_or_else(|e| e.into_inner());
            let mut msg = format!("{e:?}");
            if !tail.is_empty() {
                msg.push_str("\n\nagent stderr:\n");
                msg.push_str(&Vec::from_iter(tail.iter().map(String::as_str)).join("\n"));
            }
            drop(tail);
            let _ = done_tx.send(AgentEvent::Error(msg));
        }
        let _ = done_tx.send(AgentEvent::Exited);
    });

    Ok(AgentHandle {
        commands: cmd_tx,
        events: ev_rx,
    })
}

fn capabilities_json() -> serde_json::Value {
    serde_json::json!({
        "fs": { "readTextFile": true, "writeTextFile": true },
        // url: sign-in pages of MCP servers (OAuth)
        "elicitation": { "form": {}, "url": {} },
        "session": { "compaction": {}, "notices": {} },
    })
}

/// Forms (AskUserQuestion), compaction progress and agent notices; built
/// from JSON as several of these are plain marker objects.
fn client_capabilities() -> ClientCapabilities {
    serde_json::from_value(capabilities_json()).unwrap_or_else(|_| {
        ClientCapabilities::new().fs(FileSystemCapabilities::new()
            .read_text_file(true)
            .write_text_file(true))
    })
}

/// Empty text blocks get rejected by the API ("cache_control cannot be set
/// for empty text blocks").
fn is_empty_prompt(blocks: &[ContentBlock]) -> bool {
    blocks
        .iter()
        .all(|b| matches!(b, ContentBlock::Text(t) if t.text.trim().is_empty()))
}

/// A request that the app adds to the Claude adapter (see its `adapter.mjs`).
fn extension(
    session: &schema::SessionId,
    what: &str,
) -> Result<UntypedMessage, agent_client_protocol::Error> {
    let params = serde_json::json!({
        "sessionId": session.to_string(),
        "asyncTaskId": what,
    });
    UntypedMessage::new("_session/async_task/stop", params)
}

/// The messages sent into a turn, by the id the adapter gave them.
type Steered = Vec<(String, Vec<ContentBlock>)>;

/// What a cancel dropped before Claude read it, as one prompt.
fn unread(steered: Steered, reply: &serde_json::Value) -> Vec<ContentBlock> {
    let ids: Vec<&str> = reply
        .get("unread")
        .and_then(|u| u.as_array())
        .into_iter()
        .flatten()
        .filter_map(|id| id.as_str())
        .collect();
    steered
        .into_iter()
        .filter(|(id, _)| ids.contains(&id.as_str()))
        .flat_map(|(_, blocks)| blocks)
        .collect()
}

/// Runs a prompt turn in the background so Cancel / steering / other commands
/// are processed while the agent works.
fn start_turn(
    conn: &ConnectionTo<Agent>,
    id: schema::SessionId,
    blocks: Vec<ContentBlock>,
    ev: &mpsc::UnboundedSender<AgentEvent>,
    running: &Arc<AtomicUsize>,
) -> Result<(), agent_client_protocol::Error> {
    let conn2 = conn.clone();
    let ev = ev.clone();
    let running = running.clone();
    running.fetch_add(1, Ordering::SeqCst);
    let _ = ev.send(AgentEvent::TurnStarted);
    conn.spawn(async move {
        let res = conn2
            .send_request(PromptRequest::new(id, blocks))
            .block_task()
            .await;
        running.fetch_sub(1, Ordering::SeqCst);
        let _ = ev.send(match res {
            Ok(r) => AgentEvent::TurnEnded(r.stop_reason),
            Err(e) => AgentEvent::TurnFailed(format!("{e:?}")),
        });
        Ok(())
    })
}

async fn run(
    agent: AcpAgent,
    cwd: PathBuf,
    mut cmd_rx: mpsc::UnboundedReceiver<AgentCommand>,
    ev_tx: mpsc::UnboundedSender<AgentEvent>,
) -> Result<(), agent_client_protocol::Error> {
    let ev_notify = ev_tx.clone();
    // tool_call_id -> paths, for edit-kind tool calls still in flight.
    let mut edits: HashMap<schema::ToolCallId, Vec<PathBuf>> = HashMap::new();
    let ev_task = ev_tx.clone();
    let ev_perm = ev_tx.clone();
    let ev_elicit = ev_tx.clone();
    let ev_write = ev_tx.clone();
    // Text of the `/mcp` command in flight (see `AgentCommand::Mcp`): its
    // output is collected here instead of going to the chat.
    let capture: Arc<Mutex<Option<String>>> = Arc::default();
    let captured = capture.clone();
    // prompt turns in flight
    let running = Arc::new(AtomicUsize::new(0));

    agent_client_protocol::Client
        .v1()
        .on_receive_notification(
            async move |n: SessionNotification, _cx| {
                if capture_update(&captured, &n.update) {
                    return Ok(());
                }
                if let Some(paths) = track_edits(&mut edits, &n.update) {
                    let _ = ev_notify.send(AgentEvent::FilesChanged(paths));
                }
                let _ = ev_notify.send(AgentEvent::Update(n.update));
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_notification(
            async move |n: task::SdkMessage, _cx| {
                if let Some(t) = task::parse(&n.message) {
                    let _ = ev_task.send(AgentEvent::Task(t));
                }
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        // Permission requests wait for a human, so they MUST run in a spawned
        // task: handlers block the connection's single message loop.
        .on_receive_request(
            async move |request: RequestPermissionRequest, responder, cx| {
                let ev = ev_perm.clone();
                cx.spawn(async move {
                    let (reply, answer) = oneshot::channel();
                    let _ = ev.send(AgentEvent::Permission { request, reply });
                    let outcome = match answer.await {
                        Ok(Some(id)) => {
                            RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(id))
                        }
                        _ => RequestPermissionOutcome::Cancelled,
                    };
                    responder.respond(RequestPermissionResponse::new(outcome))
                })
            },
            agent_client_protocol::on_receive_request!(),
        )
        // Forms wait for a human too: spawned like permission requests.
        .on_receive_request(
            async move |request: CreateElicitationRequest, responder, cx| {
                let ev = ev_elicit.clone();
                cx.spawn(async move {
                    let (reply, answer) = oneshot::channel();
                    let request = serde_json::to_value(&request).unwrap_or_default();
                    let _ = ev.send(AgentEvent::Elicitation { request, reply });
                    let answer = answer
                        .await
                        .unwrap_or_else(|_| serde_json::json!({ "action": "cancel" }));
                    let response: CreateElicitationResponse = serde_json::from_value(answer)
                        .or_else(|_| {
                            serde_json::from_value(serde_json::json!({ "action": "cancel" }))
                        })
                        .map_err(|e| {
                            agent_client_protocol::Error::internal_error().data(e.to_string())
                        })?;
                    responder.respond(response)
                })
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |req: ReadTextFileRequest, responder, _cx| {
                // TODO: serve unsaved editor buffers instead of disk.
                match tokio::fs::read_to_string(&req.path).await {
                    Ok(text) => responder.respond(ReadTextFileResponse::new(slice_lines(
                        &text, req.line, req.limit,
                    ))),
                    Err(e) => responder.respond_with_internal_error(e),
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |req: WriteTextFileRequest, responder, _cx| {
                let old = tokio::fs::read_to_string(&req.path).await.ok();
                if let Some(parent) = req.path.parent() {
                    let _ = tokio::fs::create_dir_all(parent).await;
                }
                match tokio::fs::write(&req.path, &req.content).await {
                    Ok(()) => {
                        let _ = ev_write.send(AgentEvent::FileWritten {
                            path: req.path,
                            old,
                            new: req.content,
                        });
                        responder.respond(WriteTextFileResponse::new())
                    }
                    Err(e) => responder.respond_with_internal_error(e),
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(agent, async move |conn: ConnectionTo<Agent>| {
            // forms (AskUserQuestion), compaction progress and agent notices;
            // built from JSON as several of these are plain marker objects
            let caps = client_capabilities();
            let init = conn
                .send_request(InitializeRequest::new(ProtocolVersion::V1).client_capabilities(caps))
                .block_task()
                .await?;
            let caps = &init.agent_capabilities;
            let _ = ev_tx.send(AgentEvent::Ready {
                agent_name: init.agent_info.as_ref().map(|i| i.name.clone()),
                can_load: caps.load_session,
                can_list: caps.session_capabilities.list.is_some(),
            });

            let mut session: Option<schema::SessionId> = None;
            let mut steered = Steered::new();
            // config choices (model, effort, ...) applied to every new/loaded session
            let mut prefs: Vec<(schema::SessionConfigId, schema::SessionConfigOptionValue)> =
                Vec::new();
            let mut dirs: Vec<PathBuf> = Vec::new();
            let initial =
                |prefs: &[(schema::SessionConfigId, schema::SessionConfigOptionValue)]| {
                    prefs
                        .iter()
                        .map(|(id, v)| InitialSessionConfigOption::new(id.clone(), v.clone()))
                        .collect::<Vec<_>>()
                };

            // creates a session (for NewSession, or a prompt without one)
            macro_rules! new_session {
                () => {
                    match conn
                        .send_request(
                            NewSessionRequest::new(cwd.clone())
                                .meta(task::session_meta())
                                .additional_directories(dirs.clone())
                                .config_options(initial(&prefs)),
                        )
                        .block_task()
                        .await
                    {
                        Ok(r) => {
                            session = Some(r.session_id.clone());
                            if let Some(m) = r.modes {
                                let _ = ev_tx.send(AgentEvent::Modes(m));
                            }
                            if let Some(o) = r.config_options {
                                let _ = ev_tx.send(AgentEvent::ConfigOptions(o));
                            }
                            let _ = ev_tx.send(AgentEvent::SessionStarted {
                                id: r.session_id.clone(),
                                loaded: false,
                            });
                            Some(r.session_id)
                        }
                        Err(e) => {
                            let _ = ev_tx.send(AgentEvent::Error(format!("new session: {e:?}")));
                            None
                        }
                    }
                };
            }

            while let Some(cmd) = cmd_rx.recv().await {
                match cmd {
                    AgentCommand::NewSession => {
                        steered.clear();
                        new_session!();
                    }
                    AgentCommand::LoadSession(id) => {
                        steered.clear();
                        let req = LoadSessionRequest::new(id.clone(), cwd.clone())
                            .meta(task::session_meta())
                            .additional_directories(dirs.clone())
                            .config_options(initial(&prefs));
                        match conn.send_request(req).block_task().await {
                            Ok(r) => {
                                session = Some(id.clone());
                                if let Some(m) = r.modes {
                                    let _ = ev_tx.send(AgentEvent::Modes(m));
                                }
                                let mut options = r.config_options;
                                // A loaded session keeps the model it last ran
                                // (e.g. an old Opus). Like the VS Code extension,
                                // use the current choice instead: the default
                                // model unless the user picked one.
                                if let Some(set) = options
                                    .as_deref()
                                    .and_then(|o| default_model_override(o, &prefs))
                                {
                                    let (config, value) = set;
                                    let req = SetSessionConfigOptionRequest::new(
                                        id.clone(),
                                        config,
                                        value,
                                    );
                                    if let Ok(r) = conn.send_request(req).block_task().await {
                                        options = Some(r.config_options);
                                    }
                                }
                                if let Some(o) = options {
                                    let _ = ev_tx.send(AgentEvent::ConfigOptions(o));
                                }
                                let _ = ev_tx.send(AgentEvent::SessionStarted { id, loaded: true });
                            }
                            Err(e) => {
                                let _ =
                                    ev_tx.send(AgentEvent::Error(format!("load session: {e:?}")));
                            }
                        }
                    }
                    AgentCommand::ListSessions => {
                        let req = ListSessionsRequest::new().cwd(cwd.clone());
                        match conn.send_request(req).block_task().await {
                            Ok(r) => {
                                let _ = ev_tx.send(AgentEvent::SessionsListed(r.sessions));
                            }
                            Err(e) => {
                                let _ =
                                    ev_tx.send(AgentEvent::Error(format!("list sessions: {e:?}")));
                            }
                        }
                    }
                    AgentCommand::SetMode(mode) => {
                        if let Some(id) = &session {
                            let req = SetSessionModeRequest::new(id.clone(), mode);
                            if let Err(e) = conn.send_request(req).block_task().await {
                                let _ = ev_tx.send(AgentEvent::Error(format!("set mode: {e:?}")));
                            }
                        }
                    }
                    AgentCommand::SetDirectories(d) => dirs = d,
                    AgentCommand::Mcp(text) => {
                        if running.load(Ordering::SeqCst) > 0 {
                            let _ = ev_tx.send(AgentEvent::Mcp(Err("Claude is working".into())));
                            continue;
                        }
                        let id = match session.clone() {
                            Some(id) => id,
                            None => match new_session!() {
                                Some(id) => id,
                                None => {
                                    let _ = ev_tx.send(AgentEvent::Mcp(Err("no session".into())));
                                    continue;
                                }
                            },
                        };
                        // Awaited here, so prompts sent meanwhile wait their
                        // turn and their output is not mixed with this one's.
                        *capture.lock().unwrap_or_else(|e| e.into_inner()) = Some(String::new());
                        let blocks = vec![ContentBlock::Text(schema::TextContent::new(text))];
                        let res = conn
                            .send_request(PromptRequest::new(id, blocks))
                            .block_task()
                            .await;
                        let out = capture
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .take()
                            .unwrap_or_default();
                        let _ = ev_tx.send(AgentEvent::Mcp(match res {
                            Ok(_) => Ok(out),
                            Err(e) => Err(format!("{e:?}")),
                        }));
                    }
                    AgentCommand::SetConfig(config, value) => {
                        prefs.retain(|(c, _)| *c != config);
                        prefs.push((config.clone(), value.clone()));
                        if let Some(id) = &session {
                            let req = SetSessionConfigOptionRequest::new(id.clone(), config, value);
                            match conn.send_request(req).block_task().await {
                                Ok(r) => {
                                    let _ = ev_tx.send(AgentEvent::ConfigOptions(r.config_options));
                                }
                                Err(e) => {
                                    let _ =
                                        ev_tx.send(AgentEvent::Error(format!("set option: {e:?}")));
                                }
                            }
                        }
                    }
                    AgentCommand::Cancel => {
                        let Some(id) = session.clone() else { continue };
                        if steered.is_empty() {
                            let _ = conn.send_notification(CancelNotification::new(id));
                            continue;
                        }
                        // The user stops the step so that Claude gets to their
                        // message, but a cancel drops it: send it again.
                        let steered = std::mem::take(&mut steered);
                        let msg = extension(&id, "cancel")?;
                        let (conn2, ev, running) = (conn.clone(), ev_tx.clone(), running.clone());
                        conn.spawn(async move {
                            match conn2.send_request(msg).block_task().await {
                                Ok(reply) => {
                                    let blocks = unread(steered, &reply);
                                    if !blocks.is_empty() {
                                        start_turn(&conn2, id, blocks, &ev, &running)?;
                                    }
                                }
                                Err(_) => {
                                    let _ = conn2.send_notification(CancelNotification::new(id));
                                }
                            }
                            Ok(())
                        })?;
                    }
                    AgentCommand::Background(tool_call) => {
                        let Some(id) = &session else { continue };
                        let msg = extension(id, &format!("background:{tool_call}"))?;
                        let (conn2, ev) = (conn.clone(), ev_tx.clone());
                        conn.spawn(async move {
                            let moved = match conn2.send_request(msg).block_task().await {
                                Ok(v) => v.get("backgrounded").and_then(|b| b.as_bool()),
                                Err(_) => None,
                            };
                            let _ = ev.send(AgentEvent::Backgrounded {
                                tool_call,
                                moved: moved == Some(true),
                            });
                            Ok(())
                        })?;
                    }
                    AgentCommand::Steer(blocks) => {
                        if is_empty_prompt(&blocks) {
                            continue;
                        }
                        let Some(id) = session.clone() else {
                            // nothing running: a plain prompt
                            if let Some(id) = new_session!() {
                                start_turn(&conn, id, blocks, &ev_tx, &running)?;
                            }
                            continue;
                        };
                        let params = serde_json::json!({
                            "sessionId": id.to_string(),
                            "prompt": blocks,
                            "_meta": { "steering": { "idleBehavior": "promptRequired" } },
                        });
                        let injected = match UntypedMessage::new("_session/steering", params) {
                            Ok(msg) => match conn.send_request(msg).block_task().await {
                                Ok(v) => {
                                    if let Some(id) = v.get("messageId").and_then(|m| m.as_str()) {
                                        steered.push((id.to_string(), blocks.clone()));
                                    }
                                    v.get("outcome").and_then(|o| o.as_str())
                                        != Some("promptRequired")
                                }
                                // agent without steering: queue as a normal prompt
                                Err(_) => false,
                            },
                            Err(_) => false,
                        };
                        if !injected {
                            start_turn(&conn, id, blocks, &ev_tx, &running)?;
                        }
                    }
                    AgentCommand::Prompt(blocks) => {
                        steered.clear();
                        if is_empty_prompt(&blocks) {
                            let _ = ev_tx.send(AgentEvent::Error("empty prompt ignored".into()));
                            continue;
                        }
                        let id = match session.clone() {
                            Some(id) => id,
                            None => match new_session!() {
                                Some(id) => id,
                                None => continue,
                            },
                        };
                        start_turn(&conn, id, blocks, &ev_tx, &running)?;
                    }
                }
            }
            Ok(())
        })
        .await
}

/// While an `/mcp` command runs, its chat output (the echoed prompt and the
/// reply text) is collected into `capture`; true when `update` was taken.
fn capture_update(capture: &Mutex<Option<String>>, update: &schema::SessionUpdate) -> bool {
    use schema::SessionUpdate;
    let mut guard = capture.lock().unwrap_or_else(|e| e.into_inner());
    let Some(buf) = guard.as_mut() else {
        return false;
    };
    match update {
        SessionUpdate::AgentMessageChunk(c) => {
            if let ContentBlock::Text(t) = &c.content {
                buf.push_str(&t.text);
            }
            true
        }
        SessionUpdate::UserMessageChunk(_) | SessionUpdate::AgentThoughtChunk(_) => true,
        _ => false,
    }
}

/// The model option reset to its first (default) value, when the user has not
/// picked a model and the session runs another one.
fn default_model_override(
    options: &[schema::SessionConfigOption],
    prefs: &[(schema::SessionConfigId, schema::SessionConfigOptionValue)],
) -> Option<(schema::SessionConfigId, schema::SessionConfigOptionValue)> {
    use schema::{SessionConfigKind, SessionConfigOptionCategory, SessionConfigSelectOptions};
    let opt = options
        .iter()
        .find(|o| matches!(o.category, Some(SessionConfigOptionCategory::Model)))?;
    if prefs.iter().any(|(id, _)| *id == opt.id) {
        return None;
    }
    let SessionConfigKind::Select(sel) = &opt.kind else {
        return None;
    };
    let first = match &sel.options {
        SessionConfigSelectOptions::Ungrouped(v) => v.first().map(|o| o.value.clone()),
        SessionConfigSelectOptions::Grouped(g) => g
            .first()
            .and_then(|g| g.options.first())
            .map(|o| o.value.clone()),
        _ => None,
    }?;
    (first != sel.current_value).then(|| {
        (
            opt.id.clone(),
            schema::SessionConfigOptionValue::value_id(first),
        )
    })
}

/// Remembers paths of edit-kind tool calls; returns them once the call completes.
fn track_edits(
    edits: &mut HashMap<schema::ToolCallId, Vec<PathBuf>>,
    update: &schema::SessionUpdate,
) -> Option<Vec<PathBuf>> {
    use schema::{SessionUpdate, ToolCallStatus, ToolKind};
    match update {
        SessionUpdate::ToolCall(tc) if tc.kind == ToolKind::Edit => {
            let paths: Vec<_> = tc.locations.iter().map(|l| l.path.clone()).collect();
            if tc.status == ToolCallStatus::Completed {
                return Some(paths);
            }
            edits.insert(tc.tool_call_id.clone(), paths);
            None
        }
        SessionUpdate::ToolCallUpdate(u) => {
            if let (Some(locs), Some(paths)) = (&u.fields.locations, edits.get_mut(&u.tool_call_id))
            {
                *paths = locs.iter().map(|l| l.path.clone()).collect();
            }
            match u.fields.status {
                Some(ToolCallStatus::Completed) => edits.remove(&u.tool_call_id),
                Some(ToolCallStatus::Failed) => {
                    edits.remove(&u.tool_call_id);
                    None
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// ACP lines are 1-based.
fn slice_lines(text: &str, line: Option<u32>, limit: Option<u32>) -> String {
    if line.is_none() && limit.is_none() {
        return text.to_owned();
    }
    let start = line.unwrap_or(1).saturating_sub(1) as usize;
    let take = limit.map_or(usize::MAX, |l| l as usize);
    text.split_inclusive('\n').skip(start).take(take).collect()
}

#[cfg(test)]
mod tests {
    use super::{AgentEvent, ContentBlock, is_empty_prompt, slice_lines, spawn};
    use agent_client_protocol::v1::schema::TextContent;

    #[test]
    fn only_unread_messages_are_sent_again() {
        let text = |t: &str| ContentBlock::Text(TextContent::new(t));
        let steered = || vec![("a".into(), vec![text("1")]), ("b".into(), vec![text("2")])];
        let reply = |v| super::unread(steered(), &v);
        assert_eq!(
            reply(serde_json::json!({ "unread": ["b"] })),
            [text("2")],
            "Claude has read the first"
        );
        assert!(reply(serde_json::json!({ "unread": [] })).is_empty());
        assert!(reply(serde_json::json!({})).is_empty());
    }

    #[test]
    fn slices() {
        let t = "a\nb\nc\n";
        assert_eq!(slice_lines(t, None, None), t);
        assert_eq!(slice_lines(t, Some(2), Some(1)), "b\n");
        assert_eq!(slice_lines(t, Some(2), None), "b\nc\n");
    }

    #[test]
    fn capabilities_parse() {
        let caps: super::ClientCapabilities =
            serde_json::from_value(super::capabilities_json()).unwrap();
        assert!(caps.elicitation.is_some());
        let v = serde_json::to_value(&caps).unwrap();
        assert!(v["elicitation"]["url"].is_object(), "{v}");
        let v = serde_json::to_value(&caps).unwrap();
        assert!(v["session"]["compaction"].is_object(), "{v}");
        assert!(v["session"]["notices"].is_object(), "{v}");
        assert_eq!(v["fs"]["readTextFile"], true);
    }

    /// The answer to a sign-in (URL) request has no content.
    #[test]
    fn url_elicitation_answer_parses() {
        let r: Result<super::CreateElicitationResponse, _> =
            serde_json::from_value(serde_json::json!({ "action": "accept" }));
        assert!(r.is_ok(), "{r:?}");
    }

    #[test]
    fn empty_prompts() {
        let text = |s: &str| ContentBlock::Text(TextContent::new(s));
        assert!(is_empty_prompt(&[text("  ")]));
        assert!(!is_empty_prompt(&[text("hi")]));
    }

    /// An agent that dies at startup reports why (its stderr), not only that
    /// the transport closed.
    #[tokio::test(flavor = "multi_thread")]
    async fn startup_failure_includes_stderr() {
        let mut handle = spawn(
            "sh -c 'echo boom-from-agent >&2; exit 3'",
            std::env::temp_dir(),
        )
        .unwrap();
        let mut error = None;
        while let Some(ev) = handle.events.recv().await {
            match ev {
                AgentEvent::Error(e) => error = Some(e),
                AgentEvent::Exited => break,
                _ => {}
            }
        }
        let error = error.expect("an error event");
        assert!(error.contains("boom-from-agent"), "{error}");
    }
}
