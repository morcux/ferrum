//! A local socket that lets outside tools drive a running ferrum:
//! - the `ferrum` CLI (`ferrum ~/projects/x`, like VS Code's `code`) opens a
//!   folder or file in the running app instead of starting a second one;
//! - Claude's notification hook (`~/.claude/hooks/notify.sh`): clicking a
//!   "Claude is done" notification brings ferrum forward with that
//!   conversation open (what `vscode://anthropic.claude-code/open?session=…`
//!   does for VS Code).
//!
//! Protocol: one JSON object per connection, e.g.
//! `{"open": "/path/to/folder-or-file"}` or
//! `{"open_session": "<id>", "cwd": "/path/to/project"}`.
//! Every window is its own ferrum process (so each is a separate app in
//! ⌘Tab with its own icon color); each listens on
//! `~/.config/ferrum/instances/<pid>.sock` and lists its folders in
//! `<pid>.json`, so a request can be passed to the process that has the
//! folder open. Children of ferrum (the agent, Claude Code, its hooks) find
//! their process's socket in `$FERRUM_SOCKET`. Folders opened from Finder / the Dock icon arrive through
//! the same queue (see [`push`]).

use std::io::{BufRead, BufReader, Write as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

use gpui::*;
use serde::Deserialize;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

fn instances_dir() -> PathBuf {
    crate::config::dir().join("instances")
}

pub fn socket_path() -> PathBuf {
    instances_dir().join(format!("{}.sock", std::process::id()))
}

/// Another running ferrum process.
pub struct Instance {
    pub socket: PathBuf,
    pub roots: Vec<PathBuf>,
}

/// The other live ferrum processes (stale entries of dead ones are removed).
pub fn others() -> Vec<Instance> {
    let me = std::process::id().to_string();
    let Ok(dir) = std::fs::read_dir(instances_dir()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in dir.flatten() {
        let path = e.path();
        if path.extension().is_none_or(|x| x != "sock") {
            continue;
        }
        let Some(pid) = path.file_stem().map(|s| s.to_string_lossy().into_owned()) else {
            continue;
        };
        if pid == me {
            continue;
        }
        let meta = path.with_extension("json");
        if UnixStream::connect(&path).is_err() {
            // its process is gone
            let _ = std::fs::remove_file(&path);
            let _ = std::fs::remove_file(&meta);
            continue;
        }
        let roots = std::fs::read_to_string(&meta)
            .ok()
            .and_then(|t| serde_json::from_str::<Vec<PathBuf>>(&t).ok())
            .unwrap_or_default();
        out.push(Instance {
            socket: path,
            roots,
        });
    }
    out
}

/// Lists this process's folders for the others.
pub fn publish_roots(roots: &[PathBuf]) {
    if let Ok(json) = serde_json::to_string(roots) {
        let _ = std::fs::write(socket_path().with_extension("json"), json);
    }
}

/// Removes this process's socket and folder list (on quit).
pub fn unregister() {
    let _ = std::fs::remove_file(socket_path());
    let _ = std::fs::remove_file(socket_path().with_extension("json"));
}

/// Sends one request to another process; false if it isn't listening.
pub fn send(socket: &std::path::Path, req: &serde_json::Value) -> bool {
    let Ok(mut s) = UnixStream::connect(socket) else {
        return false;
    };
    writeln!(s, "{req}").is_ok()
}

/// Must run before any thread starts (it changes the process environment),
/// so every child process inherits it.
pub fn export_env() {
    // SAFETY: called at the top of main, while the process is single-threaded.
    unsafe { std::env::set_var("FERRUM_SOCKET", socket_path()) };
}

#[derive(Default, Deserialize)]
pub struct Request {
    #[serde(default)]
    open: Option<PathBuf>,
    #[serde(default)]
    open_session: Option<String>,
    #[serde(default)]
    cwd: Option<PathBuf>,
    /// ⌘Q in one window quits every ferrum process (like quitting VS Code).
    #[serde(default)]
    quit: bool,
    /// The color theme was changed in another window.
    #[serde(default)]
    reload_theme: bool,
}

type Queue = (
    UnboundedSender<Request>,
    Mutex<Option<UnboundedReceiver<Request>>>,
);
static QUEUE: LazyLock<Queue> = LazyLock::new(|| {
    let (tx, rx) = unbounded_channel();
    (tx, Mutex::new(Some(rx)))
});

/// Asks the app to open a folder or file (e.g. from Finder / the Dock icon).
/// Requests made before the app finished launching wait in the queue.
pub fn push_open(path: PathBuf) {
    let _ = QUEUE.0.send(Request {
        open: Some(path),
        ..Default::default()
    });
}

/// Starts serving requests on this process's socket.
pub fn listen(cx: &mut App) {
    let Some(mut rx) = QUEUE.1.lock().ok().and_then(|mut r| r.take()) else {
        return;
    };
    let path = socket_path();
    let _ = std::fs::create_dir_all(instances_dir());
    let _ = std::fs::remove_file(&path);
    if let Ok(listener) = UnixListener::bind(&path) {
        let tx = QUEUE.0.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut line = String::new();
                if BufReader::new(stream).read_line(&mut line).is_ok()
                    && let Ok(req) = serde_json::from_str::<Request>(line.trim())
                {
                    let _ = tx.send(req);
                }
            }
        });
    }
    cx.spawn(async move |cx| {
        while let Some(req) = rx.recv().await {
            cx.update(|cx| handle(req, cx));
        }
    })
    .detach();
}

fn handle(req: Request, cx: &mut App) {
    if req.quit {
        crate::session::quit(false, cx);
        return;
    }
    if req.reload_theme {
        crate::vscode_theme::apply_theme(None, cx);
        return;
    }
    cx.activate(true);
    if let (Some(id), Some(cwd)) = (req.open_session, req.cwd) {
        let cwd = cwd.canonicalize().unwrap_or(cwd);
        crate::session::open_claude_session(cwd, id, cx);
    }
    if let Some(path) = req.open {
        let path = path.canonicalize().unwrap_or(path);
        if path.is_dir() {
            crate::session::open_window(path, None, cx);
        } else if path.is_file() {
            crate::session::open_file(path, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Request;

    #[test]
    fn parses_requests() {
        let r: Request = serde_json::from_str(r#"{"open":"/tmp/x"}"#).unwrap();
        assert_eq!(r.open.as_deref(), Some(std::path::Path::new("/tmp/x")));
        let r: Request = serde_json::from_str(r#"{"open_session":"abc","cwd":"/p"}"#).unwrap();
        assert_eq!(r.open_session.as_deref(), Some("abc"));
        assert!(r.open.is_none());
    }
}
