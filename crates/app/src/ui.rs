//! Small rendering helpers shared by the VS Code-style views.

use gpui::*;

use crate::vscode_assets::{Glyph, assets};
use crate::vscode_theme::workbench;

/// Workbench color by VS Code key.
pub fn wb(cx: &App, key: &str) -> Hsla {
    workbench(cx).color(key)
}

/// A glyph from an icon font, centered in a `box_size` square.
pub fn glyph(g: &Glyph, font_size: f32, box_size: f32, color: Hsla) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .w(px(box_size))
        .h(px(box_size))
        .font_family(g.family.clone())
        .text_size(px(font_size))
        .line_height(px(box_size))
        .text_color(color)
        .child(g.ch.to_string())
}

/// A codicon (16px, VS Code's UI icon size). Renders an empty box if codicons
/// aren't available so layouts don't shift.
pub fn codicon(cx: &App, name: &str, color: Hsla) -> Div {
    codicon_sized(cx, name, 16., color)
}

pub fn codicon_sized(cx: &App, name: &str, size: f32, color: Hsla) -> Div {
    match assets(cx).codicon(name) {
        Some(g) => glyph(&g, size, size, color),
        None => div().flex_none().w(px(size)).h(px(size)),
    }
}

/// Seti file icon as VS Code draws it: 16px box, glyph at 150% of 13px.
pub fn file_icon(cx: &App, path: &std::path::Path, fallback: Hsla) -> Div {
    match assets(cx).file_icon(path) {
        Some(g) => {
            let color = g.color.unwrap_or(fallback);
            glyph(&g, 19.5, 16., color)
        }
        None => div().flex_none().w(px(16.)).h(px(16.)),
    }
}

/// Uppercase 11px bold section header with a chevron (Explorer / SCM sections).
pub fn section_header(
    cx: &App,
    id: impl Into<ElementId>,
    title: &str,
    expanded: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .h(px(22.))
        .pr(px(8.))
        .bg(wb(cx, "sideBarSectionHeader.background"))
        .text_color(wb(cx, "sideBarSectionHeader.foreground"))
        .text_size(px(11.))
        .font_weight(FontWeight::BOLD)
        .cursor_pointer()
        .child(div().w(px(2.)))
        .child(codicon(
            cx,
            if expanded {
                "chevron-down"
            } else {
                "chevron-right"
            },
            wb(cx, "sideBarSectionHeader.foreground"),
        ))
        .child(div().pl(px(2.)).truncate().child(title.to_uppercase()))
}

/// VS Code count badge (e.g. number of changes).
pub fn badge(cx: &App, n: usize) -> Div {
    div()
        .flex_none()
        .px(px(5.))
        .min_w(px(18.))
        .h(px(18.))
        .rounded(px(9.))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(11.))
        .bg(wb(cx, "badge.background"))
        .text_color(wb(cx, "badge.foreground"))
        .child(n.to_string())
}

/// A key binding written the macOS way: elsewhere `cmd` is `ctrl`, like the
/// same shortcuts in VS Code on Linux.
pub fn bind<A: Action>(keys: &'static str, action: A, context: Option<&str>) -> KeyBinding {
    let keys: &'static str = if cfg!(target_os = "macos") {
        keys
    } else {
        Box::leak(keys.replace("cmd-", "ctrl-").into_boxed_str())
    };
    KeyBinding::new(keys, action, context)
}

/// Whether the platform's shortcut modifier is held: ⌘ on macOS, Ctrl elsewhere.
pub fn secondary(m: &Modifiers) -> bool {
    if cfg!(target_os = "macos") {
        m.platform && !m.control
    } else {
        m.control && !m.platform
    }
}

/// Keycaps of a shortcut hint written the macOS way ("⇧⌘P"): as is on macOS,
/// "Ctrl" "Shift" "P" elsewhere.
pub fn keycaps(hint: &str) -> Vec<String> {
    keycaps_for(hint, cfg!(target_os = "macos"))
}

fn keycaps_for(hint: &str, mac: bool) -> Vec<String> {
    if mac {
        return hint.chars().map(String::from).collect();
    }
    let mut out = Vec::new();
    for chord in hint.split(' ') {
        let (mut ctrl, mut shift, mut alt) = (false, false, false);
        let mut key = String::new();
        for c in chord.chars() {
            match c {
                '⌘' | '⌃' => ctrl = true,
                '⇧' => shift = true,
                '⌥' => alt = true,
                '⏎' => key.push_str("Enter"),
                c => key.push(c),
            }
        }
        out.extend(
            [(ctrl, "Ctrl"), (shift, "Shift"), (alt, "Alt")]
                .into_iter()
                .filter(|m| m.0)
                .map(|m| m.1.to_string()),
        );
        if !key.is_empty() {
            out.push(key);
        }
    }
    out
}

/// A shortcut hint for running text: "⌘⏎" on macOS, "Ctrl+Enter" elsewhere.
pub fn shortcut(hint: &str) -> String {
    if cfg!(target_os = "macos") {
        hint.to_string()
    } else {
        keycaps_for(hint, false).join("+")
    }
}

#[cfg(test)]
mod tests {
    use super::keycaps_for;

    #[test]
    fn keycaps_per_platform() {
        assert_eq!(keycaps_for("⇧⌘P", true), ["⇧", "⌘", "P"]);
        assert_eq!(keycaps_for("⇧⌘P", false), ["Ctrl", "Shift", "P"]);
        assert_eq!(keycaps_for("⌘K ⌘T", false), ["Ctrl", "K", "Ctrl", "T"]);
        assert_eq!(keycaps_for("⇧⌥F12", false), ["Shift", "Alt", "F12"]);
        assert_eq!(keycaps_for("⌃`", false), ["Ctrl", "`"]);
        assert_eq!(keycaps_for("⌘⏎", false).join("+"), "Ctrl+Enter");
    }
}
