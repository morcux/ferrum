//! Imports the user's current VS Code color theme and editor font, converting
//! them to a gpui-component `ThemeConfig`.
//!
//! VS Code workbench colors map to gpui-component UI colors; TextMate
//! `tokenColors` map to tree-sitter highlight captures.

mod convert;
mod defaults;
mod semantic;
mod sources;

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{App, Global, HighlightStyle, Hsla};
use gpui_component::{Colorize as _, Theme, ThemeConfig, ThemeMode};
use serde_json::{Map, Value, json};

use convert::{convert, editor_colors_from, is_hex};
use defaults::DEFAULTS;
use semantic::set_semantic_theme;
pub use semantic::{SemanticTheme, semantic_highlighting_enabled, semantic_style};
pub use sources::{current_theme_name, list_themes, save_theme_choice};
use sources::{find_theme, read_semantic, read_theme};

/// Colors ferrum uses directly (git gutter, CHANGES list, chat diffs).
#[derive(Clone)]
pub struct EditorColors {
    pub added: Hsla,
    pub modified: Hsla,
    pub deleted: Hsla,
    pub untracked: Hsla,
    pub inserted_bg: Hsla,
    pub removed_bg: Hsla,
}

impl Global for EditorColors {}

impl Default for EditorColors {
    fn default() -> Self {
        Self {
            added: gpui::hsla(0.36, 0.55, 0.45, 1.),
            modified: gpui::hsla(0.58, 0.65, 0.55, 1.),
            deleted: gpui::hsla(0.0, 0.65, 0.55, 1.),
            untracked: gpui::hsla(0.36, 0.55, 0.45, 1.),
            inserted_bg: gpui::hsla(0.33, 0.6, 0.45, 0.18),
            removed_bg: gpui::hsla(0.0, 0.6, 0.5, 0.18),
        }
    }
}

/// Raw VS Code workbench colors (theme + colorCustomizations) and settings,
/// with VS Code's own defaults for keys the theme doesn't define.
#[derive(Default)]
pub struct Workbench {
    colors: std::collections::HashMap<String, Hsla>,
    settings: Value,
}

impl Global for Workbench {}

pub fn workbench(cx: &App) -> &Workbench {
    static EMPTY: std::sync::OnceLock<Workbench> = std::sync::OnceLock::new();
    cx.try_global::<Workbench>()
        .unwrap_or_else(|| EMPTY.get_or_init(Workbench::default))
}

impl Workbench {
    /// A workbench color by VS Code key (e.g. "list.hoverBackground").
    pub fn color(&self, key: &str) -> Hsla {
        let mut key = key;
        for _ in 0..8 {
            if let Some(c) = self.colors.get(key) {
                return *c;
            }
            match DEFAULTS.iter().find(|(k, _)| *k == key) {
                Some((_, v)) if v.starts_with('=') => key = &v[1..],
                Some((_, v)) => return Hsla::parse_hex(v).unwrap_or_default(),
                None => break,
            }
        }
        gpui::transparent_black()
    }

    pub fn settings(&self) -> &Value {
        &self.settings
    }

    pub fn setting_str(&self, key: &str) -> Option<&str> {
        self.settings.get(key).and_then(Value::as_str)
    }

    pub fn setting_f64(&self, key: &str) -> Option<f64> {
        self.settings.get(key).and_then(Value::as_f64)
    }
}

pub fn editor_colors(cx: &App) -> EditorColors {
    cx.try_global::<EditorColors>().cloned().unwrap_or_default()
}

/// Loads the VS Code theme and applies it. Falls back to the default dark theme.
pub fn apply(cx: &mut App) {
    apply_theme(None, cx);
}

/// Applies color theme `name` (a preview in the theme picker), or the one in
/// settings, and redraws every window.
pub fn apply_theme(name: Option<&str>, cx: &mut App) {
    apply_loaded(load(name), cx);
    cx.refresh_windows();
}

