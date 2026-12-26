//! MCP servers of the Claude session, read from the adapter's `/mcp` output.
//!
//! claude-agent-acp has no structured MCP API: `/mcp`, `/mcp enable|disable
//! <server>` and `/mcp reconnect [<server>]` answer with markdown (results of
//! the action, a summary line, one group of servers per status). The panel
//! runs these outside the chat (`AgentCommand::Mcp`) and shows this parse.

use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Connected,
    Connecting,
    NeedsAuth,
    Failed,
    Disabled,
    /// a status this parser does not know (shown with its title)
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Server {
    pub name: String,
    pub state: State,
    /// "9 tools", the error, or the unknown status' title
    pub detail: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    pub servers: Vec<Server>,
    /// what the last action did ("Couldn't reconnect x: ...")
    pub messages: Vec<String>,
    /// The output when it has no server list this parser understands
    /// (a newer adapter): shown as is.
    pub raw: Option<String>,
}

impl Status {
    pub fn connected(&self) -> impl Iterator<Item = &str> {
        self.servers
            .iter()
            .filter(|s| s.state == State::Connected)
            .map(|s| s.name.as_str())
    }

    /// What "reconnect all" retries. Reconnecting a server that needs a
    /// sign-in starts one, so of those only the ones that `were` connected.
    pub fn to_reconnect(&self, were: &HashSet<String>) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for s in &self.servers {
            let retry = match s.state {
                State::Failed | State::Connecting => true,
                State::NeedsAuth => were.contains(&s.name),
                State::Connected | State::Disabled | State::Other => false,
            };
            if retry && !names.contains(&s.name) {
                names.push(s.name.clone());
            }
        }
        names
    }
}

const SUMMARY: &str = "**MCP servers:**";
const DISABLED: &str = "**Disabled:**";
const NONE: &str = "No MCP servers are configured.";

pub fn parse(markdown: &str) -> Status {
    let mut out = Status::default();
    let mut group: Option<(State, String)> = None;
    let mut listed = false;
    for line in markdown.lines().map(str::trim) {
        if line.is_empty() {
            continue;
        }
        if !listed {
            if line.starts_with(SUMMARY) || line == NONE {
                listed = true;
            } else {
                out.messages
                    .push(unescape(line.strip_prefix("- ").unwrap_or(line)).replace('`', ""));
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix(DISABLED) {
            let mut rest = rest;
            while let Some((name, after)) = code_span(rest) {
                out.servers.push(Server {
                    name,
                    state: State::Disabled,
                    detail: String::new(),
                });
                rest = after;
            }
        } else if let Some(item) = line.strip_prefix("- ") {
            let (Some((state, title)), Some((name, after))) = (&group, code_span(item)) else {
                continue;
            };
            // "`name` (scope): detail" when two scopes define the same name
            let detail = after.split_once(": ").map_or("", |(_, d)| d);
            let detail = match state {
                State::Other if detail.is_empty() => title.clone(),
                _ => unescape(detail),
            };
            out.servers.push(Server {
                name,
                state: *state,
                detail,
            });
        } else if let Some(title) = line.strip_prefix("**").and_then(|l| l.strip_suffix("**")) {
            let state = match title {
                "Failed" => State::Failed,
                "Needs authentication" => State::NeedsAuth,
                "Connecting" => State::Connecting,
                "Connected" => State::Connected,
                _ => State::Other,
            };
            group = Some((state, title.to_string()));
        }
        // anything else is the "Run `/mcp reconnect ...`" hint
    }
    if !listed {
        return Status {
            raw: Some(markdown.trim().to_string()),
            ..Status::default()
        };
    }
    out
}

/// A leading markdown code span (the adapter's `codeSpan`): its text and the
/// rest of the line. Text before the span (", " between names) is skipped.
fn code_span(s: &str) -> Option<(String, &str)> {
    let start = s.find('`')?;
    let s = &s[start..];
    let fence_len = s.len() - s.trim_start_matches('`').len();
    let fence = &s[..fence_len];
    let body = &s[fence_len..];
    // the closing fence is a backtick run of exactly the same length
    let mut from = 0;
    let end = loop {
        let at = from + body[from..].find(fence)?;
        let run = body[at..].len() - body[at..].trim_start_matches('`').len();
        if run == fence_len {
            break at;
        }
        from = at + run;
    };
    let mut text = &body[..end];
    // the pad around a name that starts or ends with a backtick or a space
    if text.len() >= 2 && text.starts_with(' ') && text.ends_with(' ') && text.trim() != "" {
        text = &text[1..text.len() - 1];
    }
    Some((text.to_string(), &body[end + fence_len..]))
}

/// Undoes the adapter's `escapeMarkdown`.
fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' && chars.peek().is_some_and(|n| n.is_ascii_punctuation()) {
            continue;
        }
        out.push(c);
    }
    out
}

