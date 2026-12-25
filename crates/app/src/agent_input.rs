//! Composer helpers for the Claude panel, like the VS Code extension's input:
//! `/command` and `@file` completion tokens, building ACP prompt blocks from
//! the text + mentioned files + attached images, and remembering the chosen
//! model / effort / ... across sessions and app restarts.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use agent::schema::{
    self as s, ContentBlock, EmbeddedResource, EmbeddedResourceResource, ImageContent,
    ResourceLink, TextContent, TextResourceContents,
};
use base64::Engine as _;
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TokenKind {
    Slash,
    Mention,
}

/// The completion token ending at `cursor`: `/cmd` as the start of the
/// message, or `@path` anywhere. Returns (kind, start byte of `/`/`@`, query).
pub fn token_at(text: &str, cursor: usize) -> Option<(TokenKind, usize, String)> {
    let cursor = cursor.min(text.len());
    if !text.is_char_boundary(cursor) {
        return None;
    }
    let before = &text[..cursor];
    let start = before
        .char_indices()
        .rev()
        .find(|(_, c)| c.is_whitespace())
        .map_or(0, |(i, c)| i + c.len_utf8());
    let tok = &before[start..];
    if let Some(q) = tok.strip_prefix('/') {
        return (start == 0).then(|| (TokenKind::Slash, start, q.to_string()));
    }
    tok.strip_prefix('@')
        .map(|q| (TokenKind::Mention, start, q.to_string()))
}

/// Files/folders referenced as `@rel/path` in the message (existing ones only).
#[derive(Debug, PartialEq)]
pub struct Mention {
    pub path: PathBuf,
    pub lines: Option<(usize, usize)>,
}

pub fn mentions(text: &str, root: &Path) -> Vec<Mention> {
    let mut out: Vec<Mention> = Vec::new();
    for tok in text.split_whitespace() {
        let Some(rel) = tok.strip_prefix('@') else {
            continue;
        };
        let rel = rel.trim_end_matches([',', '.', ';', ':', ')', '!', '?', '"', '\'']);
        if rel.is_empty() {
            continue;
        }
        let (rel, lines) = match rel.rsplit_once("#L") {
            Some((file, range)) => (file, parse_lines(range)),
            None => (rel, None),
        };
        let path = root.join(rel);
        let m = Mention { path, lines };
        if m.path.exists() && !out.contains(&m) {
            out.push(m);
        }
    }
    out
}

fn parse_lines(range: &str) -> Option<(usize, usize)> {
    let (a, b) = range.split_once('-').unwrap_or((range, range));
    let a: usize = a.parse().ok()?;
    let b: usize = b.trim_start_matches('L').parse().ok()?;
    (a >= 1 && b >= a).then_some((a, b))
}

/// `@path#L10-30` for a selection (path relative to `root` when inside it).
pub fn mention_text(path: &Path, root: &Path, lines: Option<(usize, usize)>) -> String {
    let shown = path
        .strip_prefix(root)
        .unwrap_or(path)
        .display()
        .to_string();
    match lines {
        Some((a, b)) if a == b => format!("@{shown}#L{a}"),
        Some((a, b)) => format!("@{shown}#L{a}-{b}"),
        None => format!("@{shown}"),
    }
}

/// An image pasted or dropped into the input.
pub struct Attachment {
    pub image: Arc<gpui::Image>,
    pub name: String,
}

pub fn image_format(path: &Path) -> Option<gpui::ImageFormat> {
    use gpui::ImageFormat as F;
    Some(
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "png" => F::Png,
            "jpg" | "jpeg" => F::Jpeg,
            "gif" => F::Gif,
            "webp" => F::Webp,
            _ => return None,
        },
    )
}

pub fn image_from_path(path: &Path) -> Option<Attachment> {
    let format = image_format(path)?;
    let bytes = std::fs::read(path).ok()?;
    let name = path.file_name()?.to_string_lossy().into_owned();
    Some(Attachment {
        image: Arc::new(gpui::Image::from_bytes(format, bytes)),
        name,
    })
}

/// Embedded file content is capped like the extension's mentions; larger or
/// binary files (and folders) are sent as links Claude can read itself.
const MAX_EMBED: u64 = 256 * 1024;

