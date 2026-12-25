//! Imports the user's current VS Code color theme and editor font, converting
//! them to a gpui-component `ThemeConfig`.
//!
//! VS Code workbench colors map to gpui-component UI colors; TextMate
//! `tokenColors` map to tree-sitter highlight captures.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{App, Global, HighlightStyle, Hsla};
use gpui_component::{Colorize as _, Theme, ThemeConfig, ThemeMode};
use serde_json::{Map, Value, json};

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

/// VS Code dark-theme defaults: a hex color, or another key to inherit from.
const DEFAULTS: &[(&str, &str)] = &[
    ("foreground", "#cccccc"),
    // bracket pair colorization (VS Code's dark defaults)
    ("editorBracketHighlight.foreground1", "#ffd700"),
    ("editorBracketHighlight.foreground2", "#da70d6"),
    ("editorBracketHighlight.foreground3", "#179fff"),
    (
        "editorBracketHighlight.unexpectedBracket.foreground",
        "#ff1212cc",
    ),
    // Go to Symbol icons (VS Code's dark defaults)
    ("symbolIcon.classForeground", "#ee9d28"),
    ("symbolIcon.enumeratorForeground", "#ee9d28"),
    ("symbolIcon.eventForeground", "#ee9d28"),
    ("symbolIcon.methodForeground", "#b180d7"),
    ("symbolIcon.functionForeground", "#b180d7"),
    ("symbolIcon.constructorForeground", "#b180d7"),
    ("symbolIcon.variableForeground", "#75beff"),
    ("symbolIcon.fieldForeground", "#75beff"),
    ("symbolIcon.interfaceForeground", "#75beff"),
    ("symbolIcon.enumeratorMemberForeground", "#75beff"),
    ("symbolIcon.propertyForeground", "=foreground"),
    ("symbolIcon.constantForeground", "=foreground"),
    ("symbolIcon.moduleForeground", "=foreground"),
    ("symbolIcon.namespaceForeground", "=foreground"),
    ("symbolIcon.packageForeground", "=foreground"),
    ("symbolIcon.structForeground", "=foreground"),
    ("symbolIcon.typeParameterForeground", "=foreground"),
    ("symbolIcon.keyForeground", "=foreground"),
    ("symbolIcon.fileForeground", "=foreground"),
    ("symbolIcon.stringForeground", "=foreground"),
    ("symbolIcon.numberForeground", "=foreground"),
    ("symbolIcon.booleanForeground", "=foreground"),
    ("symbolIcon.arrayForeground", "=foreground"),
    ("symbolIcon.objectForeground", "=foreground"),
    ("symbolIcon.nullForeground", "=foreground"),
    ("symbolIcon.operatorForeground", "=foreground"),
    ("descriptionForeground", "#ccccccb3"),
    ("focusBorder", "#007fd4"),
    ("editor.background", "#1e1e1e"),
    ("editor.foreground", "#d4d4d4"),
    ("editorGroup.border", "#444444"),
    ("editorWidget.background", "#252526"),
    ("sideBar.background", "#252526"),
    ("sideBar.foreground", "=foreground"),
    ("sideBar.border", "#00000000"),
    ("sideBarTitle.foreground", "=sideBar.foreground"),
    ("sideBarSectionHeader.background", "#00000000"),
    ("sideBarSectionHeader.foreground", "=sideBar.foreground"),
    ("sideBarSectionHeader.border", "#cccccc33"),
    ("activityBarTop.foreground", "#e7e7e7"),
    ("activityBarTop.inactiveForeground", "#e7e7e799"),
    ("activityBarTop.activeBorder", "#e7e7e7"),
    ("activityBarBadge.background", "#007acc"),
    ("activityBarBadge.foreground", "#ffffff"),
    ("badge.background", "#4d4d4d"),
    ("badge.foreground", "#ffffff"),
    ("list.activeSelectionBackground", "#04395e"),
    ("list.activeSelectionForeground", "#ffffff"),
    ("list.inactiveSelectionBackground", "#37373d"),
    ("list.hoverBackground", "#2a2d2e"),
    ("list.dropBackground", "#383b3d"),
    ("inputOption.activeBackground", "#2489db82"),
    ("inputOption.activeBorder", "#2488db"),
    ("inputOption.activeForeground", "#ffffff"),
    ("inputOption.hoverBackground", "#5a5d5e80"),
    ("editor.findMatchHighlightBackground", "#ea5c0055"),
    ("diffEditor.insertedTextBackground", "#9ccc2c33"),
    ("diffEditor.removedTextBackground", "#ff000033"),
    ("search.resultsInfoForeground", "#cccccca6"),
    ("tab.activeBackground", "=editor.background"),
    ("tab.activeBorderTop", "=focusBorder"),
    ("editorGroupHeader.tabsBorder", "#00000000"),
    ("toolbar.hoverBackground", "#5a5d5e50"),
    ("icon.foreground", "#c5c5c5"),
    ("list.focusOutline", "=focusBorder"),
    ("tree.indentGuidesStroke", "#585858"),
    ("gitDecoration.addedResourceForeground", "#81b88b"),
    ("gitDecoration.modifiedResourceForeground", "#e2c08d"),
    ("gitDecoration.deletedResourceForeground", "#c74e39"),
    ("gitDecoration.renamedResourceForeground", "#73c991"),
    ("gitDecoration.untrackedResourceForeground", "#73c991"),
    ("gitDecoration.ignoredResourceForeground", "#8c8c8c"),
    ("gitDecoration.conflictingResourceForeground", "#e4676b"),
    ("gitDecoration.stageModifiedResourceForeground", "#e2c08d"),
    ("gitDecoration.stageDeletedResourceForeground", "#c74e39"),
    ("statusBar.background", "#007acc"),
    ("statusBar.foreground", "#ffffff"),
    ("statusBar.border", "#00000000"),
    ("statusBarItem.hoverBackground", "#ffffff1f"),
    ("titleBar.activeBackground", "#3c3c3c"),
    ("titleBar.activeForeground", "#cccccc"),
    ("titleBar.inactiveForeground", "#cccccc99"),
    ("titleBar.border", "#00000000"),
    ("input.background", "#3c3c3c"),
    ("inputValidation.errorBackground", "#5a1d1d"),
    ("inputValidation.errorBorder", "#be1100"),
    ("input.foreground", "=foreground"),
    ("input.border", "#00000000"),
    ("input.placeholderForeground", "#a6a6a6"),
    ("button.background", "#0e639c"),
    ("button.foreground", "#ffffff"),
    ("button.hoverBackground", "#1177bb"),
    ("scrollbarSlider.background", "#79797966"),
    ("editorError.foreground", "#f14c4c"),
    ("editorWarning.foreground", "#cca700"),
    ("errorForeground", "#f48771"),
    ("textLink.foreground", "#3794ff"),
    ("editorLineNumber.foreground", "#858585"),
    ("list.highlightForeground", "#2aaaff"),
    ("list.errorForeground", "#f88070"),
    ("peekView.border", "#3794ff"),
    ("peekViewTitle.background", "#252526"),
    ("peekViewTitleLabel.foreground", "#ffffff"),
    ("peekViewTitleDescription.foreground", "#ccccccb3"),
    ("peekViewEditor.background", "#001f33"),
    ("peekViewEditor.matchHighlightBackground", "#ff8f0099"),
    ("peekViewResult.background", "#252526"),
    ("peekViewResult.fileForeground", "#ffffff"),
    ("peekViewResult.lineForeground", "#bbbbbb"),
    ("peekViewResult.selectionBackground", "#3399ff33"),
    ("peekViewResult.matchHighlightBackground", "#ea5c004d"),
    ("editorOverviewRuler.errorForeground", "#ff1212b3"),
    ("editorOverviewRuler.warningForeground", "#cca700"),
    ("editorOverviewRuler.infoForeground", "#3794ff"),
    ("editorOverviewRuler.addedForeground", "#587c0c99"),
    ("editorOverviewRuler.modifiedForeground", "#0c7d9d99"),
    ("editorOverviewRuler.deletedForeground", "#94151b99"),
    ("list.warningForeground", "#cca700"),
    ("quickInput.background", "=editorWidget.background"),
    ("quickInput.foreground", "=foreground"),
    (
        "quickInputList.focusBackground",
        "=list.activeSelectionBackground",
    ),
    ("widget.shadow", "#0000005c"),
    ("keybindingLabel.background", "#8080802b"),
    ("keybindingLabel.foreground", "#cccccc"),
    ("keybindingLabel.border", "#33333399"),
];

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

