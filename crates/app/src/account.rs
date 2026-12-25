//! Which claude.ai account Claude Code is signed in to.
//!
//! The login is shared by the whole machine: `claude /login`, or an account
//! switcher (claude-swap, also on its own when a limit is near), changes it
//! under every running agent. A running agent then sends the new account's
//! token but keeps the connectors (claude.ai MCP servers) it listed for the
//! old one, and they fail with "Server not found". The agent panel compares
//! this id with the one its agent started under and restarts the agent.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

/// Claude Code's global config: `oauthAccount` names the signed-in account.
fn config_path() -> Option<PathBuf> {
    match std::env::var_os("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty()) {
        Some(dir) => Some(PathBuf::from(dir).join(".claude.json")),
        None => Some(PathBuf::from(std::env::var_os("HOME")?).join(".claude.json")),
    }
}

/// (account id, email) in the config's text.
fn parse(text: &str) -> Option<(String, String)> {
    let config: serde_json::Value = serde_json::from_str(text).ok()?;
    let account = config.get("oauthAccount")?;
    let field = |key: &str| {
        account
            .get(key)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string()
    };
    let id = field("accountUuid");
    (!id.is_empty()).then(|| (id, field("emailAddress")))
}

fn read(path: &Path) -> Option<(String, String)> {
    parse(&std::fs::read_to_string(path).ok()?)
}

/// The signed-in account (id, email); `None` when signed out or unreadable.
/// Claude Code rewrites the file often, and every panel asks every few
/// seconds: it is parsed again only when its modification time changed.
pub fn current() -> Option<(String, String)> {
    type Seen = (SystemTime, Option<(String, String)>);
    static CACHE: Mutex<Option<Seen>> = Mutex::new(None);
    let path = config_path()?;
    let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok()?;
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, account)) = cache.as_ref()
        && *at == modified
    {
        return account.clone();
    }
    let account = read(&path);
    *cache = Some((modified, account.clone()));
    account
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_signed_in_account() {
        let text = r#"{"projects":{},"oauthAccount":{"accountUuid":"u-1","emailAddress":"a@b.c"}}"#;
        assert_eq!(parse(text), Some(("u-1".into(), "a@b.c".into())));
    }

    #[test]
    fn signed_out_or_broken_is_none() {
        assert_eq!(parse(r#"{"projects":{}}"#), None);
        assert_eq!(parse(r#"{"oauthAccount":{"emailAddress":"a@b.c"}}"#), None);
        assert_eq!(parse("{"), None);
    }
}