fn apply_loaded(loaded: anyhow::Result<Imported>, cx: &mut App) {
    match loaded {
        Ok(imported) => {
            let mono = imported
                .font_family
                .as_deref()
                .and_then(|f| resolve_font(f, cx));
            eprintln!("[theme] {} (font: {:?})", imported.config["name"], mono);
            let mut cfg = imported.config;
            // VS Code's workbench UI font on macOS: system font, 13px.
            cfg["font.family"] = json!(".SystemUIFont");
            cfg["font.size"] = json!(13.0);
            cfg["radius"] = json!(2);
            // editor.renderLineHighlight: "none" | "gutter" -> no line background.
            let lh = imported
                .workbench
                .setting_str("editor.renderLineHighlight")
                .unwrap_or("line");
            if matches!(lh, "none" | "gutter") {
                cfg["highlight"]["editor.active_line.background"] = json!("#00000000");
            }
            if let Some(family) = mono {
                cfg["mono_font.family"] = json!(family);
            }
            if let Some(size) = imported.font_size {
                cfg["mono_font.size"] = json!(size);
            }
            match serde_json::from_value::<ThemeConfig>(cfg) {
                Ok(config) => {
                    let mode = config.mode;
                    Theme::global_mut(cx).apply_config(&Rc::new(config));
                    Theme::change(mode, None, cx);
                    cx.set_global(imported.colors);
                    cx.set_global(imported.workbench);
                }
                Err(e) => {
                    eprintln!("[theme] invalid converted theme: {e}");
                    Theme::change(ThemeMode::Dark, None, cx);
                }
            }
        }
        Err(e) => {
            eprintln!("[theme] VS Code theme not imported: {e}");
            Theme::change(ThemeMode::Dark, None, cx);
        }
    }
}

struct Imported {
    config: Value,
    colors: EditorColors,
    font_family: Option<String>,
    font_size: Option<f64>,
    workbench: Workbench,
}

/// Everything ferrum needs from VS Code, in a self-contained form that can be
/// saved and reused on machines without VS Code.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Snapshot {
    theme_name: String,
    dark: bool,
    colors: Map<String, Value>,
    rules: Vec<Rule>,
    settings: Value,
    /// The theme's `semanticHighlighting` (VS Code's default for
    /// `editor.semanticHighlighting.enabled` is "configuredByTheme").
    #[serde(default)]
    semantic_highlighting: Option<bool>,
    /// The theme's `semanticTokenColors`: selector -> color or style.
    #[serde(default)]
    semantic_token_colors: Map<String, Value>,
}

/// Bundled fallback: VS Code's built-in "Dark Modern" (MIT).
const BUNDLED_THEME: &str = include_str!("../assets/theme-dark-modern.json");

pub fn snapshot_path() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("HOME")?).join(".config/ferrum/vscode-snapshot.json"))
}

/// Live VS Code first (and refresh the saved snapshot), then the saved
/// snapshot, then the bundled default theme.
/// Settings come from ferrum's own `settings.json` (imported from VS Code on
/// first run). The theme is resolved from VS Code if it's still installed
/// (refreshing ferrum's copy), else from ferrum's copy, else the bundled one.
fn load(name: Option<&str>) -> anyhow::Result<Imported> {
    let _ = crate::config::import_from_vscode(false);
    let settings = crate::config::settings();
    let theme_name = name
        .or_else(|| settings.get("workbench.colorTheme").and_then(Value::as_str))
        .unwrap_or("Default Dark Modern")
        .to_string();
    let copy = crate::config::theme_path(&theme_name);
    let mut snap = match snapshot_for_theme(&theme_name) {
        Ok(snap) => {
            let _ = std::fs::create_dir_all(copy.parent().unwrap());
            let _ = std::fs::write(&copy, serde_json::to_string_pretty(&snap)?);
            snap
        }
        Err(_) => {
            let saved = std::fs::read_to_string(&copy)
                .ok()
                // older ferrum versions kept one snapshot file
                .or_else(|| snapshot_path().and_then(|p| std::fs::read_to_string(p).ok()));
            match saved.and_then(|t| serde_json::from_str::<Snapshot>(&t).ok()) {
                Some(s) => s,
                None => {
                    eprintln!("[theme] {theme_name:?} not found; using bundled Dark Modern");
                    let mut s: Snapshot = serde_json::from_str(BUNDLED_THEME)?;
                    s.semantic_highlighting.get_or_insert(true); // Dark Modern has it on
                    s
                }
            }
        }
    };

    // workbench.colorCustomizations: global keys + "[Theme Name]" scoped keys.
    if let Some(custom) = settings
        .get("workbench.colorCustomizations")
        .and_then(Value::as_object)
    {
        for (k, v) in custom {
            if !k.starts_with('[') {
                snap.colors.insert(k.clone(), v.clone());
            }
        }
        if let Some(scoped) = custom
            .get(&format!("[{theme_name}]"))
            .and_then(Value::as_object)
        {
            snap.colors.extend(scoped.clone());
        }
    }
    snap.settings = settings;
    Ok(imported(snap))
}

