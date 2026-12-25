//! Glue between the `vim` engine and the gpui-component editor, configured
//! from VSCodeVim settings (`vim.*`).

use std::collections::HashSet;

use gpui::*;
use gpui_component::input::EditorState;
use serde_json::Value;

/// Vim is on when VSCodeVim settings exist (as in the user's VS Code) and
/// `vim.enable`... isn't a thing in VSCodeVim, so `ferrum.vim: false` opts out.
pub fn enabled(settings: &Value) -> bool {
    if settings.get("ferrum.vim").and_then(Value::as_bool) == Some(false) {
        return false;
    }
    let has_vim_settings = settings
        .as_object()
        .is_some_and(|o| o.keys().any(|k| k.starts_with("vim.")));
    let installed = std::env::var_os("HOME")
        .and_then(|h| {
            std::fs::read_dir(std::path::PathBuf::from(h).join(".vscode/extensions")).ok()
        })
        .is_some_and(|d| {
            d.flatten().any(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("vscodevim.vim-")
            })
        });
    has_vim_settings || installed
}

pub struct VimConfig {
    pub engine: vim::Vim,
    /// `vim.handleKeys` entries set to false: never handled by vim.
    pub passthrough: HashSet<String>,
}

pub fn build(settings: &Value) -> VimConfig {
    let mut engine = vim::Vim::new();
    engine.set_use_system_clipboard(
        settings
            .get("vim.useSystemClipboard")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    );
    engine.set_normal_mappings(mappings(
        settings.get("vim.normalModeKeyBindingsNonRecursive"),
    ));
    engine.set_visual_mappings(mappings(
        settings.get("vim.visualModeKeyBindingsNonRecursive"),
    ));
    let passthrough = settings
        .get("vim.handleKeys")
        .and_then(Value::as_object)
        .map(|o| {
            o.iter()
                .filter(|(_, v)| v.as_bool() == Some(false))
                .map(|(k, _)| k.clone())
                .collect()
        })
        .unwrap_or_default();
    VimConfig {
        engine,
        passthrough,
    }
}

fn mappings(v: Option<&Value>) -> Vec<(Vec<String>, Vec<String>)> {
    let keys = |v: Option<&Value>| -> Vec<String> {
        v.and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    };
    v.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|m| (keys(m.get("before")), keys(m.get("after"))))
                .filter(|(b, a)| !b.is_empty() && !a.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// gpui keystroke -> vim key token. None for keys vim never sees (cmd-…).
pub fn token(ks: &Keystroke) -> Option<String> {
    let m = &ks.modifiers;
    if m.platform || m.function {
        return None;
    }
    let named = match ks.key.as_str() {
        "escape" => Some("<Esc>"),
        "enter" => Some("<CR>"),
        "backspace" => Some("<BS>"),
        "tab" => Some("<Tab>"),
        "delete" => Some("<Del>"),
        "left" => Some("<Left>"),
        "right" => Some("<Right>"),
        "up" => Some("<Up>"),
        "down" => Some("<Down>"),
        "home" => Some("<Home>"),
        "end" => Some("<End>"),
        _ => None,
    };
    if m.control {
        let k = named
            .map(|n| n.trim_matches(['<', '>']).to_string())
            .unwrap_or_else(|| ks.key.clone());
        return Some(format!("<C-{k}>"));
    }
    if m.alt && ks.key_char.is_none() {
        return None;
    }
    if let Some(n) = named {
        return Some(n.to_string());
    }
    // key_char reflects shift and the active layout ("$", "A", "й")
    ks.key_char
        .clone()
        .filter(|c| !c.is_empty())
        .or_else(|| (ks.key.chars().count() == 1).then(|| ks.key.clone()))
}

/// The cursor vim should see: block start in normal/visual, caret in insert.
pub fn cursor_for(state: &EditorState, mode: vim::Mode) -> usize {
    match mode {
        vim::Mode::Insert => state.cursor(),
        _ => state.selected_range().start,
    }
}

/// Applies engine effects to the editor. Returns (save, close) requests.
pub fn apply(
    editor: &Entity<EditorState>,
    effects: Vec<vim::Effect>,
    window: &mut Window,
    cx: &mut App,
) -> (bool, bool) {
    let (mut save, mut close) = (false, false);
    for fx in effects {
        match fx {
            vim::Effect::Replace { range, text } => editor.update(cx, |s, cx| {
                s.set_selected_range(range, cx);
                s.replace(text, window, cx);
            }),
            vim::Effect::Cursor(p) => editor.update(cx, |s, cx| {
                // Block cursor: select the character under the cursor.
                let text = s.value();
                let end = text
                    .get(p..)
                    .and_then(|t| t.chars().next())
                    .filter(|c| *c != '\n')
                    .map_or(p, |c| p + c.len_utf8());
                s.set_selected_range_with_direction(p..end, true, cx);
            }),
            vim::Effect::Caret(p) => editor.update(cx, |s, cx| s.set_selected_range(p..p, cx)),
            // the view follows vim's cursor, not the start of the selection
            vim::Effect::Select {
                range,
                reversed,
                head,
            } => editor.update(cx, |s, cx| {
                s.set_selected_range_revealing(range, reversed, head, cx)
            }),
            vim::Effect::Undo => {
                let fh = editor.read(cx).focus_handle(cx);
                fh.dispatch_action(&gpui_component::input::Undo, window, cx);
            }
            vim::Effect::Redo => {
                let fh = editor.read(cx).focus_handle(cx);
                fh.dispatch_action(&gpui_component::input::Redo, window, cx);
            }
            vim::Effect::SetClipboard(t) => cx.write_to_clipboard(ClipboardItem::new_string(t)),
            vim::Effect::Hover => {
                crate::lsp_manager::hover_now();
                editor.update(cx, |s, cx| s.show_hover(window, cx));
            }
            vim::Effect::Definition(p) => {
                // the editor's F12 looks up its caret: put it on the symbol
                // (the block cursor is drawn from the selection start, so
                // nothing moves on screen)
                editor.update(cx, |s, cx| s.set_selected_range(p..p, cx));
                let fh = editor.read(cx).focus_handle(cx);
                fh.dispatch_action(&gpui_component::input::GoToDefinition, window, cx);
            }
            vim::Effect::Save => save = true,
            vim::Effect::Close => close = true,
        }
    }
    (save, close)
}

#[cfg(test)]
mod tests {
    use super::{build, enabled, token};
    use gpui::Keystroke;
    use serde_json::json;

    #[test]
    fn reads_vscodevim_settings() {
        let s = json!({
            "vim.useSystemClipboard": true,
            "vim.handleKeys": {"<C-а>": false, "<C-d>": true},
            "vim.normalModeKeyBindingsNonRecursive": [{"before": ["й"], "after": ["q"]}],
        });
        let c = build(&s);
        assert!(c.passthrough.contains("<C-а>") && !c.passthrough.contains("<C-d>"));
        assert!(enabled(&s));
        assert!(!enabled(&json!({"vim.x": 1, "ferrum.vim": false})));
    }

    #[test]
    fn keystroke_tokens() {
        let t = |s: &'static str| token(&Keystroke::parse(s).unwrap());
        assert_eq!(t("escape").as_deref(), Some("<Esc>"));
        assert_eq!(t("ctrl-r").as_deref(), Some("<C-r>"));
        assert_eq!(t("cmd-s"), None);
    }
}