fn file_block(m: &Mention) -> ContentBlock {
    let path = m.path.as_path();
    if let Some((a, b)) = m.lines
        && let Ok(text) = std::fs::read_to_string(path)
    {
        let part: Vec<&str> = text.lines().skip(a - 1).take(b - a + 1).collect();
        let uri = format!("{}#L{a}-{b}", lsp::path_to_uri(path).as_str());
        return ContentBlock::Resource(EmbeddedResource::new(
            EmbeddedResourceResource::TextResourceContents(TextResourceContents::new(
                part.join("\n"),
                uri,
            )),
        ));
    }
    let uri = lsp::path_to_uri(path).to_string();
    let small = std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= MAX_EMBED);
    if small && let Ok(text) = std::fs::read_to_string(path) {
        return ContentBlock::Resource(EmbeddedResource::new(
            EmbeddedResourceResource::TextResourceContents(TextResourceContents::new(text, uri)),
        ));
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    ContentBlock::ResourceLink(ResourceLink::new(name, uri))
}

/// The prompt as ACP blocks: the text first (slash commands must lead), then
/// mentioned files, then images.
pub fn prompt_blocks(text: &str, root: &Path, images: &[Attachment]) -> Vec<ContentBlock> {
    let mut blocks = Vec::new();
    if !text.trim().is_empty() {
        blocks.push(ContentBlock::Text(TextContent::new(text)));
    }
    blocks.extend(mentions(text, root).iter().map(file_block));
    for a in images {
        let data = base64::engine::general_purpose::STANDARD.encode(&a.image.bytes);
        blocks.push(ContentBlock::Image(ImageContent::new(
            data,
            a.image.format.mime_type(),
        )));
    }
    blocks
}

/// Choices of select options, flattening groups: (value, name, description).
pub fn select_values(sel: &s::SessionConfigSelect) -> Vec<(String, String, Option<String>)> {
    let row = |o: &s::SessionConfigSelectOption| {
        (o.value.to_string(), o.name.clone(), o.description.clone())
    };
    match &sel.options {
        s::SessionConfigSelectOptions::Ungrouped(v) => v.iter().map(row).collect(),
        s::SessionConfigSelectOptions::Grouped(g) => {
            g.iter().flat_map(|g| g.options.iter().map(row)).collect()
        }
        _ => Vec::new(),
    }
}

// ---------- forms (AskUserQuestion) ----------

/// One field of an `elicitation/create` form: a single/multi select
/// (Claude's AskUserQuestion), optionally with a free-text "Other" box, or a
/// plain text field (no options).
#[derive(Clone, Debug, PartialEq)]
pub struct FormField {
    pub key: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub multi: bool,
    /// (value, label, description)
    pub options: Vec<(String, String, Option<String>)>,
    /// key of the companion free-text field (`<key>_custom`), or the field
    /// itself when it has no options
    pub text_key: Option<String>,
}

fn options_of(v: &Value) -> Vec<(String, String, Option<String>)> {
    if let Some(list) = v
        .get("oneOf")
        .or_else(|| v.get("anyOf"))
        .and_then(Value::as_array)
    {
        return list
            .iter()
            .filter_map(|o| {
                let value = o.get("const").and_then(Value::as_str)?.to_string();
                let label = o
                    .get("title")
                    .and_then(Value::as_str)
                    .map_or_else(|| value.clone(), str::to_string);
                let desc = o
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                Some((value, label, desc))
            })
            .collect();
    }
    v.get("enum")
        .and_then(Value::as_array)
        .map(|l| {
            l.iter()
                .filter_map(Value::as_str)
                .map(|s| (s.to_string(), s.to_string(), None))
                .collect()
        })
        .unwrap_or_default()
}

/// The fields of a form's `requestedSchema`, in key order.
pub fn form_fields(schema: &Value) -> Vec<FormField> {
    let Some(props) = schema.get("properties").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut keys: Vec<&String> = props.keys().collect();
    // question_2 before question_10
    keys.sort_by_key(|a| natural_key(a));
    let mut out = Vec::new();
    for key in keys {
        let v = &props[key];
        if let Some(base) = key.strip_suffix("_custom")
            && props.contains_key(base)
        {
            continue; // shown under its question
        }
        let multi = v.get("type").and_then(Value::as_str) == Some("array");
        let options = if multi {
            v.get("items").map(options_of).unwrap_or_default()
        } else {
            options_of(v)
        };
        let custom = format!("{key}_custom");
        let text_key = if props.contains_key(&custom) {
            Some(custom)
        } else if options.is_empty() {
            Some(key.clone())
        } else {
            None
        };
        out.push(FormField {
            key: key.clone(),
            title: v.get("title").and_then(Value::as_str).map(str::to_string),
            description: v
                .get("description")
                .and_then(Value::as_str)
                .map(str::to_string),
            multi,
            options,
            text_key,
        });
    }
    out
}