/// Searches user extensions, then VS Code's built-in extensions, for a theme
/// whose label or id matches. Returns (theme file, uiTheme).
/// The current color theme's name (`workbench.colorTheme`).
pub fn current_theme_name() -> String {
    crate::config::settings()
        .get("workbench.colorTheme")
        .and_then(Value::as_str)
        .unwrap_or("Default Dark Modern")
        .to_string()
}

/// Every color theme ferrum can use: VS Code's (built-in and installed
/// extensions, while VS Code is around), the copies saved in
/// `~/.config/ferrum/themes`, and the bundled Dark Modern. (name, dark)
pub fn list_themes() -> Vec<(String, bool)> {
    let mut out: Vec<(String, bool)> = Vec::new();
    let mut add = |name: String, dark: bool| {
        if !out.iter().any(|(n, _)| *n == name) {
            out.push((name, dark));
        }
    };
    for (label, ui) in vscode_themes() {
        add(label, !matches!(ui.as_str(), "vs" | "hc-light"));
    }
    if let Ok(dir) = std::fs::read_dir(crate::config::dir().join("themes")) {
        for e in dir.flatten() {
            let Ok(text) = std::fs::read_to_string(e.path()) else {
                continue;
            };
            if let Ok(snap) = serde_json::from_str::<Snapshot>(&text) {
                add(snap.theme_name, snap.dark);
            }
        }
    }
    add("Default Dark Modern".into(), true);
    out.sort_by_key(|a| a.0.to_lowercase());
    out
}

