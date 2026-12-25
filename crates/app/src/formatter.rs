//! Format Document / Organize Imports / the user's `cmd+s` chains, following
//! VS Code settings (`editor.defaultFormatter`, `[lang]` overrides) and
//! `keybindings.json` (`runCommands` bound to cmd+s per `editorLangId`).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use lsp::LanguageServer;
use lsp::lsp_types as lt;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// code action of this kind ("source.organizeImports[.ruff]"), from `server` if given
    OrganizeImports {
        server: Option<&'static str>,
        kind: &'static str,
    },
    /// format with `server`, or with the language's default formatter
    Format {
        server: Option<&'static str>,
    },
    Save,
    /// any other ferrum command, by its VS Code id
    Command(String),
}

/// A command id from keybindings.json as a step: the format / organize
/// imports / save ids (so a chain waits for each), else any command ferrum
/// has (`known`). None for commands ferrum doesn't have.
pub fn step_for(id: &str, known: impl Fn(&str) -> bool) -> Option<Step> {
    Some(match id {
        "ruff.executeOrganizeImports" => Step::OrganizeImports {
            server: Some("ruff"),
            kind: "source.organizeImports.ruff",
        },
        "ruff.executeFormat" => Step::Format {
            server: Some("ruff"),
        },
        "editor.action.organizeImports" => Step::OrganizeImports {
            server: None,
            kind: "source.organizeImports",
        },
        "editor.action.formatDocument" => Step::Format { server: None },
        "workbench.action.files.save" => Step::Save,
        id if known(id) => Step::Command(id.to_string()),
        _ => return None,
    })
}

#[derive(Clone, Debug, PartialEq)]
pub enum Formatter {
    Lsp(&'static str),
    Prettier,
}

/// `editor.defaultFormatter` for the language ("[python]" overrides first).
pub fn default_formatter(settings: &Value, lang: &str) -> Option<Formatter> {
    let id = settings
        .get(format!("[{lang}]"))
        .and_then(|o| o.get("editor.defaultFormatter"))
        .or_else(|| settings.get("editor.defaultFormatter"))
        .and_then(Value::as_str)?;
    Some(match id {
        "charliermarsh.ruff" => Formatter::Lsp("ruff"),
        "golang.go" => Formatter::Lsp("gopls"),
        "rust-lang.rust-analyzer" => Formatter::Lsp("rust-analyzer"),
        "llvm-vs-code-extensions.vscode-clangd" => Formatter::Lsp("clangd"),
        "esbenp.prettier-vscode" => Formatter::Prettier,
        "vscode.json-language-features" => Formatter::Lsp("json"),
        "vscode.typescript-language-features" => Formatter::Lsp("typescript"),
        "vscode.html-language-features" => Formatter::Lsp("html"),
        "vscode.css-language-features" => Formatter::Lsp("css"),
        _ => return None,
    })
}

pub fn formatting_options(settings: &Value) -> lt::FormattingOptions {
    lt::FormattingOptions {
        tab_size: settings
            .get("editor.tabSize")
            .and_then(Value::as_u64)
            .unwrap_or(4) as u32,
        insert_spaces: settings
            .get("editor.insertSpaces")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        ..Default::default()
    }
}

/// Picks the server for a step: the named one, else the default formatter's,
/// else any attached server that can do it (VS Code's fallback behavior).
pub fn pick<'a>(
    servers: &'a [Arc<LanguageServer>],
    name: Option<&str>,
    can: impl Fn(&lt::ServerCapabilities) -> bool,
) -> Option<&'a Arc<LanguageServer>> {
    match name {
        Some(n) => servers.iter().find(|s| s.config.name == n),
        None => servers.iter().find(|s| can(&s.capabilities)),
    }
}

pub async fn lsp_format(
    server: &LanguageServer,
    path: &Path,
    options: lt::FormattingOptions,
) -> anyhow::Result<Vec<lt::TextEdit>> {
    let edits = server
        .request::<lt::request::Formatting>(lt::DocumentFormattingParams {
            text_document: lt::TextDocumentIdentifier::new(lsp::path_to_uri(path)),
            options,
            work_done_progress_params: Default::default(),
        })
        .await?;
    Ok(edits.unwrap_or_default())
}