/// A theme by name with no user settings (used to build the bundled fallback).
pub fn snapshot_for_theme(theme_name: &str) -> anyhow::Result<Snapshot> {
    let (theme_path, ui_theme) =
        find_theme(theme_name).ok_or_else(|| anyhow::anyhow!("theme {theme_name:?} not found"))?;
    let (colors, rules) = read_theme(&theme_path, 0)?;
    let (semantic_highlighting, semantic_token_colors) = read_semantic(&theme_path, 0);
    Ok(Snapshot {
        theme_name: theme_name.to_string(),
        dark: !matches!(ui_theme.as_str(), "vs" | "hc-light"),
        colors,
        rules,
        settings: Value::Object(Map::new()),
        semantic_highlighting,
        semantic_token_colors,
    })
}

fn imported(snap: Snapshot) -> Imported {
    let enabled = match snap.settings.get("editor.semanticHighlighting.enabled") {
        Some(Value::Bool(b)) => *b,
        _ => snap.semantic_highlighting.unwrap_or(false), // "configuredByTheme"
    };
    set_semantic_theme(SemanticTheme {
        enabled,
        rules: snap
            .rules
            .iter()
            .map(|r| Rule {
                selector: r.selector.clone(),
                foreground: r.foreground.clone(),
                font_style: r.font_style.clone(),
            })
            .collect(),
        token_colors: snap
            .semantic_token_colors
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        cache: Default::default(),
    });
    let font_family = snap
        .settings
        .get("editor.fontFamily")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let font_size = snap.settings.get("editor.fontSize").and_then(Value::as_f64);
    let parsed = snap
        .colors
        .iter()
        .filter_map(|(k, v)| {
            Some((
                k.clone(),
                Hsla::parse_hex(v.as_str().filter(|v| is_hex(v))?).ok()?,
            ))
        })
        .collect();
    Imported {
        config: convert(&snap.theme_name, snap.dark, &snap.colors, &snap.rules),
        colors: editor_colors_from(&snap.colors),
        font_family,
        font_size,
        workbench: Workbench {
            colors: parsed,
            settings: snap.settings,
        },
    }
}

/// A TextMate token color rule: one selector and its settings.
#[derive(serde::Serialize, serde::Deserialize)]
struct Rule {
    selector: String,
    foreground: Option<String>,
    font_style: Option<String>,
}

fn rule_style(rule: &Rule) -> Option<HighlightStyle> {
    let mut style = HighlightStyle {
        color: rule
            .foreground
            .as_deref()
            .and_then(|c| Hsla::parse_hex(c).ok()),
        ..Default::default()
    };
    if let Some(fs) = &rule.font_style {
        if fs.contains("italic") {
            style.font_style = Some(gpui::FontStyle::Italic);
        }
        if fs.contains("bold") {
            style.font_weight = Some(gpui::FontWeight::BOLD);
        }
    }
    (style != HighlightStyle::default()).then_some(style)
}

/// Best rule for a target scope, VS Code-style: the selector must be a
/// dot-boundary prefix of the scope; longer (more specific) wins, later wins ties.
fn best_rule<'a>(rules: &'a [Rule], scope: &str) -> Option<&'a Rule> {
    let mut best: Option<&Rule> = None;
    for r in rules {
        let matches = scope == r.selector
            || (scope.starts_with(&r.selector)
                && scope.as_bytes().get(r.selector.len()) == Some(&b'.'));
        if matches && best.is_none_or(|b| r.selector.len() >= b.selector.len()) {
            best = Some(r);
        }
    }
    best
}