/// Saves the theme choice in ferrum's settings.json (keeping its comments),
/// and a copy of the theme so it keeps working without VS Code.
pub fn save_theme_choice(name: &str) {
    let path = crate::config::settings_path();
    let text = std::fs::read_to_string(&path).unwrap_or_else(|_| "{\n}\n".into());
    let _ = std::fs::create_dir_all(crate::config::dir());
    let _ = std::fs::write(&path, with_theme(&text, name));
}

/// `settings.json` text with `workbench.colorTheme` set to `name`.
fn with_theme(text: &str, name: &str) -> String {
    let value = serde_json::to_string(name).unwrap_or_default();
    let re =
        regex::Regex::new(r#""workbench\.colorTheme"\s*:\s*"(?:[^"\\]|\\.)*""#).expect("regex");

    if re.is_match(text) {
        re.replace(
            text,
            regex::NoExpand(&format!("\"workbench.colorTheme\": {value}")),
        )
        .into_owned()
    } else if let Some(i) = text.find('{') {
        let rest = text[i + 1..].trim_start();
        let comma = if rest.starts_with('}') { "" } else { "," };
        format!(
            "{}\n    \"workbench.colorTheme\": {value}{comma}{}",
            &text[..=i],
            &text[i + 1..]
        )
    } else {
        format!("{{\n    \"workbench.colorTheme\": {value}\n}}\n")
    }
}

#[cfg(test)]
mod theme_choice_tests {
    use super::with_theme;

    #[test]
    fn sets_theme_keeping_comments() {
        let t = "{\n  // mine\n  \"workbench.colorTheme\": \"Mariana\",\n  \"a\": 1\n}";
        let out = with_theme(t, "Default Light+");
        assert!(
            out.contains("// mine") && out.contains("\"workbench.colorTheme\": \"Default Light+\"")
        );
        let out = with_theme("{\n  \"a\": 1\n}", "X");
        let v: serde_json::Value = json5::from_str(&out).unwrap();
        assert_eq!(v["workbench.colorTheme"], "X");
        assert_eq!(v["a"], 1);
        let v: serde_json::Value = json5::from_str(&with_theme("{}", "Y")).unwrap();
        assert_eq!(v["workbench.colorTheme"], "Y");
        assert!(!super::list_themes().is_empty());
    }
}

/// Folders with VS Code extensions: the user's, then the built-in ones.
fn extension_roots(home: &std::path::Path) -> Vec<PathBuf> {
    let mut roots = vec![home.join(".vscode/extensions")];
    roots.extend(
        crate::config::vscode_app_dirs()
            .into_iter()
            .map(|d| d.join("extensions")),
    );
    roots
}

/// (label, uiTheme) of every theme contributed by VS Code extensions.
fn vscode_themes() -> Vec<(String, String)> {
    let mut out = Vec::new();
    if std::env::var_os("FERRUM_NO_VSCODE").is_some() {
        return out;
    }
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return out;
    };
    let roots = extension_roots(&home);
    for root in roots {
        let Ok(dirs) = std::fs::read_dir(&root) else {
            continue;
        };
        for dir in dirs.flatten() {
            let Ok(text) = std::fs::read_to_string(dir.path().join("package.json")) else {
                continue;
            };
            let Ok(pkg) = json5::from_str::<Value>(&text) else {
                continue;
            };
            let Some(themes) = pkg.pointer("/contributes/themes").and_then(Value::as_array) else {
                continue;
            };
            let nls: Value = std::fs::read_to_string(dir.path().join("package.nls.json"))
                .ok()
                .and_then(|t| json5::from_str(&t).ok())
                .unwrap_or(Value::Null);
            for t in themes {
                let label = t.get("label").and_then(Value::as_str).map(|l| {
                    l.strip_prefix('%')
                        .and_then(|k| k.strip_suffix('%'))
                        .and_then(|k| nls.get(k).and_then(Value::as_str))
                        .unwrap_or(l)
                        .to_string()
                });
                // the settings id: `id` when given, else the label
                let Some(label) = t
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or(label)
                else {
                    continue;
                };
                // VS Code names its built-in ones "Default Dark Modern" etc.
                let builtin = root.ends_with("app/extensions")
                    && dir
                        .file_name()
                        .to_string_lossy()
                        .starts_with("theme-defaults");
                let label = if builtin && !label.starts_with("Default ") {
                    format!("Default {label}")
                } else {
                    label
                };
                let ui = t
                    .get("uiTheme")
                    .and_then(Value::as_str)
                    .unwrap_or("vs-dark")
                    .to_string();
                out.push((label, ui));
            }
        }
    }
    out
}

