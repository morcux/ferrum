//! Window session restore like VS Code's `window.restoreWindows: "all"`:
//! every window's folder, open files (MRU), cursors, sidebar and bounds are
//! saved to `~/.config/ferrum/session.json` and reopened on the next launch.
//!
//! Every window runs in its own ferrum process (a separate app in ⌘Tab with
//! its own icon color). The processes share `session.json`: each writes its
//! own entries (tagged with its pid) under a file lock. ⌘Q quits them all and
//! keeps every window; closing one window drops it unless it was the last.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gpui::*;
use gpui_component::Root;
use serde::{Deserialize, Serialize};

use crate::workspace::{TITLE_BAR_H, Workspace};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct SavedBounds {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    #[serde(default)]
    pub maximized: bool,
    #[serde(default)]
    pub fullscreen: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WindowSession {
    pub root: PathBuf,
    /// Open files, least recently used first (the last one is active).
    #[serde(default)]
    pub files: Vec<PathBuf>,
    /// Cursor byte offset per file.
    #[serde(default)]
    pub cursors: HashMap<PathBuf, usize>,
    #[serde(default = "yes")]
    pub sidebar_visible: bool,
    /// "explorer" | "scm"
    #[serde(default)]
    pub side: String,
    #[serde(default = "yes")]
    pub claude_visible: bool,
    #[serde(default)]
    pub bounds: Option<SavedBounds>,
    /// Open Claude conversation: (session id, title)
    #[serde(default)]
    pub claude: Option<(String, Option<String>)>,
    /// Every Claude tab's conversation (`claude` is the one in front).
    #[serde(default)]
    pub claude_tabs: Vec<(String, Option<String>)>,
    #[serde(default)]
    pub linked: Vec<PathBuf>,
    /// The process that owns this window (0: none / restored).
    #[serde(default)]
    pub pid: u32,
}

fn yes() -> bool {
    true
}

#[derive(Default, Serialize, Deserialize)]
struct SessionFile {
    windows: Vec<WindowSession>,
    /// Last state of windows that were closed while others stayed open,
    /// most recent last: reopening the folder brings back its files and
    /// Claude chats (VS Code keeps per-folder state the same way).
    #[serde(default)]
    closed: Vec<WindowSession>,
}

/// How many closed folders keep their state.
const CLOSED_KEEP: usize = 30;

/// Moves `gone` windows into the closed list (one entry per folder).
fn remember_closed(closed: &mut Vec<WindowSession>, gone: Vec<WindowSession>) {
    for mut w in gone {
        w.pid = 0;
        closed.retain(|c| c.root != w.root);
        closed.push(w);
    }
    let extra = closed.len().saturating_sub(CLOSED_KEEP);
    closed.drain(..extra);
}

/// The saved state of a closed window of `root`, taken out of the list.
fn take_closed(root: &Path) -> Option<WindowSession> {
    let mut found = None;
    update_file(|file| {
        if let Some(ix) = file.closed.iter().position(|c| c.root == root) {
            found = Some(file.closed.remove(ix));
        }
    });
    found
}

fn path() -> PathBuf {
    crate::config::dir().join("session.json")
}

/// Runs `f` on the saved windows under an exclusive lock (several ferrum
/// processes write the file), then writes them back.
fn update_file(f: impl FnOnce(&mut SessionFile)) {
    let _ = std::fs::create_dir_all(crate::config::dir());
    let lock = std::fs::File::create(crate::config::dir().join("session.lock"));
    let _guard = lock.as_ref().ok().map(|l| l.lock());
    let mut file = std::fs::read_to_string(path())
        .ok()
        .and_then(|t| serde_json::from_str::<SessionFile>(&t).ok())
        .unwrap_or_default();
    f(&mut file);
    if let Ok(json) = serde_json::to_string_pretty(&file) {
        let _ = std::fs::write(path(), json);
    }
}

/// Windows to restore (folders that still exist).
pub fn load() -> Vec<WindowSession> {
    std::fs::read_to_string(path())
        .ok()
        .and_then(|t| serde_json::from_str::<SessionFile>(&t).ok())
        .map(|f| f.windows.into_iter().filter(|w| w.root.is_dir()).collect())
        .unwrap_or_default()
}

/// Open workspace windows, in opening order.
#[derive(Default)]
pub struct OpenWindows {
    list: Vec<(AnyWindowHandle, WeakEntity<Workspace>)>,
    pub quitting: bool,
}

impl Global for OpenWindows {}

/// Writes this process's windows into the session (other processes' live
/// windows stay; entries of processes that are gone are dropped).
pub fn save(cx: &mut App) {
    if !cx.has_global::<OpenWindows>() {
        return;
    }
    let list = cx.global::<OpenWindows>().list.clone();
    let me = std::process::id();
    let mut windows = Vec::new();
    for (handle, ws) in list {
        let Some(ws) = ws.upgrade() else { continue };
        let bounds = handle.update(cx, |_, window, _| bounds_of(window)).ok();
        let mut s = ws.read(cx).session(cx);
        s.bounds = bounds;
        s.pid = me;
        windows.push(s);
    }
    if windows.is_empty() {
        return;
    }
    crate::ipc::publish_roots(&windows.iter().map(|w| w.root.clone()).collect::<Vec<_>>());
    let live: Vec<u32> = live_pids();
    update_file(|file| {
        // windows of processes that are gone (crashed) go to the closed list
        let (keep, gone): (Vec<_>, Vec<_>) = std::mem::take(&mut file.windows)
            .into_iter()
            .filter(|w| w.pid != me)
            .partition(|w| live.contains(&w.pid));
        remember_closed(&mut file.closed, gone);
        file.windows = keep;
        file.windows.extend(windows);
        // an open folder's live entry wins over a stale closed one
        let open: Vec<PathBuf> = file.windows.iter().map(|w| w.root.clone()).collect();
        file.closed.retain(|c| !open.contains(&c.root));
    });
}

fn live_pids() -> Vec<u32> {
    crate::ipc::others()
        .iter()
        .filter_map(|i| i.socket.file_stem()?.to_str()?.parse().ok())
        .collect()
}

/// ⌘Q: quits ferrum — this process and (`all`) every other one; all their
/// windows stay in the session.
pub fn quit(all: bool, cx: &mut App) {
    if all {
        for other in crate::ipc::others() {
            crate::ipc::send(&other.socket, &serde_json::json!({ "quit": true }));
        }
    }
    save(cx);
    cx.default_global::<OpenWindows>().quitting = true;
    cx.quit();
}

/// The process is exiting. Its window was closed (not ⌘Q): forget it,
/// unless it was the last ferrum window (VS Code reopens that one).
pub fn on_exit(cx: &mut App) {
    crate::ipc::unregister();
    if cx.try_global::<OpenWindows>().is_some_and(|o| o.quitting) {
        return;
    }
    let live = live_pids();
    if !live.is_empty() {
        let me = std::process::id();
        update_file(|file| {
            let (keep, gone): (Vec<_>, Vec<_>) = std::mem::take(&mut file.windows)
                .into_iter()
                .partition(|w| w.pid != me && live.contains(&w.pid));
            remember_closed(&mut file.closed, gone);
            file.windows = keep;
        });
    }
}

fn bounds_of(window: &Window) -> SavedBounds {
    let (b, maximized, fullscreen) = match window.window_bounds() {
        WindowBounds::Windowed(b) => (b, false, false),
        WindowBounds::Maximized(b) => (b, true, false),
        WindowBounds::Fullscreen(b) => (b, false, true),
    };
    SavedBounds {
        x: b.origin.x.into(),
        y: b.origin.y.into(),
        w: b.size.width.into(),
        h: b.size.height.into(),
        maximized,
        fullscreen,
    }
}

/// Focuses the window that already has `root` open, if any (VS Code does not
/// open the same folder twice).
pub fn activate_existing(root: &Path, cx: &mut App) -> bool {
    let Some(list) = cx.try_global::<OpenWindows>().map(|o| o.list.clone()) else {
        return false;
    };
    for (handle, ws) in list {
        if ws.upgrade().is_some_and(|w| w.read(cx).root() == root) {
            let _ = handle.update(cx, |_, window, _| window.activate_window());
            return true;
        }
    }
    // another ferrum process has it
    crate::ipc::others()
        .into_iter()
        .find(|i| i.roots.iter().any(|r| r == root))
        .is_some_and(|i| crate::ipc::send(&i.socket, &serde_json::json!({ "open": root })))
}

/// Another ferrum process whose folder contains `path`.
fn other_with(path: &Path) -> Option<crate::ipc::Instance> {
    crate::ipc::others()
        .into_iter()
        .find(|i| i.roots.iter().any(|r| path.starts_with(r)))
}

/// This process already shows a window: new ones go to a new process.
pub fn has_window(cx: &App) -> bool {
    cx.try_global::<OpenWindows>()
        .is_some_and(|o| o.list.iter().any(|(_, w)| w.upgrade().is_some()))
}

/// Starts another ferrum process for `root` (restoring `restore`).
fn spawn_process(root: &Path, restore: Option<WindowSession>) {
    let mut args: Vec<std::ffi::OsString> = Vec::new();
    match restore {
        Some(r) => {
            let file = crate::config::dir().join("instances").join(format!(
                "restore-{}-{}.json",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
            ));
            let _ = std::fs::create_dir_all(file.parent().unwrap_or(Path::new("/")));
            let _ = std::fs::write(&file, serde_json::to_string(&r).unwrap_or_default());
            args.extend(["--restore".into(), file.into_os_string()]);
        }
        None => args.push(root.as_os_str().to_owned()),
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    // inside Ferrum.app: let Launch Services start a new instance of the
    // bundle (a proper separate app in ⌘Tab / the Dock)
    let bundle = exe
        .ancestors()
        .find(|a| a.extension().is_some_and(|e| e == "app"))
        .map(Path::to_path_buf);
    let mut cmd = match &bundle {
        Some(b) => {
            let mut c = std::process::Command::new("/usr/bin/open");
            c.arg("-n").arg("-a").arg(b).arg("--args");
            c
        }
        None => std::process::Command::new(&exe),
    };
    cmd.args(&args)
        .env_remove("FERRUM_SOCKET")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if let Ok(mut child) = cmd.spawn() {
        // `open` exits at once; a dev binary keeps running on its own
        if bundle.is_some() {
            std::thread::spawn(move || child.wait());
        }
    }
}

/// ⌘` / ⇧⌘`: brings the next (previous) ferrum window to the front, in
/// opening order like macOS does.
pub fn cycle_windows(step: isize, cx: &mut App) {
    let list: Vec<AnyWindowHandle> = cx
        .try_global::<OpenWindows>()
        .map(|o| {
            o.list
                .iter()
                .filter(|(_, w)| w.upgrade().is_some())
                .map(|(h, _)| *h)
                .collect()
        })
        .unwrap_or_default();
    if list.len() < 2 {
        return;
    }
    let active = cx
        .active_window()
        .and_then(|a| list.iter().position(|h| h.window_id() == a.window_id()))
        .unwrap_or(0);
    let next = (active as isize + step).rem_euclid(list.len() as isize) as usize;
    let _ = list[next].update(cx, |_, window, _| window.activate_window());
}

/// Shows a Claude conversation (from a clicked notification): in the window
/// that has its project open, else in the window whose folder contains it
/// (Claude was working in a subfolder), else in a new window for it.
pub fn open_claude_session(root: PathBuf, id: String, cx: &mut App) {
    let list = cx
        .try_global::<OpenWindows>()
        .map(|o| o.list.clone())
        .unwrap_or_default();
    let others = crate::ipc::others();
    for exact in [true, false] {
        let fits = |r: &Path| {
            if exact {
                r == root
            } else {
                root.starts_with(r)
            }
        };
        for (handle, ws) in &list {
            let Some(ws) = ws.upgrade() else { continue };
            if !fits(ws.read(cx).root()) {
                continue;
            }
            let _ = handle.update(cx, |_, window, cx| {
                window.activate_window();
                ws.update(cx, |w, cx| w.open_claude_session(id.clone(), window, cx));
            });
            return;
        }
        if let Some(i) = others.iter().find(|i| i.roots.iter().any(|r| fits(r)))
            && crate::ipc::send(
                &i.socket,
                &serde_json::json!({ "open_session": id, "cwd": root }),
            )
        {
            return;
        }
    }
    let restore = WindowSession {
        root: root.clone(),
        sidebar_visible: true,
        claude_visible: true,
        side: "explorer".into(),
        claude: Some((id, None)),
        ..Default::default()
    };
    open_window(root, Some(restore), cx);
}

/// Opens a file (`ferrum some/file.rs`): in the window whose folder contains
/// it, else in a new window for its parent folder.
pub fn open_file(file: PathBuf, cx: &mut App) {
    let list = cx
        .try_global::<OpenWindows>()
        .map(|o| o.list.clone())
        .unwrap_or_default();
    for (handle, ws) in list {
        let Some(ws) = ws.upgrade() else { continue };
        if !file.starts_with(ws.read(cx).root()) {
            continue;
        }
        let _ = handle.update(cx, |_, window, cx| {
            window.activate_window();
            ws.update(cx, |w, cx| w.open_path(&file, window, cx));
        });
        return;
    }
    if let Some(i) = other_with(&file)
        && crate::ipc::send(&i.socket, &serde_json::json!({ "open": file }))
    {
        return;
    }
    let Some(root) = file.parent().map(Path::to_path_buf) else {
        return;
    };
    let restore = WindowSession {
        root: root.clone(),
        files: vec![file],
        sidebar_visible: true,
        claude_visible: true,
        side: "explorer".into(),
        ..Default::default()
    };
    open_window(root, Some(restore), cx);
}

/// Opens a workspace window, optionally restoring a saved session into it.
pub fn open_window(root: PathBuf, restore: Option<WindowSession>, cx: &mut App) {
    if restore.is_none() && activate_existing(&root, cx) {
        return;
    }
    // a folder whose window was closed earlier: its files and chats come back
    let restore = restore.or_else(|| take_closed(&root));
    if has_window(cx) {
        spawn_process(&root, restore);
        return;
    }
    let window_bounds = match restore.as_ref().and_then(|r| r.bounds.clone()) {
        Some(b) => {
            let bounds = Bounds::new(point(px(b.x), px(b.y)), size(px(b.w), px(b.h)));
            if b.fullscreen {
                WindowBounds::Fullscreen(bounds)
            } else if b.maximized {
                WindowBounds::Maximized(bounds)
            } else {
                WindowBounds::Windowed(bounds)
            }
        }
        None => {
            // cascade new windows like macOS apps do
            let n = cx.try_global::<OpenWindows>().map_or(0, |o| o.list.len()) as f32;
            let mut b = Bounds::centered(None, size(px(1400.), px(900.)), cx);
            b.origin.x += px(28. * n);
            b.origin.y += px(28. * n);
            WindowBounds::Windowed(b)
        }
    };
    let title = format!("ferrum — {}", root.display());
    let opened = cx.open_window(
        WindowOptions {
            window_bounds: Some(window_bounds),
            titlebar: Some(TitlebarOptions {
                title: Some(title.into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(12.), px((TITLE_BAR_H - 12.) / 2.))),
            }),
            // Linux: ties the window to dev.ferrum.editor.desktop (icon, taskbar grouping)
            app_id: Some(crate::APP_ID.into()),
            ..Default::default()
        },
        |window, cx| {
            let ws = cx.new(|cx| {
                let mut ws = Workspace::new(root.clone(), window, cx);
                if let Some(r) = &restore {
                    ws.restore(r, window, cx);
                }
                ws
            });
            let handle = window.window_handle();
            cx.default_global::<OpenWindows>()
                .list
                .push((handle, ws.downgrade()));
            cx.new(|cx| Root::new(ws, window, cx))
        },
    );
    if opened.is_ok() {
        save(cx);
    }
}

/// A window was closed by the user: forget it (unless the app is quitting,
/// when every window must stay in the session).
pub fn on_window_closed(id: WindowId, cx: &mut App) {
    let quitting = cx.try_global::<OpenWindows>().is_some_and(|o| o.quitting);
    if quitting {
        return;
    }
    let remaining = {
        let o = cx.default_global::<OpenWindows>();
        let before = o.list.len();
        o.list.retain(|(h, _)| h.window_id() != id);
        (before, o.list.len())
    };
    // closing the last window keeps it in the session (VS Code reopens it)
    if remaining.1 > 0 && remaining.1 < remaining.0 {
        save(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::{CLOSED_KEEP, WindowSession, remember_closed};
    use std::path::PathBuf;

    fn win(root: &str, chat: &str) -> WindowSession {
        WindowSession {
            root: PathBuf::from(root),
            claude: Some((chat.into(), None)),
            pid: 42,
            ..Default::default()
        }
    }

    #[test]
    fn closed_windows_keep_one_latest_entry_per_folder() {
        let mut closed = Vec::new();
        remember_closed(&mut closed, vec![win("/a", "1"), win("/b", "2")]);
        remember_closed(&mut closed, vec![win("/a", "3")]);
        let roots: Vec<_> = closed.iter().map(|w| w.root.clone()).collect();
        assert_eq!(roots, [PathBuf::from("/b"), PathBuf::from("/a")]);
        assert_eq!(closed[1].claude.as_ref().unwrap().0, "3");
        assert_eq!(closed[1].pid, 0);
        for i in 0..CLOSED_KEEP + 5 {
            remember_closed(&mut closed, vec![win(&format!("/x{i}"), "c")]);
        }
        assert_eq!(closed.len(), CLOSED_KEEP);
        assert_eq!(
            closed.last().unwrap().root,
            PathBuf::from(format!("/x{}", CLOSED_KEEP + 4))
        );
    }
}
