mod account;
mod agent_input;
mod agent_panel;
mod agent_tabs;
mod agent_tasks;
mod brackets;
mod comment;
mod config;
mod diff_view;
mod doc;
mod explorer;
mod files;
mod formatter;
mod fs_watch;
mod fuzzy;
mod icon;
mod image_view;
mod indent;
mod ipc;
mod keymap;
mod lsp_manager;
mod markdown_view;
mod mcp;
mod nesting;
mod quick_open;
mod recent;
mod references_view;
mod repos;
mod save_participants;
mod scm;
mod search;
mod search_engine;
mod servers;
mod session;
mod terminal;
mod terminal_panel;
mod time_stats;
mod time_view;
mod transcript;
mod ui;
mod vim_mode;
mod vscode_assets;
mod vscode_theme;
mod workspace;

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use gpui::*;

/// The desktop identity: the macOS bundle id and the Linux `.desktop` name.
pub const APP_ID: &str = "dev.ferrum.editor";

actions!(ferrum_app, [Quit]);

static RUNTIME: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime")
});

/// Tokio runtime for the agent connection (gpui has its own executor).
pub fn runtime() -> &'static tokio::runtime::Runtime {
    &RUNTIME
}

fn main() {
    // Developer command: refresh the bundled fallback assets from VS Code.
    let args: Vec<String> = std::env::args().collect();
    // Packaging: `--render-icon out.png [hue] [size]` writes the app icon (1024px).
    if args.get(1).map(String::as_str) == Some("--render-icon") {
        let out = args.get(2).cloned().unwrap_or_else(|| "icon.png".into());
        let hue = args
            .get(3)
            .and_then(|h| h.parse().ok())
            .unwrap_or(icon::DEFAULT_HUE);
        let size = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(1024);
        let png = icon::png(hue, size).expect("render icon");
        std::fs::write(&out, png).expect("write icon");
        return;
    }
    // The Linux `ferrum` command: `--open <path>` hands the path to a running
    // ferrum, plain `--open` brings one forward. Exits 1 when none is running
    // (the command then starts the app).
    if args.get(1).map(String::as_str) == Some("--open") {
        let others = ipc::others();
        let delivered = match args.get(2) {
            Some(path) => others
                .iter()
                .any(|i| ipc::send(&i.socket, &serde_json::json!({ "open": path }))),
            None => others.iter().any(|i| {
                i.roots
                    .first()
                    .is_some_and(|r| ipc::send(&i.socket, &serde_json::json!({ "open": r })))
            }),
        };
        std::process::exit(if delivered { 0 } else { 1 });
    }
    if args.get(1).map(String::as_str) == Some("--install-servers") {
        let mut done = std::collections::HashSet::new();
        let prettier = servers::ServerSpec {
            name: "prettier",
            binary: "prettier",
            args: &[],
            languages: &[],
            root_markers: &[],
            install: servers::Install::Npm(&["prettier"]),
        };
        for spec in servers::SERVERS.iter().chain(std::iter::once(&prettier)) {
            let key = match spec.install {
                servers::Install::Npm(p) => p.join(","),
                servers::Install::Uv(p) => p.to_string(),
                servers::Install::Manual(hint) => {
                    match servers::which(spec.binary) {
                        Some(p) => println!("✓ {:<28} {}", spec.binary, p.display()),
                        None => println!("✗ {:<28} not found — {hint}", spec.binary),
                    }
                    continue;
                }
            };
            if !done.insert(key) {
                continue;
            }
            let present = if spec.name == "prettier" {
                servers::bundled_prettier()
            } else {
                servers::which(spec.binary)
            };
            match present {
                Some(p) => println!("✓ {:<28} {}", spec.binary, p.display()),
                None => match servers::install(spec) {
                    Ok(()) => println!("✓ {:<28} installed", spec.binary),
                    Err(e) => println!("✗ {:<28} {e:#}", spec.binary),
                },
            }
        }
        return;
    }
    if args.get(1).map(String::as_str) == Some("--export-assets") {
        let dir = PathBuf::from(
            args.get(2)
                .map(String::as_str)
                .unwrap_or("crates/app/assets"),
        );
        match vscode_assets::export_bundled(&dir) {
            Ok(()) => println!("exported to {}", dir.display()),
            Err(e) => {
                eprintln!("export failed: {e}");
                std::process::exit(1);
            }
        }
        return;
    }
    // `ferrum <folder>` opens that folder; plain `ferrum` restores the last
    // session's windows (VS Code's window.restoreWindows: "all").
    // (`-psn_…` is a process serial number some macOS launches still pass)
    // `--restore <file>`: a window another ferrum process asked us to open
    let restore: Option<session::WindowSession> = (args.get(1).map(String::as_str)
        == Some("--restore"))
    .then(|| args.get(2))
    .flatten()
    .and_then(|f| {
        let text = std::fs::read_to_string(f).ok();
        let _ = std::fs::remove_file(f);
        serde_json::from_str(&text?).ok()
    });
    let arg_root = std::env::args()
        .nth(1)
        .filter(|a| a != "--restore")
        .filter(|a| !a.starts_with("-psn_"))
        .map(PathBuf::from)
        .map(|p| p.canonicalize().unwrap_or(p));

    // Spotlight / Dock / Finder launches get launchd's minimal PATH: take the
    // login shell's like VS Code does, so node, LSP servers, git hooks and
    // Claude's tools resolve the same as from a terminal.
    if std::env::var_os("TERM").is_none() {
        resolve_shell_path();
    }

    // Agents left behind by a ferrum that crashed (quit hooks never ran).
    kill_orphaned_agents();
    // Before any thread starts: the agent and Claude's hooks inherit it.
    ipc::export_env();

    let app = gpui_platform::application();
    // folders/files dropped on the Dock icon or opened with Ferrum in Finder
    app.on_open_urls(|urls| {
        for url in urls {
            if let Some(path) = url.strip_prefix("file://") {
                ipc::push_open(PathBuf::from(percent_decode(path)));
            }
        }
    });
    app.run(move |cx: &mut App| {
        gpui_component::init(cx);
        vscode_assets::load(cx);
        vscode_theme::apply(cx);
        workspace::bind_keys(cx);
        // Launched from a terminal there is no default app menu, so ⌘Q needs
        // an explicit action and menu bar.
        cx.on_action(|_: &Quit, cx| {
            // Runs inside the key event of a window; save once that's done so
            // every window (this one too) can report its bounds.
            cx.defer(|cx| session::quit(true, cx));
        });
        cx.bind_keys([ui::bind("cmd-q", Quit, None)]);
        // macOS window cycling (ferrum draws its own menus, so AppKit's
        // Window menu shortcuts don't exist on their own). Elsewhere the
        // window manager has its own keys for these, and Ctrl+` is the terminal.
        #[cfg(target_os = "macos")]
        cx.bind_keys([
            KeyBinding::new("cmd-`", NextWindow, None),
            KeyBinding::new("cmd-shift-`", PreviousWindow, None),
            KeyBinding::new("cmd-~", PreviousWindow, None),
            KeyBinding::new("cmd-m", Minimize, None),
        ]);
        // last: its bindings must outrank the context-free ones above
        terminal::bind_keys(cx);
        cx.on_action(|_: &NextWindow, cx| session::cycle_windows(1, cx));
        cx.on_action(|_: &PreviousWindow, cx| session::cycle_windows(-1, cx));
        cx.on_action(|_: &Minimize, cx| {
            if let Some(w) = cx.active_window() {
                let _ = w.update(cx, |_, window, _| window.minimize_window());
            }
        });
        cx.set_menus(app_menus());
        // the `ferrum` CLI, Finder and notification clicks (Claude hooks)
        ipc::listen(cx);
        cx.on_window_closed(|cx, id| {
            session::on_window_closed(id, cx);
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        match arg_root {
            // a window handed over by another ferrum process
            _ if restore.is_some() => {
                let w = restore.clone().unwrap_or_default();
                session::open_window(w.root.clone(), Some(w), cx);
            }
            Some(path) if path.is_file() => session::open_file(path, cx),
            Some(root) => session::open_window(root, None, cx),
            None => {
                let windows = session::load();
                if windows.is_empty() {
                    // an app launch starts in `/`: use home instead
                    let cwd = std::env::current_dir().ok().filter(|d| d != Path::new("/"));
                    let cwd = cwd
                        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
                        .unwrap_or_else(|| "/".into());
                    session::open_window(cwd.canonicalize().unwrap_or(cwd), None, cx);
                }
                for w in windows {
                    session::open_window(w.root.clone(), Some(w), cx);
                }
            }
        }
        // everything asked for was already open in other ferrum processes
        if !session::has_window(cx) {
            cx.quit();
            return;
        }
        cx.activate(true);
        // The process exits right after quit, so connection destructors never
        // run: kill agent process trees (npx -> node -> claude) explicitly.
        cx.on_app_quit(|cx| {
            time_stats::flush_all(cx);
            session::on_exit(cx);
            async { kill_child_process_groups() }
        })
        .detach();
    });
}

/// SIGTERM the process group of every direct child. Agents are spawned in
/// their own group (see agent-client-protocol's ChildGuard), so this takes
/// down the whole npx -> node -> claude chain.
fn kill_child_process_groups() {
    let me = std::process::id().to_string();
    let Ok(out) = std::process::Command::new("pgrep")
        .args(["-P", &me])
        .output()
    else {
        return;
    };
    for pid in String::from_utf8_lossy(&out.stdout).split_whitespace() {
        if pid.parse::<u32>().is_ok() {
            let _ = std::process::Command::new("kill")
                .args(["-TERM", &format!("-{pid}")])
                .status();
        }
    }
}

actions!(window_menu, [NextWindow, PreviousWindow, Minimize]);

fn app_menus() -> Vec<Menu> {
    use workspace::*;
    vec![
        Menu {
            name: "ferrum".into(),
            items: vec![MenuItem::action("Quit ferrum", Quit)],
            disabled: false,
        },
        Menu {
            name: "File".into(),
            items: vec![
                MenuItem::action("New Window", NewWindow),
                MenuItem::action("Open Folder...", OpenFolder),
                MenuItem::action("Open Recent...", OpenRecent),
                MenuItem::separator(),
                MenuItem::action("Go to File...", QuickOpenFile),
                MenuItem::separator(),
                MenuItem::action("Save", Save),
                MenuItem::action("Close Editor", CloseEditor),
                MenuItem::action("Close Window", CloseWindow),
                MenuItem::action("Reopen Closed Editor", ReopenClosedEditor),
            ],
            disabled: false,
        },
        Menu {
            name: "View".into(),
            items: vec![
                MenuItem::action("Command Palette...", CommandPalette),
                MenuItem::separator(),
                MenuItem::action("Explorer", ShowExplorer),
                MenuItem::action("Source Control", ShowScm),
                MenuItem::action("Toggle Primary Side Bar", ToggleSidebar),
                MenuItem::action("Toggle Secondary Side Bar", ToggleAgentPanel),
                MenuItem::separator(),
                MenuItem::action("Go to Line/Column...", GoToLine),
            ],
            disabled: false,
        },
        Menu {
            name: "Window".into(),
            items: vec![
                MenuItem::action("Minimize", Minimize),
                MenuItem::separator(),
                MenuItem::action("Next Window", NextWindow),
                MenuItem::action("Previous Window", PreviousWindow),
            ],
            disabled: false,
        },
    ]
}

/// Agent trees spawned by ferrum (its installed `claude-agent-acp`, or
/// `npm exec ...claude-agent-acp` via npx) whose parent died (re-parented to
/// launchd, ppid 1) are orphans from a crashed ferrum: terminate their groups.
/// On Linux orphans go to init or to the session's `systemd --user`.
fn kill_orphaned_agents() {
    let Ok(out) = std::process::Command::new("ps")
        .args(["-Ao", "pid=,ppid=,pgid=,command="])
        .output()
    else {
        return;
    };
    let out = String::from_utf8_lossy(&out.stdout);
    for pgid in orphaned_agent_groups(&out) {
        let _ = std::process::Command::new("kill")
            .args(["-TERM", &format!("-{pgid}")])
            .status();
    }
}

/// Process groups of orphaned agents in `ps -Ao pid=,ppid=,pgid=,command=` output.
fn orphaned_agent_groups(ps: &str) -> Vec<&str> {
    let rows: Vec<(&str, &str, &str, String)> = ps
        .lines()
        .filter_map(|line| {
            let mut f = line.split_whitespace();
            let (pid, ppid, pgid) = (f.next()?, f.next()?, f.next()?);
            Some((pid, ppid, pgid, f.collect::<Vec<_>>().join(" ")))
        })
        .collect();
    // processes that adopt orphans: pid 1 and systemd's per-user manager
    let reaper = |pid: &str| {
        pid == "1"
            || rows.iter().any(|(p, _, _, cmd)| {
                *p == pid
                    && cmd
                        .split_whitespace()
                        .next()
                        .is_some_and(|exe| exe.ends_with("/systemd"))
                    && cmd.contains("--user")
            })
    };
    rows.iter()
        .filter(|(_, ppid, _, cmd)| {
            let ours = (cmd.contains("ferrum/servers/")
                && cmd.contains("node_modules/.bin/claude-agent-acp"))
                || (cmd.starts_with("npm exec") && cmd.contains("claude-agent-acp"));
            ours && reaper(ppid)
        })
        .map(|(_, _, pgid, _)| *pgid)
        .collect()
}

/// Replaces PATH with the login shell's (`$SHELL -l -i`), bounded to 5 s.
/// Must run before any thread starts (it changes the process environment).
fn resolve_shell_path() {
    let fallback = if cfg!(target_os = "macos") {
        "/bin/zsh"
    } else {
        "/bin/bash"
    };
    let shell = std::env::var("SHELL").unwrap_or_else(|_| fallback.into());
    let script = r#"printf '__FERRUM_PATH__%s__FERRUM_END__' "$PATH""#;
    let Ok(mut child) = std::process::Command::new(&shell)
        .args(["-l", "-i", "-c", script])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
    else {
        return;
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(20))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
        }
    }
    let mut out = String::new();
    if let Some(mut stdout) = child.stdout.take() {
        let _ = std::io::Read::read_to_string(&mut stdout, &mut out);
    }
    let path = out
        .split_once("__FERRUM_PATH__")
        .and_then(|(_, rest)| rest.split_once("__FERRUM_END__"))
        .map(|(p, _)| p);
    if let Some(path) = path.filter(|p| !p.is_empty()) {
        // SAFETY: called at the top of main, while the process is single-threaded.
        unsafe { std::env::set_var("PATH", path) };
    }
}