fn find_theme(name: &str) -> Option<(PathBuf, String)> {
    if std::env::var_os("FERRUM_NO_VSCODE").is_some() {
        return None;
    }
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let roots = extension_roots(&home);
    for root in roots {
        let Ok(dirs) = std::fs::read_dir(&root) else {
            continue;
        };
        for dir in dirs.flatten() {
            let pkg = dir.path().join("package.json");
            let Ok(text) = std::fs::read_to_string(&pkg) else {
                continue;
            };
            let Ok(pkg_json) = json5::from_str::<Value>(&text) else {
                continue;
            };
            let Some(themes) = pkg_json
                .pointer("/contributes/themes")
                .and_then(Value::as_array)
            else {
                continue;
            };
            let nls: Value = std::fs::read_to_string(dir.path().join("package.nls.json"))
                .ok()
                .and_then(|t| json5::from_str(&t).ok())
                .unwrap_or(Value::Null);
            let bare = name.strip_prefix("Default ").unwrap_or(name);
            for t in themes {
                // "%darkModernThemeLabel%" -> "Dark Modern" via package.nls.json
                let label = t.get("label").and_then(Value::as_str).map(|l| {
                    l.strip_prefix('%')
                        .and_then(|k| k.strip_suffix('%'))
                        .and_then(|k| nls.get(k).and_then(Value::as_str))
                        .unwrap_or(l)
                });
                let id = t.get("id").and_then(Value::as_str);
                if [label, id]
                    .iter()
                    .flatten()
                    .any(|x| *x == name || *x == bare)
                {
                    let path = dir.path().join(t.get("path")?.as_str()?);
                    let ui = t
                        .get("uiTheme")
                        .and_then(Value::as_str)
                        .unwrap_or("vs-dark");
                    return Some((path, ui.to_string()));
                }
            }
        }
    }
    None
}

