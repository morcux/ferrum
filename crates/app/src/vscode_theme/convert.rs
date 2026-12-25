//! Turning a VS Code theme into gpui-component's format.

use super::*;

/// tree-sitter capture -> TextMate scopes to try, in priority order.
const CAPTURES: &[(&str, &[&str])] = &[
    ("attribute", &["entity.other.attribute-name"]),
    (
        "boolean",
        &["constant.language.boolean", "constant.language"],
    ),
    ("comment", &["comment"]),
    ("comment.doc", &["comment.block.documentation", "comment"]),
    (
        "constant",
        &[
            "variable.other.constant",
            "constant.other",
            "constant.language",
        ],
    ),
    (
        "constructor",
        &[
            "entity.name.type.class",
            "support.class",
            "entity.name.type",
        ],
    ),
    ("emphasis", &["markup.italic"]),
    ("emphasis.strong", &["markup.bold"]),
    ("enum", &["entity.name.type.enum", "entity.name.type"]),
    (
        "function",
        &[
            "entity.name.function",
            "support.function",
            "variable.function",
        ],
    ),
    ("keyword", &["keyword.control", "keyword", "storage.type"]),
    ("label", &["entity.name.label"]),
    ("link_text", &["string.other.link", "markup.underline.link"]),
    ("link_uri", &["markup.underline.link"]),
    ("number", &["constant.numeric"]),
    ("operator", &["keyword.operator"]),
    (
        "preproc",
        &["meta.preprocessor", "keyword.control.directive"],
    ),
    (
        "property",
        &[
            "variable.other.property",
            "variable.other.member",
            "support.type.property-name",
            "variable.member",
        ],
    ),
    ("punctuation", &["punctuation"]),
    (
        "punctuation.bracket",
        &["punctuation.section", "punctuation.brackets"],
    ),
    (
        "punctuation.delimiter",
        &["punctuation.separator", "punctuation.terminator"],
    ),
    (
        "punctuation.list_marker",
        &["punctuation.definition.list.begin.markdown", "markup.list"],
    ),
    (
        "punctuation.special",
        &[
            "punctuation.definition.template-expression",
            "punctuation.special",
        ],
    ),
    ("string", &["string"]),
    ("string.escape", &["constant.character.escape"]),
    ("string.regex", &["string.regexp"]),
    ("string.special", &["string.other", "string"]),
    (
        "string.special.symbol",
        &["constant.other.symbol", "string"],
    ),
    ("tag", &["entity.name.tag"]),
    (
        "tag.doctype",
        &["meta.tag.metadata.doctype", "entity.name.tag"],
    ),
    ("text.literal", &["markup.inline.raw", "string"]),
    ("text.code.span", &["markup.inline.raw"]),
    ("title", &["markup.heading", "entity.name.section"]),
    (
        "type",
        &["entity.name.type", "support.type", "support.class"],
    ),
    ("variable", &["variable.other", "variable"]),
    ("variable.special", &["variable.language"]),
    (
        "variant",
        &["variable.other.enummember", "constant.other.enum"],
    ),
];

pub(super) fn syntax(rules: &[Rule]) -> Value {
    let mut out = Map::new();
    for (capture, scopes) in CAPTURES {
        let Some(rule) = scopes.iter().find_map(|s| best_rule(rules, s)) else {
            continue;
        };
        let mut style = Map::new();
        if let Some(fg) = &rule.foreground {
            style.insert("color".into(), json!(fg));
        }
        if let Some(fs) = &rule.font_style {
            if fs.contains("italic") {
                style.insert("font_style".into(), json!("italic"));
            }
            if fs.contains("bold") {
                style.insert("font_weight".into(), json!(700));
            }
        }
        if !style.is_empty() {
            out.insert((*capture).into(), Value::Object(style));
        }
    }
    Value::Object(out)
}