pub async fn organize_imports(
    server: &LanguageServer,
    path: &Path,
    kind: &str,
    text: &str,
) -> anyhow::Result<Vec<lt::TextEdit>> {
    let uri = lsp::path_to_uri(path);
    let end = utf16_position(text, text.len());
    let actions = server
        .request::<lt::request::CodeActionRequest>(lt::CodeActionParams {
            text_document: lt::TextDocumentIdentifier::new(uri.clone()),
            range: lt::Range::new(lt::Position::new(0, 0), end),
            context: lt::CodeActionContext {
                diagnostics: vec![],
                only: Some(vec![lt::CodeActionKind::from(kind.to_string())]),
                trigger_kind: Some(lt::CodeActionTriggerKind::INVOKED),
            },
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        })
        .await?
        .unwrap_or_default();
    for a in actions {
        let lt::CodeActionOrCommand::CodeAction(mut action) = a else {
            continue;
        };
        if action.edit.is_none() && action.data.is_some() {
            action = server
                .request::<lt::request::CodeActionResolveRequest>(action)
                .await?;
        }
        if let Some(edit) = action.edit {
            return Ok(edits_for(&edit, &uri));
        }
    }
    Ok(vec![])
}

fn edits_for(edit: &lt::WorkspaceEdit, uri: &lt::Uri) -> Vec<lt::TextEdit> {
    if let Some(changes) = &edit.changes
        && let Some(e) = changes.get(uri)
    {
        return e.clone();
    }
    match &edit.document_changes {
        Some(lt::DocumentChanges::Edits(docs)) => docs
            .iter()
            .filter(|d| d.text_document.uri == *uri)
            .flat_map(|d| {
                d.edits.iter().map(|e| match e {
                    lt::OneOf::Left(t) => t.clone(),
                    lt::OneOf::Right(a) => a.text_edit.clone(),
                })
            })
            .collect(),
        _ => vec![],
    }
}