fn natural_key(s: &str) -> (String, u64, String) {
    let digits_at = s.find(|c: char| c.is_ascii_digit()).unwrap_or(s.len());
    let rest = &s[digits_at..];
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    (
        s[..digits_at].to_string(),
        rest[..end].parse().unwrap_or(0),
        rest[end..].to_string(),
    )
}

/// The accepted form's content: picked option values and typed texts.
pub fn form_answer(fields: &[FormField], picks: &[Vec<usize>], texts: &[String]) -> Value {
    let mut content = serde_json::Map::new();
    for (i, f) in fields.iter().enumerate() {
        let chosen: Vec<&str> = picks
            .get(i)
            .into_iter()
            .flatten()
            .filter_map(|&ix| f.options.get(ix).map(|o| o.0.as_str()))
            .collect();
        if f.multi {
            if !chosen.is_empty() {
                content.insert(f.key.clone(), chosen.into());
            }
        } else if let Some(first) = chosen.first() {
            content.insert(f.key.clone(), (*first).into());
        }
        if let (Some(k), Some(t)) = (&f.text_key, texts.get(i))
            && !t.trim().is_empty()
        {
            content.insert(k.clone(), t.trim().into());
        }
    }
    serde_json::json!({ "action": "accept", "content": content })
}

/// "Header: Choice" lines shown on an answered question card.
pub fn form_summary(fields: &[FormField], picks: &[Vec<usize>], texts: &[String]) -> String {
    let mut lines = Vec::new();
    for (i, f) in fields.iter().enumerate() {
        let mut parts: Vec<String> = picks
            .get(i)
            .into_iter()
            .flatten()
            .filter_map(|&ix| f.options.get(ix).map(|o| o.1.clone()))
            .collect();
        if let Some(t) = texts.get(i).filter(|t| !t.trim().is_empty()) {
            parts.push(t.trim().to_string());
        }
        let answer = if parts.is_empty() {
            "—".to_string()
        } else {
            parts.join(", ")
        };
        match &f.title {
            Some(t) => lines.push(format!("{t}: {answer}")),
            None => lines.push(answer),
        }
    }
    lines.join("\n")
}

// ---------- notification hooks ----------

/// Commands of the user's Claude Code `Notification` hooks
/// (`~/.claude/settings.json`, `hooks.Notification[].hooks[].command`).
pub fn notification_hooks(settings: &Value) -> Vec<String> {
    settings
        .pointer("/hooks/Notification")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|m| m.get("hooks").and_then(Value::as_array))
        .flatten()
        .filter(|h| h.get("type").and_then(Value::as_str).unwrap_or("command") == "command")
        .filter_map(|h| h.get("command").and_then(Value::as_str).map(str::to_string))
        .collect()
}

/// Runs them with the hook JSON on stdin (blocking; call off the UI thread).
/// `FERRUM_NOTIFY=1` tells a hook the event comes from ferrum itself.
pub fn run_notification_hooks(input: &Value, cwd: &Path) {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let Some(settings) = std::fs::read_to_string(home.join(".claude/settings.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
    else {
        return;
    };
    for command in notification_hooks(&settings) {
        let command = match command.strip_prefix("~/") {
            Some(rest) => format!("{}/{rest}", home.display()),
            None => command,
        };
        let Ok(mut child) = std::process::Command::new("/bin/sh")
            .args(["-c", &command])
            .current_dir(cwd)
            .env("FERRUM_NOTIFY", "1")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
        else {
            continue;
        };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = std::io::Write::write_all(&mut stdin, input.to_string().as_bytes());
        }
        let _ = child.wait();
    }
}

// ---------- remembered options (~/.config/ferrum/claude.json) ----------

fn prefs_path() -> PathBuf {
    crate::config::dir().join("claude.json")
}

fn read_prefs() -> serde_json::Map<String, Value> {
    std::fs::read_to_string(prefs_path())
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.get("options").and_then(Value::as_object).cloned())
        .unwrap_or_default()
}

/// Options the user picked before (model, effort, ...).
pub fn load_prefs() -> Vec<(s::SessionConfigId, s::SessionConfigOptionValue)> {
    read_prefs()
        .into_iter()
        .filter_map(|(id, v)| {
            Some((
                s::SessionConfigId::from(id),
                serde_json::from_value(v).ok()?,
            ))
        })
        .collect()
}

