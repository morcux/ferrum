//! Claude Code's own account of its background work: subagents, background
//! commands, workflows. An `Agent` tool call answers at once ("launched") and
//! the agent goes on for minutes, so tool calls can't tell whether it runs.
//! The adapter forwards the SDK's `task_*` messages when a session asks for
//! them (`_meta.claudeCode.emitRawSDKMessages`).

use agent_client_protocol::JsonRpcNotification;
use agent_client_protocol::v1::schema::Meta;
use serde::{Deserialize, Serialize};
use serde_json::Value;

const SUBTYPES: &[&str] = &[
    "task_started",
    "task_progress",
    "task_updated",
    "task_notification",
    "session_state_changed",
];

/// `_meta` of `session/new` and `session/load`: send these messages.
pub(crate) fn session_meta() -> Meta {
    let filters: Vec<Value> = SUBTYPES
        .iter()
        .map(|s| serde_json::json!({ "type": "system", "subtype": s }))
        .collect();
    let mut meta = Meta::new();
    meta.insert(
        "claudeCode".into(),
        serde_json::json!({ "emitRawSDKMessages": filters }),
    );
    meta
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonRpcNotification)]
#[notification(method = "_claude/sdkMessage")]
pub(crate) struct SdkMessage {
    #[serde(default)]
    pub message: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskEnd {
    Completed,
    Failed,
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskEvent {
    Started {
        id: String,
        /// The tool call that started it.
        tool_call: Option<String>,
        description: String,
        /// "Explore", "general-purpose", ... for a subagent.
        agent_type: Option<String>,
        /// `local_agent`, `local_bash`, `local_workflow`, ...
        kind: String,
        /// `false`: Claude waits for it.
        background: bool,
        /// Housekeeping, not activity.
        ambient: bool,
    },
    Progress {
        id: String,
        tools: u64,
        last_tool: Option<String>,
        summary: Option<String>,
    },
    /// It went to the background (or back).
    Background {
        id: String,
        background: bool,
    },
    /// A finished subagent was given more work.
    Resumed {
        id: String,
    },
    Ended {
        id: String,
        end: TaskEnd,
    },
    /// Claude itself works (`true`) or waits for the user. Also covers work
    /// nobody prompted, like reacting to a background command that finished.
    Session {
        running: bool,
    },
}

pub(crate) fn parse(m: &Value) -> Option<TaskEvent> {
    let text = |v: &Value, key: &str| {
        v.get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let flag = |v: &Value, key: &str| v.get(key).and_then(Value::as_bool);
    if text(m, "type")? != "system" {
        return None;
    }
    let subtype = text(m, "subtype")?;
    if subtype == "session_state_changed" {
        return Some(TaskEvent::Session {
            running: text(m, "state")? != "idle",
        });
    }
    let id = text(m, "task_id")?;
    Some(match subtype.as_str() {
        "task_started" => {
            let agent_type = text(m, "subagent_type");
            let kind = text(m, "task_type").unwrap_or_else(|| {
                if agent_type.is_some() {
                    "local_agent"
                } else {
                    "task"
                }
                .into()
            });
            // only agents and commands can run in the foreground
            let foreground = matches!(kind.as_str(), "local_agent" | "local_bash");
            TaskEvent::Started {
                id,
                tool_call: text(m, "tool_use_id"),
                description: text(m, "description")
                    .or_else(|| text(m, "workflow_name"))
                    .unwrap_or_default(),
                agent_type,
                background: flag(m, "is_backgrounded").unwrap_or(!foreground),
                kind,
                ambient: flag(m, "ambient")
                    .or(flag(m, "skip_transcript"))
                    .unwrap_or(false),
            }
        }
        "task_progress" => TaskEvent::Progress {
            id,
            tools: m
                .pointer("/usage/tool_uses")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            last_tool: text(m, "last_tool_name"),
            summary: text(m, "summary"),
        },
        "task_notification" => TaskEvent::Ended {
            id,
            end: end_of(&text(m, "status")?)?,
        },
        "task_updated" => {
            let patch = m.get("patch")?;
            match text(patch, "status").as_deref() {
                Some("running" | "pending") => TaskEvent::Resumed { id },
                Some(s) if end_of(s).is_some() => TaskEvent::Ended {
                    id,
                    end: end_of(s)?,
                },
                _ => TaskEvent::Background {
                    id,
                    background: flag(patch, "is_backgrounded")?,
                },
            }
        }
        _ => return None,
    })
}

fn end_of(status: &str) -> Option<TaskEnd> {
    match status {
        "completed" => Some(TaskEnd::Completed),
        "failed" => Some(TaskEnd::Failed),
        "stopped" | "killed" => Some(TaskEnd::Stopped),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_task_messages() {
        let started = parse(
            &json!({"type":"system","subtype":"task_started","task_id":"a1","tool_use_id":"t1",
            "description":"Look around","subagent_type":"Explore","is_backgrounded":true,"task_type":"local_agent"}),
        );
        assert_eq!(
            started,
            Some(TaskEvent::Started {
                id: "a1".into(),
                tool_call: Some("t1".into()),
                description: "Look around".into(),
                agent_type: Some("Explore".into()),
                kind: "local_agent".into(),
                background: true,
                ambient: false,
            })
        );
        let ended = |end| {
            Some(TaskEvent::Ended {
                id: "a1".into(),
                end,
            })
        };
        let update = |patch: Value| {
            parse(&json!({"type":"system","subtype":"task_updated","task_id":"a1","patch":patch}))
        };
        assert_eq!(update(json!({"status":"killed"})), ended(TaskEnd::Stopped));
        assert_eq!(
            update(json!({"status":"running"})),
            Some(TaskEvent::Resumed { id: "a1".into() })
        );
        assert_eq!(
            update(json!({"is_backgrounded":true})),
            Some(TaskEvent::Background {
                id: "a1".into(),
                background: true
            })
        );
        assert_eq!(update(json!({"end_time":1})), None);
        assert_eq!(
            parse(
                &json!({"type":"system","subtype":"task_notification","task_id":"a1","status":"completed"})
            ),
            ended(TaskEnd::Completed)
        );
        assert_eq!(
            parse(&json!({"type":"system","subtype":"session_state_changed","state":"idle"})),
            Some(TaskEvent::Session { running: false })
        );
        assert_eq!(parse(&json!({"type":"assistant"})), None);
    }
}