pub(super) fn convert(name: &str, dark: bool, c: &Map<String, Value>, rules: &[Rule]) -> Value {
    // First present key wins.
    let get = |keys: &[&str]| -> Option<Value> {
        keys.iter()
            .find_map(|k| c.get(*k).and_then(Value::as_str))
            .filter(|v| is_hex(v))
            .map(|v| json!(v))
    };
    let mut colors = Map::new();
    let mut set = |key: &str, keys: &[&str]| {
        if let Some(v) = get(keys) {
            colors.insert(key.into(), v);
        }
    };

    let bg: &[&str] = &["editor.background"];
    let fg: &[&str] = &["foreground", "editor.foreground"];
    let border: &[&str] = &[
        "editorGroup.border",
        "sideBar.border",
        "panel.border",
        "contrastBorder",
    ];
    let muted_fg: &[&str] = &[
        "descriptionForeground",
        "tab.inactiveForeground",
        "editorLineNumber.foreground",
    ];
    let hover: &[&str] = &["list.hoverBackground", "input.background"];

    set("background", bg);
    set("foreground", fg);
    set("border", border);
    set("window.border", border);
    set(
        "input.border",
        &["input.border", "editorGroup.border", "sideBar.border"],
    );
    set("ring", &["focusBorder", "list.focusOutline"]);
    set("caret", &["editorCursor.foreground"]);
    set(
        "selection.background",
        &["editor.selectionBackground", "selection.background"],
    );

    set("sidebar.background", &["sideBar.background"]);
    set("sidebar.foreground", &["sideBar.foreground", "foreground"]);
    set("sidebar.border", &["sideBar.border", "editorGroup.border"]);
    set(
        "sidebar.accent.background",
        &["list.activeSelectionBackground", "list.hoverBackground"],
    );
    set(
        "sidebar.accent.foreground",
        &["list.activeSelectionForeground", "foreground"],
    );
    set("sidebar.primary.background", &["button.background"]);
    set("sidebar.primary.foreground", &["button.foreground"]);

    set("title_bar.background", &["titleBar.activeBackground"]);
    set(
        "title_bar.border",
        &["titleBar.border", "editorGroup.border"],
    );
    set("status_bar.background", &["statusBar.background"]);
    set(
        "status_bar.border",
        &["statusBar.border", "editorGroup.border"],
    );

    set("tab_bar.background", &["editorGroupHeader.tabsBackground"]);
    set("tab.background", &["tab.inactiveBackground"]);
    set("tab.foreground", &["tab.inactiveForeground"]);
    set("tab.active.background", &["tab.activeBackground"]);
    set("tab.active.foreground", &["tab.activeForeground"]);

    set("primary.background", &["button.background"]);
    set("primary.foreground", &["button.foreground"]);
    set(
        "primary.hover.background",
        &["button.hoverBackground", "button.background"],
    );
    set("primary.active.background", &["button.background"]);
    set("secondary.background", hover);
    set("secondary.foreground", fg);
    set("secondary.hover.background", hover);
    set(
        "secondary.active.background",
        &["list.activeSelectionBackground", "list.hoverBackground"],
    );
    set(
        "muted.background",
        &["input.background", "list.hoverBackground"],
    );
    set("muted.foreground", muted_fg);
    set("accent.background", hover);
    set("accent.foreground", fg);

    set(
        "popover.background",
        &["editorWidget.background", "dropdown.background"],
    );
    set(
        "popover.foreground",
        &["editorWidget.foreground", "foreground"],
    );
    set("list.background", &["sideBar.background"]);
    set("list.hover.background", hover);
    set(
        "list.active.background",
        &["list.activeSelectionBackground", "list.focusBackground"],
    );
    set("list.active.border", &["list.focusOutline", "focusBorder"]);
    set(
        "list.highlight.foreground",
        &[
            "list.highlightForeground",
            "editorSuggestWidget.highlightForeground",
        ],
    );

    set("link", &["textLink.foreground"]);
    set(
        "link.hover",
        &["textLink.activeForeground", "textLink.foreground"],
    );
    set(
        "link.active",
        &["textLink.activeForeground", "textLink.foreground"],
    );

    set(
        "danger.background",
        &["errorForeground", "editorError.foreground"],
    );
    set("warning.background", &["editorWarning.foreground"]);
    set("info.background", &["editorInfo.foreground"]);
    set(
        "success.background",
        &["terminal.ansiGreen", "editorGutter.addedBackground"],
    );

    set(
        "scrollbar.thumb.background",
        &["scrollbarSlider.background"],
    );
    set(
        "scrollbar.thumb.hover.background",
        &["scrollbarSlider.hoverBackground"],
    );

    for (k, vs) in [
        ("base.red", "terminal.ansiRed"),
        ("base.green", "terminal.ansiGreen"),
        ("base.blue", "terminal.ansiBlue"),
        ("base.yellow", "terminal.ansiYellow"),
        ("base.cyan", "terminal.ansiCyan"),
        ("base.magenta", "terminal.ansiMagenta"),
        ("base.red.light", "terminal.ansiBrightRed"),
        ("base.green.light", "terminal.ansiBrightGreen"),
        ("base.blue.light", "terminal.ansiBrightBlue"),
        ("base.yellow.light", "terminal.ansiBrightYellow"),
        ("base.cyan.light", "terminal.ansiBrightCyan"),
        ("base.magenta.light", "terminal.ansiBrightMagenta"),
    ] {
        set(k, &[vs]);
    }

    let mut highlight = Map::new();
    let mut hset = |key: &str, keys: &[&str]| {
        if let Some(v) = get(keys) {
            highlight.insert(key.into(), v);
        }
    };
    hset("editor.background", bg);
    hset("editor.foreground", &["editor.foreground", "foreground"]);
    hset(
        "editor.active_line.background",
        &["editor.lineHighlightBackground"],
    );
    hset("editor.line_number", &["editorLineNumber.foreground"]);
    hset(
        "editor.active_line_number",
        &["editorLineNumber.activeForeground"],
    );
    hset("editor.invisible", &["editorWhitespace.foreground"]);
    hset(
        "editor.gutter.background",
        &["editorGutter.background", "editor.background"],
    );
    hset(
        "created",
        &[
            "editorGutter.addedBackground",
            "gitDecoration.addedResourceForeground",
        ],
    );
    hset(
        "modified",
        &[
            "editorGutter.modifiedBackground",
            "gitDecoration.modifiedResourceForeground",
        ],
    );
    hset(
        "deleted",
        &[
            "editorGutter.deletedBackground",
            "gitDecoration.deletedResourceForeground",
        ],
    );
    hset("conflict", &["gitDecoration.conflictingResourceForeground"]);
    hset("error", &["editorError.foreground"]);
    hset("warning", &["editorWarning.foreground"]);
    hset("info", &["editorInfo.foreground"]);
    hset("hint", &["editorHint.foreground"]);
    // Diagnostic popovers fill with these: VS Code's are translucent tints
    // meant for inline ranges, so blend them onto the hover widget's
    // background to get an opaque popover.
    let base = [
        "editorHoverWidget.background",
        "editorWidget.background",
        "editor.background",
    ]
    .iter()
    .find_map(|k| c.get(*k).and_then(Value::as_str))
    .unwrap_or("#252526");
    for (key, src) in [
        ("error.background", "editorError.background"),
        ("warning.background", "editorWarning.background"),
        ("info.background", "editorInfo.background"),
    ] {
        if let Some(tint) = c.get(src).and_then(Value::as_str).filter(|v| is_hex(v)) {
            highlight.insert(key.into(), json!(blend_hex(tint, base)));
        }
    }
    highlight.insert("syntax".into(), syntax(rules));

    json!({
        "name": name,
        "mode": if dark { "dark" } else { "light" },
        "colors": colors,
        "highlight": highlight,
    })
}