/// `%20` etc. in `file://` URLs from Finder.
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Some(v) = std::str::from_utf8(&b[i + 1..i + 3])
                .ok()
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod main_tests {
    #[test]
    fn finds_orphaned_agents() {
        let ps = "\
    1     0     1 /sbin/init
  900     1   900 /usr/lib/systemd/systemd --user
 2000   900  2000 node /home/u/.config/ferrum/servers/node_modules/.bin/claude-agent-acp
 2100     1  2100 npm exec @zed-industries/claude-agent-acp
 2200  3000  2200 node /home/u/.config/ferrum/servers/node_modules/.bin/claude-agent-acp
 2300     1  2300 node --import /home/u/.local/share/ferrum/servers/adapter.mjs /home/u/.local/share/ferrum/servers/agent/current/node_modules/.bin/claude-agent-acp
 3000   900  3000 /home/u/.local/lib/ferrum/ferrum /home/u/x
 3100     1  3100 node server.js";
        assert_eq!(super::orphaned_agent_groups(ps), ["2000", "2100", "2300"]);
    }

    #[test]
    fn decodes_file_urls() {
        assert_eq!(
            super::percent_decode("/a%20b/%D1%82%D0%B5%D1%81%D1%82"),
            "/a b/тест"
        );
        assert_eq!(super::percent_decode("/x%2"), "/x%2");
        assert_eq!(super::percent_decode("/x%тест"), "/x%тест");
    }
}
