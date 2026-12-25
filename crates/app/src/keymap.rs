//! User key bindings from VS Code's `keybindings.json`: a key runs a command
//! or a `runCommands` chain, guarded by a `when` clause. Later entries win,
//! as in VS Code. Chords ("cmd+k cmd+s") and `-command` removals are skipped.

use gpui::{Keystroke, Modifiers};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub struct Binding {
    modifiers: Modifiers,
    key: String,
    when: Option<String>,
    /// Command ids in order (one for a plain binding).
    pub commands: Vec<String>,
}

/// What `when` clauses can ask about.
#[derive(Clone, Debug, Default)]
pub struct WhenContext {
    pub editor_focus: bool,
    pub terminal_focus: bool,
    /// VS Code language id of the active file ("python").
    pub lang: String,
    /// Active file name ("main.py").
    pub filename: String,
    /// "Normal" / "Insert" / "Visual" / "VisualLine" with vim on.
    pub vim_mode: Option<&'static str>,
}

pub fn parse(entries: &[Value]) -> Vec<Binding> {
    entries
        .iter()
        .filter_map(|b| {
            let (modifiers, key) = parse_key(b.get("key")?.as_str()?)?;
            let command = b.get("command")?.as_str()?;
            let commands: Vec<String> = if command == "runCommands" {
                b.pointer("/args/commands")?
                    .as_array()?
                    .iter()
                    .filter_map(|c| {
                        c.as_str()
                            .or_else(|| c.get("command").and_then(Value::as_str))
                    })
                    .map(str::to_string)
                    .collect()
            } else {
                vec![command.to_string()]
            };
            let when = b.get("when").and_then(Value::as_str).map(str::to_string);
            (!commands.is_empty() && !command.starts_with('-')).then_some(Binding {
                modifiers,
                key,
                when,
                commands,
            })
        })
        .collect()
}

/// "cmd+shift+p" -> modifiers + key. Off macOS `cmd` is Ctrl, as in the same
/// keybindings.json brought over from a Mac (see `ui::bind`).
fn parse_key(s: &str) -> Option<(Modifiers, String)> {
    let s = s.trim().to_lowercase();
    if s.is_empty() || s.contains(char::is_whitespace) {
        return None; // chord
    }
    // the key itself may be "+": "ctrl++"
    let (mods, key) = match s.strip_suffix("++") {
        Some(m) => (m.to_string(), "+".to_string()),
        None => match s.rsplit_once('+') {
            Some((m, k)) => (m.to_string(), k.to_string()),
            None => (String::new(), s.clone()),
        },
    };
    let mut m = Modifiers::default();
    for part in mods.split('+').filter(|p| !p.is_empty()) {
        match part {
            "ctrl" | "control" => m.control = true,
            "shift" => m.shift = true,
            "alt" | "option" | "opt" => m.alt = true,
            "cmd" | "command" if cfg!(target_os = "macos") => m.platform = true,
            "cmd" | "command" => m.control = true,
            "meta" | "win" | "super" => m.platform = true,
            _ => return None,
        }
    }
    let key = match key.as_str() {
        "esc" => "escape".to_string(),
        "return" => "enter".to_string(),
        "del" => "delete".to_string(),
        "ins" => "insert".to_string(),
        "pgup" => "pageup".to_string(),
        "pgdn" => "pagedown".to_string(),
        _ => key,
    };
    (!key.is_empty()).then_some((m, key))
}

/// Bindings for this keystroke whose `when` holds, highest priority first.
pub fn matching<'a>(
    bindings: &'a [Binding],
    ks: &Keystroke,
    cx: &'a WhenContext,
) -> impl Iterator<Item = &'a Binding> {
    let (m, key) = (ks.modifiers, ks.key.to_lowercase());
    bindings.iter().rev().filter(move |b| {
        b.modifiers == m && b.key == key && b.when.as_deref().is_none_or(|w| when(w, cx))
    })
}

/// VS Code's `when` grammar as far as ferrum has context for it: `||`, `&&`,
/// `!key`, `key`, `key == value`, `key != value`. Keys ferrum doesn't know
/// (extension contexts, `editorHasFormattingProvider` ...) don't block a binding.
pub fn when(expr: &str, cx: &WhenContext) -> bool {
    expr.split("||").any(|all| {
        all.split("&&")
            .all(|clause| clause_holds(clause.trim(), cx))
    })
}

