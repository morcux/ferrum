//! Terminal chat over ACP. Each stdin line is a prompt; when a permission
//! request is pending, the next line is the chosen option number.
//!
//!   cargo run -p agent --example chat -- [agent command]
//!   default agent: npx -y @agentclientprotocol/claude-agent-acp

use std::io::Write;

use agent::schema::{ContentBlock, SessionUpdate};
use agent::{AgentCommand, AgentEvent};
use tokio::io::{AsyncBufReadExt, BufReader};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = if args.is_empty() {
        "npx -y @agentclientprotocol/claude-agent-acp".to_string()
    } else {
        args.join(" ")
    };
    let mut h = agent::spawn(&cmd, std::env::current_dir()?)?;
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut pending: Option<(Vec<agent::schema::PermissionOptionId>, _)> = None;
    let mut stdin_open = true;
    let mut busy = true; // until Ready

    loop {
        tokio::select! {
            ev = h.events.recv() => {
                let Some(ev) = ev else { break };
                match ev {
                    AgentEvent::Ready { agent_name, .. } => {
                        eprintln!("[ready: {}]", agent_name.unwrap_or_default());
                        busy = false;
                    }
                    AgentEvent::Update(u) => match u {
                        SessionUpdate::AgentMessageChunk(c) => {
                            if let ContentBlock::Text(t) = c.content { print!("{}", t.text); }
                        }
                        SessionUpdate::UserMessageChunk(c) => {
                            if let ContentBlock::Text(t) = c.content { eprintln!("\n> {}", t.text); }
                        }
                        SessionUpdate::ToolCall(t) => eprintln!("\n[tool] {}", t.title),
                        _ => {}
                    },
                    AgentEvent::Permission { request, reply } => {
                        eprintln!("\n[permission] {}", request.tool_call.fields.title.clone().unwrap_or_default());
                        for c in request.tool_call.fields.content.iter().flatten() {
                            if let agent::schema::ToolCallContent::Diff(d) = c {
                                eprintln!("  --- {}", d.path.display());
                                for l in d.old_text.as_deref().unwrap_or("").lines() { eprintln!("  - {l}"); }
                                for l in d.new_text.lines() { eprintln!("  + {l}"); }
                            }
                        }
                        for (i, o) in request.options.iter().enumerate() {
                            eprintln!("  {i}) {} ({:?})", o.name, o.kind);
                        }
                        pending = Some((request.options.iter().map(|o| o.option_id.clone()).collect(), reply));
                    }
                    AgentEvent::SessionStarted { id, loaded } => {
                        eprintln!("[session {} {}]", if loaded { "loaded" } else { "new" }, id);
                    }
                    AgentEvent::SessionsListed(list) => {
                        for s in list {
                            eprintln!("  {}  {}  {}", s.session_id, s.updated_at.unwrap_or_default(), s.title.unwrap_or_default());
                        }
                        busy = false;
                    }
                    AgentEvent::Modes(m) => {
                        let ids: Vec<String> = m.available_modes.iter().map(|x| x.id.to_string()).collect();
                        eprintln!("[modes: {} of {}]", m.current_mode_id, ids.join(", "));
                    }
                    AgentEvent::FileWritten { path, .. } => eprintln!("[wrote] {}", path.display()),
                    AgentEvent::FilesChanged(paths) => {
                        for p in paths { eprintln!("[changed] {}", p.display()); }
                    }
                    AgentEvent::TurnEnded(r) => {
                        eprintln!("\n[turn ended: {r:?}]");
                        busy = false;
                        if !stdin_open { break; }
                    }
                    AgentEvent::ConfigOptions(o) => {
                        for c in o { eprintln!("[option] {} ({})", c.name, c.id); }
                    }
                    AgentEvent::Backgrounded { .. } => {}
                    AgentEvent::Task(t) => eprintln!("[task] {t:?}"),
                    AgentEvent::TurnStarted => {}
                    AgentEvent::Mcp(r) => {
                        eprintln!("[mcp] {r:?}");
                        busy = false;
                        if !stdin_open { break; }
                    }
                    AgentEvent::Elicitation { request, reply } => {
                        eprintln!("[form] {} {} (declined: not supported here)", request["message"], request["url"]);
                        let _ = reply.send(serde_json::json!({ "action": "decline" }));
                    }
                    AgentEvent::TurnFailed(e) | AgentEvent::Error(e) => {
                        eprintln!("[error] {e}");
                        busy = false;
                        if !stdin_open { break; }
                    }
                    AgentEvent::Exited => break,
                }
                std::io::stdout().flush()?;
            }
            line = lines.next_line(), if stdin_open => {
                match line? {
                    None => { stdin_open = false; if !busy { break; } }
                    Some(l) if l.trim().is_empty() && pending.is_none() => {}
                    Some(l) => {
                        if let Some((ids, reply)) = pending.take() {
                            let pick = l.trim().parse::<usize>().ok().and_then(|i| ids.get(i).cloned());
                            let _ = reply.send(pick);
                        } else if l.trim() == "/list" {
                            h.commands.send(AgentCommand::ListSessions)?;
                        } else if l.trim().starts_with("/mcp") {
                            busy = true;
                            h.commands.send(AgentCommand::Mcp(l.trim().to_string()))?;
                        } else if l.trim() == "/new" {
                            h.commands.send(AgentCommand::NewSession)?;
                        } else if let Some(id) = l.trim().strip_prefix("/load ") {
                            h.commands.send(AgentCommand::LoadSession(id.trim().to_string().into()))?;
                        } else {
                            busy = true;
                            h.commands.send(AgentCommand::Prompt(vec![agent::schema::ContentBlock::Text(agent::schema::TextContent::new(l))]))?;
                        }
                    }
                }
            }
        }
    }
    Ok(())
}