/// A user message as markdown that renders as the plain text it is (the
/// markdown view is what makes it selectable): punctuation escaped, line
/// breaks and indentation kept.
pub fn plain_markdown(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 8);
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            // an empty line would end the paragraph and swallow further
            // empty lines: keep each one as a (no-break space) line
            out.push_str("\\\n");
        }
        let body = line.trim_start_matches([' ', '\t']);
        for c in line[..line.len() - body.len()].chars() {
            out.push_str(if c == '\t' {
                "\u{a0}\u{a0}\u{a0}\u{a0}"
            } else {
                "\u{a0}"
            });
        }
        if line.trim().is_empty() {
            out.push('\u{a0}');
            continue;
        }
        for c in body.trim_end_matches('\r').chars() {
            if c.is_ascii_punctuation() {
                out.push('\\');
            }
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const OUT: &str = "- Couldn't reconnect `broken`: ENOENT: no such file, posix\\_spawn '/x'\n\n\
**MCP servers:** 6 (2 failed, 1 needs authentication, 1 connecting, 1 connected, 1 disabled)\n\n\
**Failed**\n- `broken`: ENOENT: no such file or directory, posix\\_spawn '/nonexistent/bin'\n\
- `remote one`: ECONNREFUSED: Unable to connect.\n\n\
**Needs authentication**\n- `claude.ai Atlassian MCP`\n\n\
**Connecting**\n- `slow`\n\n\
**Connected**\n- `demo` (project): 2 tools\n\n\
**Disabled:** `off`, `` we`ird ``\n\n\
Run `/mcp reconnect <server>` to reconnect one server, or `/mcp reconnect` to reconnect every server.";

    #[test]
    fn parses_the_adapter_output() {
        let s = parse(OUT);
        assert_eq!(s.raw, None);
        assert_eq!(
            s.messages,
            ["Couldn't reconnect broken: ENOENT: no such file, posix_spawn '/x'"]
        );
        let got: Vec<_> = s
            .servers
            .iter()
            .map(|s| (s.name.as_str(), s.state, s.detail.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                (
                    "broken",
                    State::Failed,
                    "ENOENT: no such file or directory, posix_spawn '/nonexistent/bin'"
                ),
                (
                    "remote one",
                    State::Failed,
                    "ECONNREFUSED: Unable to connect."
                ),
                ("claude.ai Atlassian MCP", State::NeedsAuth, ""),
                ("slow", State::Connecting, ""),
                ("demo", State::Connected, "2 tools"),
                ("off", State::Disabled, ""),
                ("we`ird", State::Disabled, ""),
            ]
        );
    }

    #[test]
    fn reconnects_only_what_was_connected() {
        let s = parse(OUT);
        assert_eq!(s.connected().collect::<Vec<_>>(), ["demo"]);
        let mut were = HashSet::from(["demo".to_string(), "off".to_string()]);
        assert_eq!(s.to_reconnect(&were), ["broken", "remote one", "slow"]);
        were.insert("claude.ai Atlassian MCP".into());
        assert_eq!(
            s.to_reconnect(&were),
            ["broken", "remote one", "claude.ai Atlassian MCP", "slow"]
        );
    }

    #[test]
    fn no_servers_and_unknown_output() {
        assert_eq!(parse("No MCP servers are configured."), Status::default());
        let s = parse("**MCP servers:** 1 (1 sleeping)\n\n**Sleeping**\n- `zz`");
        assert_eq!(s.servers[0].state, State::Other);
        assert_eq!(s.servers[0].detail, "Sleeping");
        let s = parse("MCP commands aren't available in this session.");
        assert!(s.servers.is_empty());
        assert_eq!(
            s.raw.as_deref(),
            Some("MCP commands aren't available in this session.")
        );
    }

    #[test]
    fn user_text_as_markdown() {
        assert_eq!(plain_markdown("a *b* #c"), "a \\*b\\* \\#c");
        assert_eq!(plain_markdown("x\n\n  y"), "x\\\n\u{a0}\\\n\u{a0}\u{a0}y");
    }
}
