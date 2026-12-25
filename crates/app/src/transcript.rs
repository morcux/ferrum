//! Reads a Claude Code session transcript (`~/.claude/projects/<slug>/<id>.jsonl`)
//! directly, so past conversations show instantly instead of waiting for the
//! agent to start and replay them over ACP.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub enum HistItem {
    User(String),
    Agent(String),
    Thought(String),
    Tool {
        id: String,
        /// "Bash ls -la", "Read src/main.rs" — first word is the tool name.
        title: String,
        output: String,
        failed: bool,
        done: bool,
        diff: Option<(String, String, String)>, // (path, old, new)
    },
}

/// Claude Code's project folder name: every non-alphanumeric char -> '-'.
pub fn path_for(cwd: &Path, session_id: &str) -> Option<PathBuf> {
    let slug: String = cwd
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let p = PathBuf::from(std::env::var_os("HOME")?)
        .join(".claude/projects")
        .join(slug)
        .join(format!("{session_id}.jsonl"));
    p.exists().then_some(p)
}

/// Looks for `needle` (lowercase) in what the user and Claude wrote in a
/// transcript — not in tool output. Returns the text around the first match.
pub fn find(path: &Path, needle: &str) -> Option<String> {
    let reader = BufReader::new(std::fs::File::open(path).ok()?);
    // the needle as it appears inside a JSON string: most lines are
    // ruled out without parsing them
    let raw = serde_json::to_string(needle).ok()?;
    let raw = &raw[1..raw.len() - 1];
    for line in reader.lines().map_while(Result::ok) {
        if !(line.contains("\"type\":\"user\"") || line.contains("\"type\":\"assistant\""))
            || !line.to_lowercase().contains(raw)
        {
            continue;
        }
        let Ok(rec) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let kind = rec.get("type").and_then(Value::as_str).unwrap_or("");
        if !matches!(kind, "user" | "assistant")
            || rec.get("isSidechain").and_then(Value::as_bool) == Some(true)
            || rec.get("isMeta").and_then(Value::as_bool) == Some(true)
        {
            continue;
        }
        let texts: Vec<&str> = match rec.pointer("/message/content") {
            Some(Value::String(s)) => vec![s.as_str()],
            Some(Value::Array(a)) => a
                .iter()
                .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|b| b.get("text").and_then(Value::as_str))
                .collect(),
            _ => continue,
        };
        for t in texts {
            let t = t.trim();
            // harness-injected messages (<system-reminder>, <command-name>, ...)
            if kind == "user" && t.starts_with('<') {
                continue;
            }
            let low = t.to_lowercase();
            if let Some(pos) = low.find(needle) {
                let at = low[..pos].chars().count();
                let from = at.saturating_sub(24);
                let mut out: String = t
                    .chars()
                    .skip(from)
                    .take(160)
                    .map(|c| if c.is_whitespace() { ' ' } else { c })
                    .collect();
                if from > 0 {
                    out.insert(0, '…');
                }
                return Some(out);
            }
        }
    }
    None
}

pub fn load(path: &Path, cwd: &Path) -> std::io::Result<Vec<HistItem>> {
    let reader = BufReader::new(std::fs::File::open(path)?);
    let mut items: Vec<HistItem> = Vec::new();
    let mut tool_ix: HashMap<String, usize> = HashMap::new();
    for line in reader.lines() {
        let line = line?;
        // cheap pre-filter: most lines are bookkeeping records
        if !(line.contains("\"type\":\"user\"") || line.contains("\"type\":\"assistant\"")) {
            continue;
        }
        let Ok(rec) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let kind = rec.get("type").and_then(Value::as_str).unwrap_or("");
        if !matches!(kind, "user" | "assistant")
            || rec.get("isSidechain").and_then(Value::as_bool) == Some(true)
            || rec.get("isMeta").and_then(Value::as_bool) == Some(true)
        {
            continue;
        }
        let Some(content) = rec.pointer("/message/content") else {
            continue;
        };
        let blocks: Vec<Value> = match content {
            Value::String(s) => vec![serde_json::json!({"type": "text", "text": s})],
            Value::Array(a) => a.clone(),
            _ => continue,
        };
        for b in blocks {
            match (kind, b.get("type").and_then(Value::as_str).unwrap_or("")) {
                ("user", "text") => {
                    let t = b.get("text").and_then(Value::as_str).unwrap_or("").trim();
                    // skip harness-injected messages (<system-reminder>, <command-name>, ...)
                    if !t.is_empty() && !t.starts_with('<') {
                        items.push(HistItem::User(t.to_string()));
                    }
                }
                ("user", "tool_result") => {
                    let id = b.get("tool_use_id").and_then(Value::as_str).unwrap_or("");
                    if let Some(&ix) = tool_ix.get(id)
                        && let Some(HistItem::Tool {
                            output,
                            failed,
                            done,
                            ..
                        }) = items.get_mut(ix)
                    {
                        *output = result_text(b.get("content"));
                        *failed = b.get("is_error").and_then(Value::as_bool).unwrap_or(false);
                        *done = true;
                    }
                }
                ("assistant", "text") => {
                    let t = b.get("text").and_then(Value::as_str).unwrap_or("");
                    if t.trim().is_empty() {
                        continue;
                    }
                    match items.last_mut() {
                        Some(HistItem::Agent(s)) => {
                            s.push_str("\n\n");
                            s.push_str(t);
                        }
                        _ => items.push(HistItem::Agent(t.to_string())),
                    }
                }
                ("assistant", "thinking") => {
                    let t = b.get("thinking").and_then(Value::as_str).unwrap_or("");
                    if !t.trim().is_empty() {
                        items.push(HistItem::Thought(t.to_string()));
                    }
                }
                ("assistant", "tool_use") => {
                    let id = b
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let name = b.get("name").and_then(Value::as_str).unwrap_or("Tool");
                    let input = b.get("input").cloned().unwrap_or(Value::Null);
                    tool_ix.insert(id.clone(), items.len());
                    items.push(HistItem::Tool {
                        id,
                        title: tool_title(name, &input, cwd),
                        output: String::new(),
                        failed: false,
                        done: false,
                        diff: tool_diff(name, &input, cwd),
                    });
                }
                _ => {}
            }
        }
    }
    Ok(items)
}

