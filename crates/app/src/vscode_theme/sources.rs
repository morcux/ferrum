//! Finding, listing and reading color themes.

use super::*;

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

pub(super) fn find_theme(name: &str) -> Option<(PathBuf, String)> {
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

/// Reads a theme JSON, following `include` (base themes are applied first).
pub(super) fn read_theme(
    path: &Path,
    depth: u8,
) -> anyhow::Result<(Map<String, Value>, Vec<Rule>)> {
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
pub(super) fn read_semantic(path: &Path, depth: u8) -> (Option<bool>, Map<String, Value>) {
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
