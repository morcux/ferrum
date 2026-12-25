//! Colors of semantic tokens (from language servers).

use super::*;

/// How semantic tokens are colored, as in VS Code: the theme's
/// `semanticTokenColors`, else the TextMate scopes VS Code maps each token
/// type (and modifiers) to, looked up in the theme's `tokenColors`.
pub struct SemanticTheme {
    pub(super) enabled: bool,
    pub(super) rules: Vec<Rule>,
    pub(super) token_colors: Vec<(String, Value)>,
    pub(super) cache: std::sync::Mutex<std::collections::HashMap<String, Option<HighlightStyle>>>,
}

static SEMANTIC: std::sync::RwLock<Option<std::sync::Arc<SemanticTheme>>> =
    std::sync::RwLock::new(None);

pub(super) fn set_semantic_theme(t: SemanticTheme) {
    *SEMANTIC.write().unwrap() = Some(std::sync::Arc::new(t));
}

/// Style for a semantic token named "type.modifier.modifier" (modifiers
/// sorted), or None to keep the tree-sitter color.
pub fn semantic_style(token: &str) -> Option<HighlightStyle> {
    let theme = SEMANTIC.read().unwrap().clone()?;
    if !theme.enabled {
        return None;
    }
    if let Some(hit) = theme.cache.lock().unwrap().get(token) {
        return *hit;
    }
    let style = theme.resolve(token);
    theme.cache.lock().unwrap().insert(token.to_string(), style);
    style
}

pub fn semantic_highlighting_enabled() -> bool {
    SEMANTIC.read().unwrap().as_ref().is_some_and(|t| t.enabled)
}

/// VS Code's default TextMate scopes for semantic tokens
/// (`tokenClassificationRegistry`): (type, required modifiers, scopes).
const SEMANTIC_SCOPES: &[(&str, &[&str], &[&str])] = &[
    (
        "variable",
        &["readonly", "defaultLibrary"],
        &["support.constant"],
    ),
    (
        "property",
        &["readonly", "defaultLibrary"],
        &["support.constant.property"],
    ),
    ("variable", &["readonly"], &["variable.other.constant"]),
    (
        "property",
        &["readonly"],
        &["variable.other.constant.property"],
    ),
    ("type", &["defaultLibrary"], &["support.type"]),
    ("class", &["defaultLibrary"], &["support.class"]),
    ("function", &["defaultLibrary"], &["support.function"]),
    ("variable", &["defaultLibrary"], &["support.variable"]),
    ("comment", &[], &["comment"]),
    ("string", &[], &["string"]),
    ("keyword", &[], &["keyword.control"]),
    ("number", &[], &["constant.numeric"]),
    ("regexp", &[], &["constant.regexp"]),
    ("operator", &[], &["keyword.operator"]),
    ("namespace", &[], &["entity.name.namespace"]),
    ("type", &[], &["entity.name.type", "support.type"]),
    ("struct", &[], &["entity.name.type.struct"]),
    ("class", &[], &["entity.name.type.class", "support.class"]),
    ("interface", &[], &["entity.name.type.interface"]),
    ("enum", &[], &["entity.name.type.enum"]),
    ("typeParameter", &[], &["entity.name.type.parameter"]),
    (
        "function",
        &[],
        &["entity.name.function", "support.function"],
    ),
    (
        "member",
        &[],
        &["entity.name.function.member", "support.function"],
    ),
    (
        "method",
        &[],
        &["entity.name.function.member", "support.function"],
    ),
    ("macro", &[], &["entity.name.function.preprocessor"]),
    (
        "variable",
        &[],
        &["variable.other.readwrite", "entity.name.variable"],
    ),
    ("parameter", &[], &["variable.parameter"]),
    ("property", &[], &["variable.other.property"]),
    ("enumMember", &[], &["variable.other.enummember"]),
    ("event", &[], &["variable.other.event"]),
    (
        "decorator",
        &[],
        &["entity.name.decorator", "entity.name.function"],
    ),
    ("label", &[], &["entity.name.label"]),
    // Python servers (ty, Pylance)
    (
        "selfParameter",
        &[],
        &[
            "variable.parameter.function.language.special.self",
            "variable.language",
            "variable.parameter",
        ],
    ),
    (
        "clsParameter",
        &[],
        &[
            "variable.parameter.function.language.special.cls",
            "variable.language",
            "variable.parameter",
        ],
    ),
    ("builtinConstant", &[], &["constant.language"]),
];

impl SemanticTheme {
    pub(super) fn resolve(&self, token: &str) -> Option<HighlightStyle> {
        let mut parts = token.split('.');
        let ty = parts.next()?;
        let mods: Vec<&str> = parts.collect();
        // semanticTokenColors: the most specific matching selector wins
        let mut best: Option<(usize, &Value)> = None;
        for (sel, v) in &self.token_colors {
            let sel = sel.split(':').next().unwrap_or(sel); // ":language" not supported
            let mut sp = sel.split('.');
            let sty = sp.next().unwrap_or("");
            let smods: Vec<&str> = sp.collect();
            if (sty == "*" || sty == ty) && smods.iter().all(|m| mods.contains(m)) {
                let score = smods.len() * 2 + usize::from(sty != "*");
                if best.is_none_or(|(b, _)| score >= b) {
                    best = Some((score, v));
                }
            }
        }
        if let Some((_, v)) = best {
            return semantic_value_style(v);
        }
        let scopes = SEMANTIC_SCOPES
            .iter()
            .filter(|(t, m, _)| *t == ty && m.iter().all(|x| mods.contains(x)))
            .flat_map(|(_, _, scopes)| scopes.iter());
        for scope in scopes {
            if let Some(rule) = best_rule(&self.rules, scope) {
                return rule_style(rule);
            }
        }
        None
    }
}

/// A `semanticTokenColors` value: "#rrggbb" or {foreground, fontStyle, bold, italic}.
fn semantic_value_style(v: &Value) -> Option<HighlightStyle> {
    let mut style = HighlightStyle::default();
    match v {
        Value::String(c) => style.color = Hsla::parse_hex(c).ok(),
        Value::Object(o) => {
            style.color = o
                .get("foreground")
                .and_then(Value::as_str)
                .and_then(|c| Hsla::parse_hex(c).ok());
            let fs = o.get("fontStyle").and_then(Value::as_str).unwrap_or("");
            if fs.contains("italic") || o.get("italic").and_then(Value::as_bool) == Some(true) {
                style.font_style = Some(gpui::FontStyle::Italic);
            }
            if fs.contains("bold") || o.get("bold").and_then(Value::as_bool) == Some(true) {
                style.font_weight = Some(gpui::FontWeight::BOLD);
            }
        }
        _ => {}
    }
    (style != HighlightStyle::default()).then_some(style)
}