fn rel(cwd: &Path, p: &str) -> String {
    Path::new(p)
        .strip_prefix(cwd)
        .map(|r| r.display().to_string())
        .unwrap_or_else(|_| p.to_string())
}

fn tool_title(name: &str, input: &Value, cwd: &Path) -> String {
    let s = |k: &str| {
        input
            .get(k)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let args = match name {
        "Bash" => s("command"),
        "Read" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => rel(cwd, &s("file_path")),
        "Grep" | "Glob" => s("pattern"),
        "WebFetch" => s("url"),
        "WebSearch" => s("query"),
        "Task" | "Agent" => s("description"),
        "TodoWrite" => "update todos".into(),
        _ => {
            let compact = input.to_string();
            if compact.len() > 80 {
                format!("{}…", &compact[..compact.floor_char_boundary(80)])
            } else {
                compact
            }
        }
    };
    let first_line = args.lines().next().unwrap_or("").to_string();
    format!("{name} {first_line}")
}

fn tool_diff(name: &str, input: &Value, cwd: &Path) -> Option<(String, String, String)> {
    let s = |k: &str| input.get(k).and_then(Value::as_str).map(str::to_string);
    let path = rel(cwd, &s("file_path")?);
    match name {
        "Edit" => Some((
            path,
            s("old_string").unwrap_or_default(),
            s("new_string").unwrap_or_default(),
        )),
        "Write" => Some((path, String::new(), s("content").unwrap_or_default())),
        _ => None,
    }
}

fn result_text(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn parses_transcript() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("s.jsonl");
        let mut f = std::fs::File::create(&p).unwrap();
        let lines = [
            r#"{"type":"user","message":{"role":"user","content":"fix the bug"}}"#,
            r#"{"type":"user","isMeta":true,"message":{"role":"user","content":"<system-reminder>x</system-reminder>"}}"#,
            r#"{"type":"api-request-blob","message":{"content":[{"type":"text","text":"noise"}]}}"#,
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"thinking","thinking":""}]}}"#,
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"Looking."}]}}"#,
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Edit","input":{"file_path":"/w/a.rs","old_string":"x","new_string":"y"}}]}}"#,
            r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"ok","is_error":false}]}}"#,
            r#"{"type":"assistant","isSidechain":true,"message":{"role":"assistant","content":[{"type":"text","text":"subagent"}]}}"#,
        ];
        for l in lines {
            writeln!(f, "{l}").unwrap();
        }
        let items = load(&p, Path::new("/w")).unwrap();
        assert_eq!(items.len(), 3);
        assert_eq!(items[0], HistItem::User("fix the bug".into()));
        assert_eq!(items[1], HistItem::Agent("Looking.".into()));
        match &items[2] {
            HistItem::Tool {
                title,
                output,
                done,
                diff,
                ..
            } => {
                assert_eq!(title, "Edit a.rs");
                assert_eq!(output, "ok");
                assert!(*done);
                assert_eq!(diff.as_ref().unwrap().0, "a.rs");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn find_in_messages() {
        let dir = std::env::temp_dir().join(format!("ferrum-find-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("t.jsonl");
        std::fs::write(
            &p,
            concat!(
                r#"{"type":"user","message":{"content":"<system-reminder>Секрет</system-reminder>"}}"#,
                "\n",
                r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"1","content":"Договір у виводі"}]}}"#,
                "\n",
                r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Перший рядок.\nВідправка Договору на підпис готова."}]}}"#,
                "\n",
            ),
        )
        .unwrap();
        let hit = find(&p, "договору на").unwrap();
        assert!(hit.contains("Відправка Договору на підпис"), "{hit}");
        assert!(!hit.contains('\n'));
        assert!(find(&p, "секрет").is_none());
        assert!(find(&p, "у виводі").is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn slug() {
        assert!(path_for(Path::new("/definitely/not/here"), "x").is_none());
    }

    /// Timing on the largest transcript in `TRANSCRIPTS`, a folder of
    /// `~/.claude/projects`.
    #[test]
    #[ignore]
    fn big_real_transcript() {
        let dir = PathBuf::from(std::env::var("TRANSCRIPTS").unwrap());
        let biggest = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "jsonl"))
            .max_by_key(|e| e.metadata().map(|m| m.len()).unwrap_or(0))
            .unwrap()
            .path();
        let t = std::time::Instant::now();
        let items = load(&biggest, Path::new("/")).unwrap();
        println!(
            "{} items from {:?} in {:?}",
            items.len(),
            biggest.file_name().unwrap(),
            t.elapsed()
        );
    }
}
