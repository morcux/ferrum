# ferrum

A small native code editor in Rust with Claude Code (or any
[ACP](https://agentclientprotocol.com) agent) built in. It looks and behaves like
VS Code and takes over its theme, settings and keybindings, on
[GPUI](https://www.gpui.rs) instead of Electron. macOS and Linux.

- Editor with tree-sitter highlighting, language servers, Vim mode, a diff view
- Claude panel: several conversations at once, permissions, questions, MCP servers
- Source Control for many repositories in one folder, blame, git gutter
- Terminal, search and replace in files, quick open
- Viewers for images, Markdown, CSV, Excel, PDF, Word and PowerPoint

[docs/usage.md](docs/usage.md) describes the features, shortcuts and settings.

## Install

    curl -fsSL https://raw.githubusercontent.com/morcux/ferrum/main/install.sh | sh

Installs Ferrum for the current user (no root), or updates it. It takes the latest
release; where there is none for the machine, it builds from source, installing
Rust if needed. Then open Ferrum from Spotlight or the app menu, or run `ferrum .`.

The Claude panel needs [Node.js](https://nodejs.org) and a Claude Code login
(`claude /login`).

From a clone, `packaging/macos/install.sh` or `packaging/linux/install.sh` builds
and installs the working copy.

### macOS

Installs `~/Applications/Ferrum.app` (Spotlight, Dock,
Finder "Open With") and the `ferrum` command in `~/.local/bin`:
`ferrum .`, `ferrum path/to/file.rs` (a running Ferrum opens it through
`~/.config/ferrum/instances/<pid>.sock`; otherwise the app starts). Launched from
Spotlight/Dock, Ferrum takes `PATH` from your login shell like VS Code.
Re-run the script to update. Every window is its own process, so each is a
separate app in ⌘Tab and the Dock, with its own random icon color (a
"Fe" with a mirrored F, `crates/app/src/icon.rs`). ⌘Q quits all windows (they are
restored next time); closing a window closes just that one.

### Linux

Installs `~/.local/lib/ferrum/ferrum`, the `ferrum` command in `~/.local/bin`
(`ferrum .`, `ferrum path/to/file.rs`), an app menu entry with "Open With"
(`~/.local/share/applications/dev.ferrum.editor.desktop`) and icons. The
script lists the packages to install when something needed for the build is
missing (a C/C++ toolchain, pkg-config, Rust via rustup, and the dev packages of
fontconfig, libxcb, libxkbcommon and libxkbcommon-x11). Re-run it to update;
`packaging/linux/uninstall.sh` removes it. Wayland and X11 both work; the GPU
needs a Vulkan driver (Mesa's is enough).

## Development

A tag such as `v0.1.0` makes GitHub Actions build and publish a release
(`.github/workflows/release.yml`).

Rust 1.100.1 is pinned in `rust-toolchain.toml` (gpui needs it). On macOS the
Command Line Tools are enough, full Xcode isn't required.

    cargo run -p app -- ~/path/to/project
    cargo test
    cargo clippy --all-targets
    cargo fmt -p app -p agent -p git -p lsp -p vim   # not `--all`: leave vendor/ alone

Tests marked `#[ignore]` need something installed (VS Code, language servers) or
an environment variable; each says what. The document viewers can be drawn to
PNG files without a window (macOS):

    DOCS=a.pdf SHOTS=/tmp cargo test -p app doc_screenshots -- --ignored

The agent core also runs in a terminal; when `[permission]` appears, type the
option number:

    cargo run -p agent --example chat
    cargo run -p agent --example chat -- gemini --experimental-acp

### Layout

- `crates/app` — the GPUI application: windows, editor, panels, viewers.
- `crates/agent` — ACP client. Spawns the agent process, exposes `AgentCommand`
  (in) / `AgentEvent` (out) channels. No UI.
- `crates/lsp` — small async LSP client.
- `crates/git` — git2-based: repositories, status, staging, diffs, blame.
- `crates/vim` — Vim engine with VSCodeVim-compatible settings. No UI.
- `packaging` — install scripts, and `ferrum-mv`, which moves a project folder
  together with its Claude Code chats.
- `vendor` — gpui-component and gpui-base with local changes, listed in
  [FERRUM_PATCH.md](vendor/gpui-component/FERRUM_PATCH.md).

## License

[Apache-2.0](LICENSE). `vendor/` is Apache-2.0 (license files inside). Bundled icons and fonts are listed
in [crates/app/assets/NOTICE.md](crates/app/assets/NOTICE.md).