fn clause_holds(clause: &str, cx: &WhenContext) -> bool {
    let unquote = |v: &str| v.trim().trim_matches(['\'', '"']).to_string();
    if let Some((k, v)) = clause.split_once("!=") {
        return text(k.trim(), cx).is_none_or(|t| t != unquote(v));
    }
    if let Some((k, v)) = clause.split_once("==") {
        return text(k.trim(), cx).is_none_or(|t| t == unquote(v));
    }
    match clause.strip_prefix('!') {
        Some(k) => flag(k.trim(), cx).is_none_or(|f| !f),
        None => flag(clause, cx).unwrap_or(true),
    }
}

fn text(key: &str, cx: &WhenContext) -> Option<String> {
    Some(match key {
        "editorLangId" | "resourceLangId" => cx.lang.clone(),
        "resourceFilename" => cx.filename.clone(),
        "resourceExtname" => cx
            .filename
            .rfind('.')
            .filter(|i| *i > 0)
            .map_or(String::new(), |i| cx.filename[i..].to_string()),
        "vim.mode" => cx.vim_mode.unwrap_or_default().to_string(),
        _ => return None,
    })
}

fn flag(key: &str, cx: &WhenContext) -> Option<bool> {
    Some(match key {
        "editorTextFocus" | "editorFocus" | "textInputFocus" => cx.editor_focus,
        "terminalFocus" => cx.terminal_focus,
        "vim.active" => cx.vim_mode.is_some(),
        "isMac" => cfg!(target_os = "macos"),
        "isLinux" => cfg!(target_os = "linux"),
        "isWindows" => cfg!(target_os = "windows"),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cx(lang: &str, editor_focus: bool) -> WhenContext {
        WhenContext {
            editor_focus,
            lang: lang.into(),
            filename: format!("a.{lang}"),
            ..Default::default()
        }
    }

    fn hit(b: &[Binding], key: &'static str, cx: &WhenContext) -> Option<Vec<String>> {
        matching(b, &Keystroke::parse(key).unwrap(), cx)
            .next()
            .map(|b| b.commands.clone())
    }

    #[test]
    fn chains_plain_bindings_and_priority() {
        let b = parse(json!([
            {"key": "cmd+s", "command": "runCommands", "args": {"commands": ["editor.action.formatDocument", "workbench.action.files.save"]}},
            {"key": "cmd+s", "command": "runCommands", "args": {"commands": [
                "ruff.executeFormat", {"command": "workbench.action.files.save"}]},
             "when": "editorTextFocus && editorLangId == python"},
            {"key": "ctrl+shift+/", "command": "editor.action.commentLine", "when": "editorTextFocus"},
            {"key": "cmd+k cmd+s", "command": "x"},
            {"key": "cmd+d", "command": "-editor.action.addSelectionToNextFindMatch"},
        ]).as_array().unwrap());
        assert_eq!(b.len(), 3);
        let save = if cfg!(target_os = "macos") {
            "cmd-s"
        } else {
            "ctrl-s"
        };
        assert_eq!(
            hit(&b, save, &cx("python", true)).unwrap()[0],
            "ruff.executeFormat"
        );
        // the language-specific entry doesn't apply: the general one does
        assert_eq!(
            hit(&b, save, &cx("go", true)).unwrap()[0],
            "editor.action.formatDocument"
        );
        assert_eq!(
            hit(&b, "ctrl-shift-/", &cx("go", true)).unwrap(),
            ["editor.action.commentLine"]
        );
        assert_eq!(hit(&b, "ctrl-shift-/", &cx("go", false)), None);
        assert_eq!(hit(&b, "ctrl-/", &cx("go", true)), None);
    }

    #[test]
    fn when_clauses() {
        let c = WhenContext {
            vim_mode: Some("Normal"),
            ..cx("py", true)
        };
        assert!(when("editorTextFocus && !terminalFocus", &c));
        assert!(when("resourceExtname == .py && vim.mode != 'Insert'", &c));
        assert!(!when("editorLangId == 'go'", &c));
        assert!(when("editorLangId == go || vim.active", &c));
        assert!(!when("terminalFocus", &c));
        // unknown context keys never block
        assert!(when(
            "editorTextFocus && !editorReadonly && someExtension.ready",
            &c
        ));
    }
}