/// Runs prettier like the VS Code extension: the project's own
/// `node_modules/.bin/prettier` first, else ferrum's. Blocking.
pub fn prettier(path: &Path, text: &str) -> anyhow::Result<String> {
    use std::io::Write;
    let local = path
        .ancestors()
        .skip(1)
        .map(|d| d.join("node_modules/.bin/prettier"))
        .find(|p| p.is_file());
    let bin: PathBuf = local
        .or_else(crate::servers::bundled_prettier)
        .ok_or_else(|| {
            anyhow::anyhow!("prettier not installed (run “Install Language Servers”)")
        })?;
    let mut child = std::process::Command::new(bin)
        .arg("--stdin-filepath")
        .arg(path)
        .current_dir(path.parent().unwrap_or(Path::new("/")))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    child.stdin.take().unwrap().write_all(text.as_bytes())?;
    let out = child.wait_with_output()?;
    anyhow::ensure!(
        out.status.success(),
        "prettier: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(String::from_utf8(out.stdout)?)
}

// ---------- applying edits ----------

/// LSP position (UTF-16 columns) -> byte offset.
pub fn offset_of(text: &str, pos: lt::Position) -> usize {
    let mut line_start = 0;
    for _ in 0..pos.line {
        match text[line_start..].find('\n') {
            Some(i) => line_start += i + 1,
            None => return text.len(),
        }
    }
    let line_end = text[line_start..]
        .find('\n')
        .map_or(text.len(), |i| line_start + i);
    let mut units = 0u32;
    for (i, c) in text[line_start..line_end].char_indices() {
        if units >= pos.character {
            return line_start + i;
        }
        units += c.len_utf16() as u32;
    }
    line_end
}

pub fn utf16_position(text: &str, offset: usize) -> lt::Position {
    let before = &text[..offset.min(text.len())];
    let line = before.matches('\n').count() as u32;
    let ls = before.rfind('\n').map_or(0, |i| i + 1);
    lt::Position::new(
        line,
        before[ls..].chars().map(|c| c.len_utf16() as u32).sum(),
    )
}

/// Text edits -> byte-range replacements, last first (so earlier offsets stay valid).
pub fn to_replacements(
    text: &str,
    edits: &[lt::TextEdit],
) -> Vec<(std::ops::Range<usize>, String)> {
    let mut out: Vec<_> = edits
        .iter()
        .map(|e| {
            (
                offset_of(text, e.range.start)..offset_of(text, e.range.end),
                e.new_text.clone(),
            )
        })
        .collect();
    out.sort_by(|a, b| b.0.start.cmp(&a.0.start).then(b.0.end.cmp(&a.0.end)));
    out
}

/// A whole-document rewrite (prettier) as one minimal replacement, so the
/// cursor and undo history stay sensible.
pub fn diff_replacement(old: &str, new: &str) -> Option<(std::ops::Range<usize>, String)> {
    if old == new {
        return None;
    }
    let prefix = old
        .bytes()
        .zip(new.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    let mut prefix = prefix;
    while !old.is_char_boundary(prefix) || !new.is_char_boundary(prefix) {
        prefix -= 1;
    }
    let max_suffix = (old.len() - prefix).min(new.len() - prefix);
    let mut suffix = old
        .bytes()
        .rev()
        .zip(new.bytes().rev())
        .take(max_suffix)
        .take_while(|(a, b)| a == b)
        .count();
    while !old.is_char_boundary(old.len() - suffix) || !new.is_char_boundary(new.len() - suffix) {
        suffix -= 1;
    }
    Some((
        prefix..old.len() - suffix,
        new[prefix..new.len() - suffix].to_string(),
    ))
}

/// `old` -> `new` as disjoint edits on `old` (byte ranges, ascending): a
/// line diff, each changed block trimmed to the characters that differ. A
/// file changed on disk is applied this way, so what didn't change keeps its
/// place.
pub fn text_edits(old: &str, new: &str) -> Vec<(std::ops::Range<usize>, String)> {
    if old == new {
        return Vec::new();
    }
    let starts = |s: &str| -> Vec<usize> {
        let mut v = vec![0];
        v.extend(s.match_indices('\n').map(|(i, _)| i + 1));
        if *v.last().unwrap() != s.len() {
            v.push(s.len());
        }
        v
    };
    let (old_at, new_at) = (starts(old), starts(new));
    let byte = |at: &[usize], line: usize| at[line.min(at.len() - 1)];
    let mut out = Vec::new();
    for group in similar::TextDiff::from_lines(old, new).grouped_ops(0) {
        let (first, last) = (group.first().unwrap(), group.last().unwrap());
        let o = byte(&old_at, first.old_range().start)..byte(&old_at, last.old_range().end);
        let n = byte(&new_at, first.new_range().start)..byte(&new_at, last.new_range().end);
        if let Some((r, text)) = diff_replacement(&old[o.clone()], &new[n]) {
            out.push((o.start + r.start..o.start + r.end, text));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn line_edits() {
        let apply = |old: &str, edits: Vec<(std::ops::Range<usize>, String)>| {
            let mut s = old.to_string();
            for (r, t) in edits.into_iter().rev() {
                s.replace_range(r, &t);
            }
            s
        };
        for (old, new) in [
            ("a\nb\nc\n", "a\nB\nc\n"),
            ("a\nb\nc\nd\ne\n", "x\na\nb\nd\ne\ny"),
            ("", "hello\n"),
            ("hello\n", ""),
            ("один\nдва\n", "один\nдві\nтри"),
        ] {
            let edits = super::text_edits(old, new);
            assert_eq!(apply(old, edits), new, "{old:?} -> {new:?}");
        }
        // two separate changes stay separate, and only what differs is replaced
        let e = super::text_edits("a\nb\nc\nd\n", "a\nB\nc\nD\n");
        assert_eq!(e, vec![(2..3, "B".to_string()), (6..7, "D".to_string())]);
    }

    use super::*;
    use serde_json::json;

    #[test]
    fn command_ids_to_steps() {
        let known = |id: &str| id == "workbench.action.togglePanel";
        assert_eq!(
            step_for("ruff.executeFormat", known),
            Some(Step::Format {
                server: Some("ruff")
            })
        );
        assert_eq!(
            step_for("workbench.action.files.save", known),
            Some(Step::Save)
        );
        assert_eq!(
            step_for("workbench.action.togglePanel", known),
            Some(Step::Command("workbench.action.togglePanel".into()))
        );
        assert_eq!(
            step_for("editor.action.inlineSuggest.acceptNextLine", known),
            None
        );
    }

    #[test]
    fn default_formatters_from_settings() {
        let s = json!({"editor.defaultFormatter": "charliermarsh.ruff", "[go]": {"editor.defaultFormatter": "golang.go"},
                       "[typescript]": {"editor.defaultFormatter": "esbenp.prettier-vscode"}});
        assert_eq!(
            default_formatter(&s, "python"),
            Some(Formatter::Lsp("ruff"))
        );
        assert_eq!(default_formatter(&s, "go"), Some(Formatter::Lsp("gopls")));
        assert_eq!(
            default_formatter(&s, "typescript"),
            Some(Formatter::Prettier)
        );
    }

    #[test]
    fn utf16_offsets_and_edits() {
        let t = "a = \"привіт\"\nb😀c\n";
        assert_eq!(
            offset_of(t, lt::Position::new(1, 3)),
            "a = \"привіт\"\nb😀".len()
        );
        assert_eq!(
            utf16_position(t, "a = \"привіт\"\nb😀".len()),
            lt::Position::new(1, 3)
        );
        let edits = vec![
            lt::TextEdit::new(
                lt::Range::new(lt::Position::new(0, 0), lt::Position::new(0, 1)),
                "x".into(),
            ),
            lt::TextEdit::new(
                lt::Range::new(lt::Position::new(1, 0), lt::Position::new(1, 1)),
                "y".into(),
            ),
        ];
        let mut s = t.to_string();
        for (r, new) in to_replacements(t, &edits) {
            s.replace_range(r, &new);
        }
        assert_eq!(s, "x = \"привіт\"\ny😀c\n");
        assert_eq!(diff_replacement("abc", "aXc"), Some((1..2, "X".into())));
    }
}

#[cfg(test)]
mod live {
    use super::*;

    /// The user's Python cmd+s chain against a real ruff server.
    #[test]
    #[ignore]
    fn python_save_chain_with_ruff() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = std::env::temp_dir().join(format!("ferrum-fmt-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.py");
        let mut text = "import sys\nimport os\nx=1\nprint(os, sys,x)\n".to_string();
        std::fs::write(&file, &text).unwrap();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let server = rt
            .block_on(lsp::LanguageServer::start(
                lsp::ServerConfig {
                    name: "ruff".into(),
                    command: crate::servers::which("ruff").unwrap(),
                    args: vec!["server".into()],
                    root: dir.clone(),
                    initialization_options: None,
                    settings: serde_json::json!({}),
                    env: Vec::new(),
                },
                tx,
            ))
            .unwrap();
        server.notify::<lt::notification::DidOpenTextDocument>(lt::DidOpenTextDocumentParams {
            text_document: lt::TextDocumentItem::new(
                lsp::path_to_uri(&file),
                "python".into(),
                1,
                text.clone(),
            ),
        });
        let mut version = 1;
        let mut apply = |text: &mut String, edits: Vec<lt::TextEdit>| {
            for (r, new) in to_replacements(text, &edits) {
                text.replace_range(r, &new);
            }
            version += 1;
            server.notify::<lt::notification::DidChangeTextDocument>(
                lt::DidChangeTextDocumentParams {
                    text_document: lt::VersionedTextDocumentIdentifier::new(
                        lsp::path_to_uri(&file),
                        version,
                    ),
                    content_changes: vec![lt::TextDocumentContentChangeEvent {
                        range: None,
                        range_length: None,
                        text: text.clone(),
                    }],
                },
            );
        };
        let edits = rt
            .block_on(organize_imports(
                &server,
                &file,
                "source.organizeImports.ruff",
                &text,
            ))
            .unwrap();
        apply(&mut text, edits);
        let edits = rt
            .block_on(lsp_format(
                &server,
                &file,
                formatting_options(&serde_json::json!({})),
            ))
            .unwrap();
        apply(&mut text, edits);
        println!("{text}");
        assert_eq!(text, "import os\nimport sys\n\nx = 1\nprint(os, sys, x)\n");
        rt.block_on(server.shutdown());
    }
}
