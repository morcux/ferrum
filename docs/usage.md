# Using ferrum

Shortcuts are written for macOS; on Linux ⌘ is Ctrl (see [Linux](#linux)).

## Editor, search and chat

Search: ⇧⌘F finds in files (Aa / whole word / regex, files to include /
exclude, `.gitignore` and `search.exclude` respected), ⇧⌘H replaces.
Python: ty gets the project's virtualenv (`.venv`, `venv`) as VIRTUAL_ENV and
restarts by itself when packages are installed or removed there (`pip install`,
`uv add` / `uv sync`). ⇧⌘P "Restart Language Servers (LSP)" restarts them all.

Keys: cmd-s save, cmd-w close editor, cmd-r Open Recent, cmd-shift-e Explorer,
ctrl-shift-g Source Control. Files auto-save if VS Code's files.autoSave is afterDelay.

Look: layout, icons and colors come from your local VS Code install and
settings — codicons (`out/media/codicon.ttf`), Seti file icons
(`extensions/theme-seti`), language names (`contributes.languages`), workbench
colors with VS Code defaults. See `vscode_assets.rs`, `vscode_theme.rs`.

Theme: on startup ferrum imports your current VS Code color theme
(`workbench.colorTheme`, `workbench.colorCustomizations`) and editor font
(`editor.fontFamily`, `editor.fontSize`). See `crates/app/src/vscode_theme.rs`.

Claude panel: `+` starts a new conversation, the clock icon lists past
conversations for this project (the same ones the VS Code extension shows,
from `~/.claude/projects`), click one to resume it with full history.
Input: Enter sends, shift+Enter new line, shift+Tab cycles the mode, `/`
completes slash commands, `@` mentions project files (their content is sent
along), ⌘V pastes screenshots, files/images can be dropped on the panel.
Sending while Claude works injects the message into the running turn.
If you then stop the step before Claude has read it, the message is sent again
and Claude goes on with it. "Run in background" under a running command or
subagent lets Claude go on while it keeps running
(both through `crates/app/src/agent_panel/adapter.mjs`).
Claude's questions (AskUserQuestion) show as a card with the options and an
"Other" box; subagents' tool calls are nested under their Task; the ring
under the input shows how full the context is (hover for the numbers), and
compaction appears in the timeline. The button next to it counts the agents at
work and opens the list of agents and background tasks.
"+" opens another conversation in a tab while the current one keeps working.
MCP: the `MCP` pill (or `/mcp`) lists the session's MCP servers with their
status, tool count or error; the switch turns a server off / on (Claude Code
remembers it for the project), "Reconnect" retries one (the plug
button at the top: all that lost connection, without signing in to connectors
that were not connected), and "Sign in" opens
the server's OAuth page from a card in the chat. It runs the adapter's
`/mcp` commands outside the chat, so it waits while Claude is working.
Your own messages can be selected and copied like the replies (hover for a
copy button).
If ferrum isn't in front when Claude needs a permission or an answer, your
Claude Code `Notification` hooks run (as the CLI / VS Code would).
⌘L adds the selection to the chat as `@file#L10-30` (only those lines are
sent). Hovering a ty/ruff problem shows "Fix with Claude", which sends the
error with the code around it.

Markdown: the Edit | Preview switch above a `.md` file (or ⇧⌘V) shows it
rendered, following unsaved edits; other Markdown files then open the same way.
Links open files (`file.rs#L10` at the line), images from the web are not loaded
(`crates/app/src/markdown_view.rs`).

Documents (`crates/app/src/doc/`), read-only: Excel and ODS with sheet tabs, PDF
(macOS), Word and PowerPoint as text with headings, lists, tables and images but
without the page layout; `.doc`, `.rtf` and `.odt` need macOS. CSV/TSV has the same
Edit | Preview switch, with a table as the preview (⌘C copies the cell). ⌥⌘O, the
explorer's menu or the button above a document opens a file in the system's
default app; files with no preview offer the same.

Terminal: ⌃` or ⌘J toggles the panel under the editor, ⌘W closes the focused terminal, ⌃⇧` opens another one;
"Terminal: Run Selected Text in Active Terminal" sends the selection or the
current line.

Linked folders: "Workspaces: Add Folder to Workspace..." adds another folder
to the window (e.g. a project next to its infra repo). It shows in the
Explorer, in ⌘P, in the terminal's "+" menu, and Claude may read, edit and
run commands there (ACP `additionalDirectories`, for conversations started
after adding it). The status bar shows the blame of the current line.

Accounts: when the claude.ai login changes under a running conversation
(`claude /login`, or claude-swap switching by hand or by itself near a limit),
ferrum restarts that conversation's agent on the new account once the current
turn ends and resumes the conversation, so the connectors listed are the new
account's (`crates/app/src/account.rs`).

Pills under the input pick the model, effort and fast mode; the choice is
remembered in `~/.config/ferrum/claude.json` for new conversations.
The agent is `@agentclientprotocol/claude-agent-acp`, installed into
`~/.local/share/ferrum/servers` and updated in the background on start.

Time: ferrum counts how long you work on each project, i.e. while its window is
in front and gets input; after 5 minutes without any the clock pauses. The
status bar shows today's time for the open project; click it (or ⇧⌘P "Time: Show
Time per Project") for all projects over today, 7 days, 30 days or all time.
The data stays in `~/.config/ferrum/time.json` (`crates/app/src/time_stats.rs`).

## Files and Source Control

Changes made outside ferrum (terminal, `git init` / `checkout`, other editors)
are picked up by a file watcher: open files reload (unsaved edits are kept),
the tree, Source Control and the list of repositories refresh.

Source Control: hover "Changes" / "Staged Changes" (or a repository's row) for
Stage All / Unstage All; files with merge conflicts are left alone (a file whose
conflict markers are gone counts as resolved and shows as modified). With
several repositories the eye on a repository's row hides it, and its files no
longer count in the badge; "Hidden" at the bottom of the list brings it back
(remembered in `~/.config/ferrum/hidden_repos.json`).

Explorer: New File / New Folder (header buttons or right click; a name like
`a/b/c.rs` creates the folders), Rename (F2), Delete to the Trash (⌘⌫ or
Delete; `explorer.confirmDelete: false` skips the question).
Drag files onto a folder to move them (hold ⌥ to copy); files dropped from
Finder are copied in; files dragged into the Claude chat become `@path`
mentions (images are attached). ⌘C / ⌘X / ⌘V copy, cut and paste files
(files copied in Finder paste too; a copy next to the original is named
"name copy"). ⌥⌘C / ⇧⌥⌘C copy the path / relative path, ⌥⌘R reveals in
Finder, ⌘L mentions the file in the chat, ⌘↓ opens it: on the explorer's
selection when it has focus, else on the active editor.
⌘P also takes paths: `/tmp/review.png`, `~/Downloads/`, `./src/` list that
folder as you type; Tab or Enter on a folder goes into it, ⌘Enter opens the
folder in a new window.
⌘/ toggles line comments on the selected lines (`crates/app/src/comment.rs`
has the per-language comment syntax).

With Vim mode on, normal mode has a solid block cursor and insert mode the
thin caret.

## Configuration (VS Code-compatible, no VS Code needed)

On first run ferrum imports VS Code's `settings.json`, `keybindings.json`,
the current color theme (resolved to `themes/<name>.json`) and recent folders
into `~/.config/ferrum/`, and from then on reads only those files.
Re-import: Command Palette → "Preferences: Import VS Code Settings".

## Language servers

`crates/lsp` is a small async LSP client. Servers mirror the VS Code setup
(ruff + ty, gopls, rust-analyzer, clangd, TS/JSON/HTML/CSS). They are looked
up in `~/.local/share/ferrum/servers`, then PATH; missing npm/uv ones are
installed there automatically (or: `cargo run -p app -- --install-servers`).
Formatting follows `editor.defaultFormatter`.

`~/.config/ferrum/keybindings.json` (VS Code's format) binds any key to a
command from the Command Palette or to a `runCommands` chain, e.g. ⌘S as
organize imports → format → save. `when` understands `&&`, `||`, `!`, `==`,
`!=` with `editorTextFocus`, `terminalFocus`, `editorLangId`,
`resourceExtname`, `resourceFilename`, `vim.mode`; other context keys don't
block a binding. Bindings to commands ferrum doesn't have, chords
("cmd+k cmd+s") and `-command` removals are skipped. Read at window start.

## Without VS Code

ferrum reads VS Code live when installed and saves a snapshot of your theme +
relevant settings to `~/.config/ferrum/vscode-snapshot.json`. On a machine
without VS Code, copy that file there; otherwise ferrum falls back to bundled
codicons, Seti icons and the Dark Modern theme (`crates/app/assets`, see
NOTICE.md). Test the fallback with `FERRUM_NO_VSCODE=1`.

## Linux

Differences from macOS:

- Shortcuts use Ctrl where this README says ⌘ (Ctrl+P, Ctrl+Shift+P, Ctrl+S,
  Ctrl+B, Ctrl+J ...), as VS Code does on Linux. Window switching and
  minimizing are the window manager's.
- Terminal: Ctrl+Shift+C / Ctrl+Shift+V copy and paste. Ctrl+C, Ctrl+R,
  Ctrl+S, Ctrl+W, Ctrl+L, Ctrl+O and Ctrl+G go to the shell; Ctrl+P, Ctrl+B,
  Ctrl+J and Ctrl+Q stay with ferrum. Close a terminal with its tab's × or by
  exiting the shell.
- With Vim mode on, Ctrl keys Vim uses (Ctrl+W, Ctrl+B, Ctrl+F ...) go to Vim
  first, as with VSCodeVim.
- Where the desktop draws no title bar (GNOME on Wayland), ferrum's own title
  bar gets minimize / maximize / close buttons and moves the window.
- The Claude panel and the npm-based language servers need Node.js (`npm`)
  on PATH.
- VS Code is found in `/usr/share/code`, `/usr/lib/code`, `/opt`, snap and
  Flatpak; its settings in `~/.config/Code/User`.
