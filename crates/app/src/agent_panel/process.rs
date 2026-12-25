//! Installing, updating and finding the agent program.

use super::*;

/// The ACP adapter for Claude Code (formerly `@zed-industries/claude-agent-acp`,
/// which is deprecated and stuck on an old SDK / default model).
const AGENT_PKG: &str = "@agentclientprotocol/claude-agent-acp";

const AGENT_BIN: &str = "node_modules/.bin/claude-agent-acp";

/// Adapter installs live in `<servers>/agent/<version>/`; `agent/current` is a
/// symlink to the one in use.
fn agent_root() -> PathBuf {
    crate::servers::install_dir().join("agent")
}

/// Installs the latest adapter next to the one in use and then switches the
/// `current` symlink with a rename. An install is never modified in place:
/// agents load their modules lazily, so rewriting the package under a
/// starting agent kills it ("Incoming transport closed" on `initialize`).
/// node resolves the symlink at startup, so running agents keep their version.
fn update_agent(npm: &std::path::Path) -> Option<()> {
    use std::process::{Command, Stdio};
    let root = agent_root();
    std::fs::create_dir_all(&root).ok()?;
    let out = Command::new(npm)
        .args(["view", &format!("{AGENT_PKG}@latest"), "version"])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let version = String::from_utf8(out.stdout).ok()?.trim().to_string();
    let valid = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+');
    if !out.status.success()
        || version.is_empty()
        || version.starts_with('.')
        || !version.chars().all(valid)
    {
        return None;
    }

    let dir = root.join(&version);
    if !dir.join(AGENT_BIN).is_file() {
        let tmp = root.join(format!(".{version}.{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).ok()?;
        let installed = Command::new(npm)
            .args(["install", "--no-fund", "--no-audit", "--prefix"])
            .arg(&tmp)
            .arg(format!("{AGENT_PKG}@{version}"))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        let _ = std::fs::remove_dir_all(&dir); // a broken leftover, if any
        if !installed || !tmp.join(AGENT_BIN).is_file() || std::fs::rename(&tmp, &dir).is_err() {
            let _ = std::fs::remove_dir_all(&tmp);
            return None;
        }
    }

    let link = root.join("current");
    let previous = std::fs::read_link(&link).ok();
    if previous.as_deref() != Some(std::path::Path::new(&version)) {
        let tmp = root.join(format!(".current.{}", std::process::id()));
        let _ = std::fs::remove_file(&tmp);
        std::os::unix::fs::symlink(&version, &tmp).ok()?;
        std::fs::rename(&tmp, &link).ok()?;
    }

    // Keep the previous version too: agents started before the switch still
    // load modules from it.
    let previous = previous.and_then(|p| p.file_name().map(|n| n.to_os_string()));
    for entry in std::fs::read_dir(&root).ok()?.flatten() {
        let name = entry.file_name();
        let keep =
            name == "current" || name == version.as_str() || Some(&name) == previous.as_ref();
        if !keep && !name.to_string_lossy().starts_with('.') {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
    Some(())
}

/// The adapter installed in ferrum's own dir (started directly: no npx/registry
/// round-trip), else npx. Every app run checks for a new version in the
/// background, so the next start picks it up like the VS Code extension does.
pub(super) fn agent_command() -> String {
    static UPDATE: std::sync::Once = std::sync::Once::new();
    UPDATE.call_once(|| {
        std::thread::spawn(|| {
            if let Some(npm) = crate::servers::which("npm") {
                update_agent(&npm);
            }
        });
    });
    // the shared servers dir is where older ferrum versions installed it
    [agent_root().join("current"), crate::servers::install_dir()]
        .into_iter()
        .map(|dir| dir.join(AGENT_BIN))
        .find(|bin| bin.is_file())
        .map_or_else(
            || format!("npx -y {AGENT_PKG}@latest"),
            |bin| extended(&bin).unwrap_or_else(|| quoted(&bin)),
        )
}

/// The adapter with `adapter.mjs` loaded into it.
fn extended(bin: &std::path::Path) -> Option<String> {
    const SCRIPT: &str = include_str!("adapter.mjs");
    crate::servers::which("node")?;
    let path = crate::servers::install_dir().join("adapter.mjs");
    if std::fs::read_to_string(&path).ok().as_deref() != Some(SCRIPT) {
        // renamed into place: another window may be starting its agent
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        std::fs::write(&tmp, SCRIPT).ok()?;
        std::fs::rename(&tmp, &path).ok()?;
    }
    Some(format!("node --import {} {}", quoted(&path), quoted(bin)))
}

/// For the shell-like command line that `agent::spawn` takes.
fn quoted(path: &std::path::Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', r"'\''"))
}