/// Picks the first font from a CSS-like font list that exists on the system,
/// matching exact names first, then by normalized prefix ("JetBrains Mono NL"
/// finds "JetBrainsMonoNL Nerd Font").
fn resolve_font(list: &str, cx: &App) -> Option<String> {
    let installed = cx.text_system().all_font_names();
    let norm = |s: &str| {
        s.chars()
            .filter(|c| c.is_alphanumeric())
            .collect::<String>()
            .to_lowercase()
    };
    for want in list
        .split(',')
        .map(|f| f.trim().trim_matches(['\'', '"']).trim())
    {
        if want.is_empty() || matches!(want, "monospace" | "serif" | "sans-serif") {
            continue;
        }
        if let Some(f) = installed.iter().find(|f| f.as_str() == want) {
            return Some(f.clone());
        }
        let w = norm(want);
        let mut candidates: Vec<&String> = installed
            .iter()
            .filter(|f| norm(f).starts_with(&w))
            .collect();
        // Prefer the shortest name (e.g. "... Nerd Font" over "... Nerd Font Propo"),
        // but a "Mono" variant keeps glyphs fixed-width.
        candidates.sort_by_key(|f| (!f.contains("Mono"), f.len()));
        if let Some(f) = candidates.first() {
            return Some((*f).clone());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::convert::blend_hex;
    use super::*;

    fn rule(sel: &str, fg: &str) -> Rule {
        Rule {
            selector: sel.into(),
            foreground: Some(fg.into()),
            font_style: None,
        }
    }

    #[test]
    fn scope_matching() {
        let rules = vec![
            rule("entity.name", "#1"),
            rule("entity.name.function", "#2"),
            rule("keyword", "#3"),
        ];
        assert_eq!(
            best_rule(&rules, "entity.name.function")
                .unwrap()
                .foreground
                .as_deref(),
            Some("#2")
        );
        assert_eq!(
            best_rule(&rules, "entity.name.type")
                .unwrap()
                .foreground
                .as_deref(),
            Some("#1")
        );
        assert_eq!(
            best_rule(&rules, "keyword.control")
                .unwrap()
                .foreground
                .as_deref(),
            Some("#3")
        );
        // no partial-word match
        assert!(best_rule(&rules, "keywords").is_none());
    }

    /// Runs against the real VS Code install on this machine.
    #[test]
    #[ignore]
    fn converts_installed_theme() {
        let imported = load(None).expect("load");
        let cfg = imported.config.clone();
        let parsed: ThemeConfig = serde_json::from_value(cfg.clone()).expect("valid ThemeConfig");
        println!("theme: {} mode={:?}", parsed.name, parsed.mode);
        println!("font: {:?} {:?}", imported.font_family, imported.font_size);
        println!("colors: {}", cfg["colors"].as_object().unwrap().len());
        println!(
            "syntax: {}",
            serde_json::to_string(&cfg["highlight"]["syntax"]).unwrap()
        );
        println!(
            "bg={} sidebar={} tab.active={}",
            cfg["colors"]["background"],
            cfg["colors"]["sidebar.background"],
            cfg["colors"]["tab.active.background"]
        );
        println!(
            "added={:?} inserted_bg={:?}",
            imported.colors.added, imported.colors.inserted_bg
        );
    }

    #[test]
    fn blends_to_opaque() {
        assert_eq!(blend_hex("#ff000080", "#000000"), "#800000");
        assert_eq!(blend_hex("#ec5f6640", "#1c2126"), "#503136");
        assert_eq!(blend_hex("#123456", "#ffffff"), "#123456");
    }

    #[test]
    fn hex_validation() {
        assert!(is_hex("#fff") && is_hex("#00ff0024") && !is_hex("red") && !is_hex("#12345"));
    }

    #[test]
    fn semantic_tokens_colored_like_vs_code() {
        let rule = |sel: &str, fg: &str| Rule {
            selector: sel.into(),
            foreground: Some(fg.into()),
            font_style: None,
        };
        let t = SemanticTheme {
            enabled: true,
            rules: vec![
                rule("entity.name.function", "#dcdcaa"),
                rule("support.function", "#111111"),
                rule("variable", "#9cdcfe"),
                rule("variable.other.constant", "#4fc1ff"),
            ],
            token_colors: vec![
                ("stringLiteral".into(), json!("#ce9178")),
                ("*.async".into(), json!({"italic": true})),
            ],
            cache: Default::default(),
        };
        let color = |tok: &str| t.resolve(tok).and_then(|s| s.color);
        assert_eq!(color("function"), Hsla::parse_hex("#dcdcaa").ok());
        assert_eq!(
            color("function.defaultLibrary"),
            Hsla::parse_hex("#111111").ok()
        );
        assert_eq!(color("variable.readonly"), Hsla::parse_hex("#4fc1ff").ok());
        assert_eq!(color("variable"), Hsla::parse_hex("#9cdcfe").ok()); // via "variable" prefix
        assert_eq!(color("stringLiteral"), Hsla::parse_hex("#ce9178").ok());
        assert_eq!(
            t.resolve("function.async").and_then(|s| s.font_style),
            Some(gpui::FontStyle::Italic)
        );
        assert!(t.resolve("label").is_none());
    }
}