pub fn save_pref(id: &s::SessionConfigId, value: &s::SessionConfigOptionValue) {
    let mut prefs = read_prefs();
    let Ok(v) = serde_json::to_value(value) else {
        return;
    };
    prefs.insert(id.to_string(), v);
    let _ = std::fs::create_dir_all(crate::config::dir());
    if let Ok(json) = serde_json::to_string_pretty(&serde_json::json!({ "options": prefs })) {
        let _ = std::fs::write(prefs_path(), json);
    }
}

#[cfg(test)]
mod tests {
    use super::{Mention, TokenKind, mention_text, mentions, token_at};

    #[test]
    fn tokens() {
        assert_eq!(
            token_at("/comp", 5),
            Some((TokenKind::Slash, 0, "comp".into()))
        );
        assert_eq!(token_at("hi /comp", 8), None);
        assert_eq!(
            token_at("look at @src/ma", 15),
            Some((TokenKind::Mention, 8, "src/ma".into()))
        );
        assert_eq!(
            token_at("@", 1),
            Some((TokenKind::Mention, 0, String::new()))
        );
        assert_eq!(
            token_at("привіт @фа", "привіт @фа".len()),
            Some((TokenKind::Mention, "привіт ".len(), "фа".into()))
        );
        assert_eq!(token_at("plain", 5), None);
    }

    #[test]
    fn ask_user_question_form() {
        use super::{form_answer, form_fields, form_summary};
        // the shape claude-agent-acp sends for AskUserQuestion
        let schema = serde_json::json!({
            "type": "object",
            "properties": {
                "question_0": { "type": "string", "title": "Library", "oneOf": [
                    { "const": "a", "title": "Alpha", "description": "first" },
                    { "const": "b", "title": "Beta" } ] },
                "question_0_custom": { "type": "string", "title": "Other" },
                "question_1": { "type": "array", "title": "Features",
                    "items": { "anyOf": [ { "const": "x", "title": "X" }, { "const": "y", "title": "Y" } ] } },
                "question_1_custom": { "type": "string", "title": "Other" },
                "note": { "type": "string", "title": "Note" }
            }
        });
        let f = form_fields(&schema);
        assert_eq!(
            f.iter().map(|f| f.key.as_str()).collect::<Vec<_>>(),
            vec!["note", "question_0", "question_1"]
        );
        assert_eq!(
            f[1].options[0],
            ("a".into(), "Alpha".into(), Some("first".into()))
        );
        assert_eq!(f[1].text_key.as_deref(), Some("question_0_custom"));
        assert!(f[2].multi);
        assert_eq!(f[0].text_key.as_deref(), Some("note"));
        let picks = vec![vec![], vec![1], vec![0, 1]];
        let texts = vec!["hi".to_string(), String::new(), " more ".to_string()];
        let a = form_answer(&f, &picks, &texts);
        assert_eq!(a["action"], "accept");
        assert_eq!(a["content"]["question_0"], "b");
        assert_eq!(a["content"]["question_1"], serde_json::json!(["x", "y"]));
        assert_eq!(a["content"]["question_1_custom"], "more");
        assert_eq!(a["content"]["note"], "hi");
        assert!(a["content"].get("question_0_custom").is_none());
        assert_eq!(
            form_summary(&f, &picks, &texts),
            "Note: hi\nLibrary: Beta\nFeatures: X, Y, more"
        );
    }

    #[test]
    fn reads_notification_hooks() {
        let s = serde_json::json!({"hooks": {
            "Notification": [{"hooks": [{"type": "command", "command": "~/.claude/hooks/notify.sh"}]}],
            "Stop": [{"hooks": [{"type": "command", "command": "other"}]}]
        }});
        assert_eq!(
            super::notification_hooks(&s),
            vec!["~/.claude/hooks/notify.sh".to_string()]
        );
        assert!(super::notification_hooks(&serde_json::json!({})).is_empty());
    }

    #[test]
    fn finds_mentions() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.rs"), "fn main() {}").unwrap();
        let m = mentions("check @a.rs, and @missing.rs @a.rs#L2-4", dir.path());
        assert_eq!(
            m,
            vec![
                Mention {
                    path: dir.path().join("a.rs"),
                    lines: None
                },
                Mention {
                    path: dir.path().join("a.rs"),
                    lines: Some((2, 4))
                },
            ]
        );
        assert_eq!(
            mention_text(&dir.path().join("a.rs"), dir.path(), Some((3, 3))),
            "@a.rs#L3"
        );
    }
}