/// A TextMate token color rule: one selector and its settings.
#[derive(serde::Serialize, serde::Deserialize)]
struct Rule {
    selector: String,
    foreground: Option<String>,
    font_style: Option<String>,
}

/// Reads a theme JSON, following `include` (base themes are applied first).
fn read_theme(path: &Path, depth: u8) -> anyhow::Result<(Map<String, Value>, Vec<Rule>)> {
    let json: Value = json5::from_str(&std::fs::read_to_string(path)?)?;
    let (mut colors, mut rules) = match json.get("include").and_then(Value::as_str) {
        Some(inc) if depth < 8 => read_theme(
            &path.parent().unwrap_or(Path::new(".")).join(inc),
            depth + 1,
        )?,
        _ => (Map::new(), Vec::new()),
    };
    if let Some(c) = json.get("colors").and_then(Value::as_object) {
        colors.extend(c.clone());
    }
    for tc in json
        .get("tokenColors")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let settings = tc.get("settings");
        let foreground = settings
            .and_then(|s| s.get("foreground"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let font_style = settings
            .and_then(|s| s.get("fontStyle"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let selectors: Vec<String> = match tc.get("scope") {
            Some(Value::String(s)) => s.split(',').map(|x| x.trim().to_owned()).collect(),
            Some(Value::Array(a)) => a
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            _ => continue, // global settings entry
        };
        for selector in selectors {
            // Descendant selectors ("a b") and exclusions ("-a") aren't supported.
            if selector.is_empty() || selector.contains(' ') || selector.starts_with('-') {
                continue;
            }
            rules.push(Rule {
                selector,
                foreground: foreground.clone(),
                font_style: font_style.clone(),
            });
        }
    }
    Ok((colors, rules))
}

/// `semanticHighlighting` and `semanticTokenColors` of a theme, following
/// `include` (the including theme wins).
fn read_semantic(path: &Path, depth: u8) -> (Option<bool>, Map<String, Value>) {
    let Some(json) = std::fs::read_to_string(path)
        .ok()
        .and_then(|t| json5::from_str::<Value>(&t).ok())
    else {
        return (None, Map::new());
    };
    let (mut enabled, mut colors) = match json.get("include").and_then(Value::as_str) {
        Some(inc) if depth < 8 => read_semantic(
            &path.parent().unwrap_or(Path::new(".")).join(inc),
            depth + 1,
        ),
        _ => (None, Map::new()),
    };
    if let Some(b) = json.get("semanticHighlighting").and_then(Value::as_bool) {
        enabled = Some(b);
    }
    if let Some(c) = json.get("semanticTokenColors").and_then(Value::as_object) {
        colors.extend(c.clone());
    }
    (enabled, colors)
}

// ---------- semantic highlighting ----------

/// How semantic tokens are colored, as in VS Code: the theme's
/// `semanticTokenColors`, else the TextMate scopes VS Code maps each token
/// type (and modifiers) to, looked up in the theme's `tokenColors`.
pub struct SemanticTheme {
    enabled: bool,
    rules: Vec<Rule>,
    token_colors: Vec<(String, Value)>,
    cache: std::sync::Mutex<std::collections::HashMap<String, Option<HighlightStyle>>>,
}

static SEMANTIC: std::sync::RwLock<Option<std::sync::Arc<SemanticTheme>>> =
    std::sync::RwLock::new(None);

fn set_semantic_theme(t: SemanticTheme) {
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
    fn resolve(&self, token: &str) -> Option<HighlightStyle> {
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

fn syntax(rules: &[Rule]) -> Value {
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

fn convert(name: &str, dark: bool, c: &Map<String, Value>, rules: &[Rule]) -> Value {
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

fn editor_colors_from(c: &Map<String, Value>) -> EditorColors {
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
fn blend_hex(top: &str, base: &str) -> String {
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

fn is_hex(v: &str) -> bool {
    v.starts_with('#')
        && matches!(v.len(), 4 | 5 | 7 | 9)
        && v[1..].chars().all(|c| c.is_ascii_hexdigit())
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
