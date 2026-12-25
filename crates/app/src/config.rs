//! ferrum's own configuration in `~/.config/ferrum/` (VS Code-compatible
//! formats), imported once from VS Code so VS Code can be uninstalled:
//!
//! - `settings.json`     — VS Code `settings.json` (same keys)
//! - `keybindings.json`  — VS Code `keybindings.json`
//! - `themes/<name>.json` — the color theme, fully resolved (no extension needed)
//! - `state.json`        — recent folders/files/commands (see `recent.rs`)

use std::path::{Path, PathBuf};

use serde_json::Value;

pub fn dir() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config/ferrum")
}

pub fn settings_path() -> PathBuf {
    dir().join("settings.json")
}

pub fn keybindings_path() -> PathBuf {
    dir().join("keybindings.json")
}

pub fn theme_path(name: &str) -> PathBuf {
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == ' ' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    dir().join("themes").join(format!("{safe}.json"))
}

/// VS Code's user folders: macOS, then Linux (`$XDG_CONFIG_HOME`, Flatpak).
pub fn vscode_user_dirs() -> Vec<PathBuf> {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return Vec::new();
    };
    let xdg = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute());
    vec![
        home.join("Library/Application Support/Code/User"),
        xdg.unwrap_or_else(|| home.join(".config"))
            .join("Code/User"),
        home.join(".var/app/com.visualstudio.code/config/Code/User"),
    ]
}

/// VS Code's user folder, if VS Code is (still) installed and configured.
pub fn vscode_user_dir() -> Option<PathBuf> {
    if std::env::var_os("FERRUM_NO_VSCODE").is_some() {
        return None;
    }
    vscode_user_dirs()
        .into_iter()
        .find(|p| p.join("settings.json").exists())
}

/// Where VS Code's `resources/app` may live: the macOS bundle, then the
/// usual Linux packages (deb/rpm, Arch, snap, Flatpak).
pub fn vscode_app_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = [
        "/Applications/Visual Studio Code.app/Contents/Resources/app",
        "/usr/share/code/resources/app",
        "/usr/lib/code/resources/app",
        "/opt/visual-studio-code/resources/app",
        "/opt/VSCode-linux-x64/resources/app",
        "/snap/code/current/usr/share/code/resources/app",
        "/var/lib/flatpak/app/com.visualstudio.code/current/active/files/extra/vscode/resources/app",
    ]
    .into_iter()
    .map(PathBuf::from)
    .collect();
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        dirs.push(home.join(".local/share/flatpak/app/com.visualstudio.code/current/active/files/extra/vscode/resources/app"));
    }
    dirs
}

/// The local VS Code install (its `resources/app`), if there is one.
pub fn vscode_app_dir() -> Option<PathBuf> {
    vscode_app_dirs()
        .into_iter()
        .find(|p| p.join("package.json").exists())
}

/// ferrum's cache folder: `~/Library/Caches/ferrum` on macOS, else
/// `$XDG_CACHE_HOME/ferrum` (`~/.cache/ferrum`).
pub fn cache_dir() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    if cfg!(target_os = "macos") {
        return Some(home.join("Library/Caches/ferrum"));
    }
    let xdg = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute());
    Some(xdg.unwrap_or_else(|| home.join(".cache")).join("ferrum"))
}

/// JSONC (comments, trailing commas) -> Value.
pub fn read_jsonc(path: &Path) -> Option<Value> {
    json5::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

pub fn settings() -> Value {
    read_jsonc(&settings_path()).unwrap_or(Value::Object(Default::default()))
}

pub fn keybindings() -> Vec<Value> {
    read_jsonc(&keybindings_path())
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
}

/// First run: copy VS Code's settings and keybindings (verbatim) and its
/// recent folders. With `force`, re-import (overwrites ferrum's copies).
/// The theme is copied separately by the theme loader, which resolves it.
pub fn import_from_vscode(force: bool) -> anyhow::Result<bool> {
    let Some(user) = vscode_user_dir() else {
        return Ok(false);
    };
    if settings_path().exists() && !force {
        return Ok(false);
    }
    std::fs::create_dir_all(dir())?;
    std::fs::copy(user.join("settings.json"), settings_path())?;
    if user.join("keybindings.json").exists() {
        std::fs::copy(user.join("keybindings.json"), keybindings_path())?;
    }
    let mut state = crate::recent::State::load();
    state.import_vscode_folders();
    state.save();
    eprintln!(
        "[config] imported VS Code settings into {}",
        dir().display()
    );
    Ok(true)
}