pub(super) fn editor_colors_from(c: &Map<String, Value>) -> EditorColors {
    let d = EditorColors::default();
    let pick = |keys: &[&str], fallback: Hsla| {
        keys.iter()
            .find_map(|k| c.get(*k).and_then(Value::as_str))
            .and_then(|v| Hsla::parse_hex(v).ok())
            .unwrap_or(fallback)
    };
    EditorColors {
        added: pick(
            &[
                "editorGutter.addedBackground",
                "gitDecoration.addedResourceForeground",
            ],
            d.added,
        ),
        modified: pick(
            &[
                "editorGutter.modifiedBackground",
                "gitDecoration.modifiedResourceForeground",
            ],
            d.modified,
        ),
        deleted: pick(
            &[
                "editorGutter.deletedBackground",
                "gitDecoration.deletedResourceForeground",
            ],
            d.deleted,
        ),
        untracked: pick(&["gitDecoration.untrackedResourceForeground"], d.untracked),
        inserted_bg: pick(
            &[
                "diffEditor.insertedLineBackground",
                "diffEditor.insertedTextBackground",
            ],
            d.inserted_bg,
        ),
        removed_bg: pick(
            &[
                "diffEditor.removedLineBackground",
                "diffEditor.removedTextBackground",
            ],
            d.removed_bg,
        ),
    }
}

/// Composite a (possibly translucent) #rrggbb[aa] color over an opaque base.
pub(super) fn blend_hex(top: &str, base: &str) -> String {
    let parse = |h: &str| -> Option<[f32; 4]> {
        let h = h.trim_start_matches('#');
        let h: String = if h.len() <= 4 {
            h.chars().flat_map(|c| [c, c]).collect()
        } else {
            h.to_string()
        };
        let v = |i: usize| {
            u8::from_str_radix(h.get(i..i + 2)?, 16)
                .ok()
                .map(|x| x as f32 / 255.)
        };
        Some([v(0)?, v(2)?, v(4)?, if h.len() >= 8 { v(6)? } else { 1. }])
    };
    let (Some(t), Some(b)) = (parse(top), parse(base)) else {
        return top.to_string();
    };
    let a = t[3];
    let mix = |i: usize| ((t[i] * a + b[i] * (1. - a)) * 255.).round() as u8;
    format!("#{:02x}{:02x}{:02x}", mix(0), mix(1), mix(2))
}

pub(super) fn is_hex(v: &str) -> bool {
    v.starts_with('#')
        && matches!(v.len(), 4 | 5 | 7 | 9)
        && v[1..].chars().all(|c| c.is_ascii_hexdigit())
}
