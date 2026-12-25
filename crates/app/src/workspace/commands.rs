//! The Command Palette, the other quick pickers, and running a command.

use super::*;

impl Workspace {
    pub(super) fn commands(&self) -> Vec<Command> {
        let c = |id, title, keys| Command { id, title, keys };
        let mut v = vec![
            c("workbench.action.quickOpen", "Go to File...", "⌘P"),
            c("workbench.action.showCommands", "Show All Commands", "⇧⌘P"),
            c("workbench.action.gotoLine", "Go to Line/Column...", "⌃G"),
            c(
                "workbench.action.gotoSymbol",
                "Go to Symbol in Editor...",
                "⇧⌘O",
            ),
            c("workbench.action.openRecent", "File: Open Recent...", "⌃R"),
            c("workbench.action.newWindow", "New Window", "⇧⌘N"),
            c(
                "workbench.action.files.openFolder",
                "File: Open Folder...",
                "⌘O",
            ),
            c("workbench.action.files.save", "File: Save", "⌘S"),
            c(
                "workbench.action.closeActiveEditor",
                "View: Close Editor",
                "⌘W",
            ),
            c(
                "workbench.action.reopenClosedEditor",
                "View: Reopen Closed Editor",
                "⇧⌘T",
            ),
            c("workbench.view.explorer", "View: Show Explorer", "⇧⌘E"),
            c("workbench.view.scm", "View: Show Source Control", "⌃⇧G"),
            c(
                "workbench.action.selectTheme",
                "Preferences: Color Theme",
                "⌘K ⌘T",
            ),
            c("actions.find", "Find", "⌘F"),
            c("editor.action.startFindReplaceAction", "Replace", "⌥⌘F"),
            c(
                "workbench.action.findInFiles",
                "Search: Find in Files",
                "⇧⌘F",
            ),
            c(
                "workbench.action.replaceInFiles",
                "Search: Replace in Files",
                "⇧⌘H",
            ),
            c(
                "workbench.action.toggleSidebarVisibility",
                "View: Toggle Primary Side Bar Visibility",
                "⌘B",
            ),
            c(
                "workbench.action.toggleAuxiliaryBar",
                "View: Toggle Secondary Side Bar Visibility",
                "⌥⌘B",
            ),
            c(
                "claude-vscode.insertAtMention",
                "Claude Code: Add Selection to Chat",
                "⌘L",
            ),
            c(
                "workbench.action.terminal.toggleTerminal",
                "View: Toggle Terminal",
                "⌃`",
            ),
            c(
                "workbench.action.togglePanel",
                "View: Toggle Panel Visibility",
                "⌘J",
            ),
            c(
                "workbench.action.terminal.new",
                "Terminal: Create New Terminal",
                "⌃⇧`",
            ),
            // off macOS Ctrl+W in a terminal belongs to the shell
            c(
                "workbench.action.terminal.kill",
                "Terminal: Kill the Active Terminal Instance",
                if cfg!(target_os = "macos") {
                    "⌘W"
                } else {
                    ""
                },
            ),
            c(
                "workbench.action.terminal.killAll",
                "Terminal: Kill All Terminals",
                "",
            ),
            c(
                "workbench.action.addRootFolder",
                "Workspaces: Add Folder to Workspace...",
                "",
            ),
            c(
                "workbench.action.terminal.runSelectedText",
                "Terminal: Run Selected Text in Active Terminal",
                "",
            ),
            c(
                "workbench.files.action.refreshFilesExplorer",
                "File: Refresh Explorer",
                "",
            ),
            c("git.refresh", "Git: Refresh", ""),
            c("git.commit", "Git: Commit", ""),
            c(
                "claude-vscode.newConversation",
                "Claude Code: New Conversation",
                "",
            ),
            c(
                "claude-vscode.pastConversations",
                "Claude Code: Open Past Conversations",
                "",
            ),
            c("claude-vscode.focus", "Claude Code: Focus Input", ""),
        ];
        v.push(c("ferrum.showTime", "Time: Show Time per Project", ""));
        v.push(c("toggleVim", "Vim: Toggle Vim Mode", ""));
        v.push(c("editor.action.formatDocument", "Format Document", "⇧⌥F"));
        v.push(c("editor.action.commentLine", "Toggle Line Comment", "⌘/"));
        v.push(c(
            "editor.action.referenceSearch.trigger",
            "Peek References",
            "⇧F12",
        ));
        v.push(c(
            "references-view.findReferences",
            "Find All References",
            "⇧⌥F12",
        ));
        v.push(c(
            "editor.action.marker.next",
            "Go to Next Problem (Error, Warning, Info)",
            "F8",
        ));
        v.push(c(
            "editor.action.marker.prev",
            "Go to Previous Problem (Error, Warning, Info)",
            "⇧F8",
        ));
        v.push(c(
            "editor.action.organizeImports",
            "Organize Imports",
            "⇧⌥O",
        ));
        v.push(c(
            "ferrum.installLanguageServers",
            "Install Language Servers",
            "",
        ));
        v.push(c(
            "ferrum.restartLanguageServers",
            "Restart Language Servers (LSP)",
            "",
        ));
        v.push(c(
            "ferrum.importVSCodeSettings",
            "Preferences: Import VS Code Settings",
            "",
        ));
        v.push(c(
            "markdown.showPreview",
            "View: Toggle Preview (Markdown, CSV)",
            "⇧⌘V",
        ));
        v.push(c(
            "workbench.action.files.copyPathOfActiveFile",
            "File: Copy Path of Active File",
            "⌥⌘C",
        ));
        v.push(c(
            "workbench.action.files.copyRelativePathOfActiveFile",
            "File: Copy Relative Path of Active File",
            "⇧⌥⌘C",
        ));
        v.push(c(
            "workbench.action.files.revealActiveFileInWindows",
            "File: Reveal Active File in Finder",
            "⌥⌘R",
        ));
        v.push(c(
            "ferrum.openInDefaultApp",
            "File: Open in Default App",
            "⌥⌘O",
        ));
        v.push(c(
            "toggle.diff.renderSideBySide",
            "Diff Editor: Toggle Inline View",
            "",
        ));
        v
    }

    pub(super) fn open_quick(&mut self, prefix: &str, window: &mut Window, cx: &mut Context<Self>) {
        let recent_files: Vec<PathBuf> = self
            .state
            .file_history(&self.root)
            .into_iter()
            .filter(|p| self.active().is_none_or(|f| &f.path != p))
            .collect();
        let recent_cmds: Vec<&'static str> = {
            let cmds = self.commands();
            self.state
                .recent_commands()
                .iter()
                .filter_map(|id| cmds.iter().find(|c| c.id == id).map(|c| c.id))
                .collect()
        };
        let (root, cmds) = (self.root.clone(), self.commands());
        let extra = self.linked_roots(cx);
        let quick = cx.new(|cx| {
            QuickOpen::new(root, prefix, recent_files, cmds, recent_cmds, window, cx)
                .with_extra_roots(extra)
        });
        // symbols of the active file for `@` (typed now or later)
        let symbols = match self.active() {
            Some(f) => self.lsp.read(cx).document_symbols(&f.path, cx),
            None => Task::ready(Vec::new()),
        };
        let weak = quick.downgrade();
        cx.spawn(async move |_, cx| {
            let symbols = symbols.await;
            let _ = weak.update(cx, |q, cx| q.set_symbols(symbols, cx));
        })
        .detach();
        self.show_quick(quick, window, cx);
    }

    /// ⌘K ⌘T: Preferences: Color Theme.
    pub(super) fn open_theme_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let themes = vscode_theme::list_themes();
        let current = vscode_theme::current_theme_name();
        let quick = cx.new(|cx| QuickOpen::themes(themes, current, window, cx));
        self.show_quick(quick, window, cx);
    }

    pub(super) fn open_recent_folders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let folders = self.state.recent_folders(&self.root);
        let quick = cx.new(|cx| QuickOpen::recent_folders(folders, window, cx));
        self.show_quick(quick, window, cx);
    }

    fn show_quick(
        &mut self,
        quick: Entity<QuickOpen>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sub = cx.subscribe_in(
            &quick,
            window,
            |this, _, ev: &QuickOpenEvent, window, cx| {
                if let QuickOpenEvent::PreviewTheme(name) = ev {
                    // after this event (the picker is being updated right now)
                    let name = name.clone();
                    cx.defer(move |cx| vscode_theme::apply_theme(Some(&name), cx));
                    return;
                }
                this.close_quick(window, cx);
                match ev {
                    QuickOpenEvent::PreviewTheme(_) => {}
                    QuickOpenEvent::SetTheme(name) => {
                        let name = name.clone();
                        vscode_theme::save_theme_choice(&name);
                        cx.defer(move |cx| {
                            vscode_theme::apply_theme(None, cx);
                            // the other ferrum windows (processes) follow
                            for other in crate::ipc::others() {
                                crate::ipc::send(
                                    &other.socket,
                                    &serde_json::json!({ "reload_theme": true }),
                                );
                            }
                        });
                    }
                    QuickOpenEvent::OpenFile(p) => {
                        let p = p.clone();
                        this.open(&p, window, cx);
                        this.explorer.update(cx, |e, cx| e.reveal(&p, cx));
                    }
                    QuickOpenEvent::OpenFolder(p, new_window) => {
                        // We're inside this workspace's update, and looking for the
                        // folder in other windows reads every workspace (this one
                        // too): do it after the update.
                        let (p, new_window) = (p.clone(), *new_window);
                        let ws = cx.entity();
                        window.defer(cx, move |window, cx| {
                            if new_window {
                                crate::session::open_window(p, None, cx);
                            } else if !crate::session::activate_existing(&p, cx) {
                                ws.update(cx, |this, cx| this.switch_project(p, window, cx));
                            }
                        });
                    }
                    QuickOpenEvent::Run(id) => this.run_command(id, window, cx),
                    QuickOpenEvent::GotoLine(line, col) => {
                        this.show_source(window, cx);
                        if let Some(f) = this.active() {
                            let pos = gpui_component::input::Position::new(
                                line.saturating_sub(1),
                                col.unwrap_or(1).saturating_sub(1),
                            );
                            f.editor
                                .update(cx, |s, cx| s.set_cursor_position(pos, window, cx));
                        }
                    }
                    QuickOpenEvent::GotoSymbol(line, col) => {
                        if let Some(path) = this.active().map(|f| f.path.clone()) {
                            let pos = lsp::lsp_types::Position::new(*line, *col);
                            this.open_at(&path, pos, window, cx);
                            if this
                                .vim
                                .as_ref()
                                .is_some_and(|v| v.engine.mode() == vim::Mode::Normal)
                                && let Some(e) = this.active().map(|f| f.editor.clone())
                            {
                                let c = e.read(cx).selected_range().start;
                                crate::vim_mode::apply(
                                    &e,
                                    vec![vim::Effect::Cursor(c)],
                                    window,
                                    cx,
                                );
                            }
                        }
                    }
                    QuickOpenEvent::Dismiss => {}
                }
            },
        );
        quick.update(cx, |q, cx| q.focus(window, cx));
        self.quick = Some((quick, sub));
        cx.notify();
    }

    fn close_quick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.quick.take().is_some() {
            self.restore_focus(window, cx);
            cx.notify();
        }
    }

    pub(super) fn run_command(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.state.touch_command(id);
        self.state.save();
        match id {
            "workbench.action.quickOpen" => self.open_quick("", window, cx),
            "workbench.action.showCommands" => self.open_quick(">", window, cx),
            "workbench.action.gotoLine" => self.open_quick(":", window, cx),
            "workbench.action.gotoSymbol" => self.open_quick("@", window, cx),
            "workbench.action.openRecent" => self.open_recent_folders(window, cx),
            "workbench.action.selectTheme" => self.open_theme_picker(window, cx),
            "workbench.action.newWindow" => pick_folder(true, None, cx),
            "workbench.action.files.openFolder" => {
                pick_folder(false, Some(cx.entity().downgrade()), cx)
            }
            "workbench.action.files.save" => self.on_save(&Save, window, cx),
            "workbench.action.closeActiveEditor" => self.on_close(&CloseEditor, window, cx),
            "workbench.action.reopenClosedEditor" => self.reopen_closed(window, cx),
            "workbench.view.explorer" => self.reveal_side(SideView::Explorer, cx),
            "workbench.view.scm" | "git.commit" => self.reveal_side(SideView::Scm, cx),
            "markdown.showPreview" => self.toggle_preview(window, cx),
            "workbench.action.files.copyPathOfActiveFile" => {
                window.dispatch_action(Box::new(CopyPath), cx)
            }
            "workbench.action.files.copyRelativePathOfActiveFile" => {
                window.dispatch_action(Box::new(CopyRelativePath), cx)
            }
            "workbench.action.files.revealActiveFileInWindows" => {
                window.dispatch_action(Box::new(RevealInFinder), cx)
            }
            "ferrum.showTime" => self.show_time(window, cx),
            "ferrum.openInDefaultApp" => window.dispatch_action(Box::new(OpenInDefaultApp), cx),
            "actions.find" | "editor.action.startFindReplaceAction" => {
                self.show_source(window, cx);
                if let Some(f) = self.active() {
                    let editor = f.editor.clone();
                    editor.update(cx, |s, cx| s.focus(window, cx));
                    let replace = id == "editor.action.startFindReplaceAction";
                    // after the focus change lands, so the editor receives it
                    window.defer(cx, move |window, cx| {
                        if replace {
                            window.dispatch_action(Box::new(gpui_component::input::Replace), cx);
                        } else {
                            window.dispatch_action(Box::new(gpui_component::input::Search), cx);
                        }
                    });
                }
            }
            "workbench.view.search" | "workbench.action.findInFiles" => {
                self.show_search(false, window, cx)
            }
            "workbench.action.replaceInFiles" => self.show_search(true, window, cx),
            "workbench.action.toggleSidebarVisibility" => self.toggle_sidebar(window, cx),
            "workbench.action.toggleAuxiliaryBar" => self.toggle_agent(window, cx),
            "claude-vscode.insertAtMention" => self.add_selection_to_chat(window, cx),
            "workbench.action.terminal.toggleTerminal" => self.toggle_terminal(window, cx),
            "workbench.action.togglePanel" => self.toggle_panel(window, cx),
            "workbench.action.terminal.new" => self.new_terminal(window, cx),
            "workbench.action.terminal.kill" => {
                self.terminal.update(cx, |t, cx| t.kill_active(window, cx))
            }
            "workbench.action.terminal.killAll" => {
                self.terminal.update(cx, |t, cx| t.kill_all(window, cx))
            }
            "workbench.action.addRootFolder" => self.add_folder(window, cx),
            "workbench.action.terminal.runSelectedText" => {
                self.run_selection_in_terminal(window, cx)
            }
            "workbench.files.action.refreshFilesExplorer" | "git.refresh" => {
                self.on_refresh(&Refresh, window, cx)
            }
            "claude-vscode.newConversation" => {
                self.show_agent(cx);
                self.agent
                    .update(cx, |a, cx| a.new_conversation(window, cx))
            }
            "claude-vscode.pastConversations" => {
                self.show_agent(cx);
                self.agent.update(cx, |a, cx| a.toggle_history(cx))
            }
            "claude-vscode.focus" => {
                self.show_agent(cx);
                self.agent.update(cx, |a, cx| a.focus_input(window, cx))
            }
            "editor.action.formatDocument" => {
                self.run_editor_step(crate::formatter::Step::Format { server: None }, window, cx)
            }
            "editor.action.organizeImports" => self.run_editor_step(
                crate::formatter::Step::OrganizeImports {
                    server: None,
                    kind: "source.organizeImports",
                },
                window,
                cx,
            ),
            "editor.action.commentLine" => self.toggle_line_comment(window, cx),
            "ferrum.installLanguageServers" => self.install_servers(cx),
            "ferrum.restartLanguageServers" => self.lsp.update(cx, |m, cx| m.restart(|_| true, cx)),
            "editor.action.referenceSearch.trigger" | "references-view.findReferences" => {
                self.peek_references(window, cx)
            }
            "editor.action.marker.next" => self.goto_problem(true, window, cx),
            "editor.action.marker.prev" => self.goto_problem(false, window, cx),
            "ferrum.importVSCodeSettings" => {
                if let Err(e) = crate::config::import_from_vscode(true) {
                    eprintln!("[config] import failed: {e:#}");
                }
                vscode_theme::apply(cx);
                let root = self.root.clone();
                self.switch_project(root, window, cx); // reload with the new settings
            }
            "toggle.diff.renderSideBySide" => {
                if let Some((view, _)) = &self.diff {
                    view.update(cx, |v, cx| v.toggle_inline(cx));
                } else {
                    let inline = !self.state.diff_inline();
                    self.state.set_diff_inline(inline);
                    self.state.save();
                }
            }
            "toggleVim" => {
                self.vim = match self.vim.take() {
                    Some(_) => {
                        // back to a plain caret
                        if let Some(f) = self.active() {
                            let e = f.editor.clone();
                            e.update(cx, |s, cx| {
                                let c = s.selected_range().start;
                                s.set_selected_range(c..c, cx)
                            });
                        }
                        None
                    }
                    None => Some(crate::vim_mode::build(
                        vscode_theme::workbench(cx).settings(),
                    )),
                };
                if let Some(e) = self.active().map(|f| f.editor.clone()) {
                    self.sync_block_cursor(&e, cx);
                }
                cx.notify();
            }
            _ => {}
        }
    }

    /// Installs every auto-installable server/formatter (npm, uv) up front.
    fn install_servers(&mut self, cx: &mut Context<Self>) {
        self.lsp.update(cx, |m, cx| {
            m.status = Some("Installing language servers…".into());
            cx.notify();
        });
        let lsp = self.lsp.downgrade();
        cx.spawn(async move |_, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let mut errors = Vec::new();
                    let mut done = std::collections::HashSet::new();
                    for spec in crate::servers::SERVERS {
                        let key = format!(
                            "{:?}",
                            match spec.install {
                                crate::servers::Install::Npm(p) => p.join(","),
                                crate::servers::Install::Uv(p) => p.to_string(),
                                crate::servers::Install::Manual(_) => continue,
                            }
                        );
                        if done.insert(key)
                            && crate::servers::which(spec.binary).is_none()
                            && let Err(e) = crate::servers::install(spec)
                        {
                            errors.push(format!("{e:#}"));
                        }
                    }
                    if crate::servers::bundled_prettier().is_none() {
                        let npm = crate::servers::Install::Npm(&["prettier"]);
                        let spec = crate::servers::ServerSpec {
                            name: "prettier",
                            binary: "prettier",
                            args: &[],
                            languages: &[],
                            root_markers: &[],
                            install: npm,
                        };
                        if let Err(e) = crate::servers::install(&spec) {
                            errors.push(format!("{e:#}"));
                        }
                    }
                    errors
                })
                .await;
            let _ = lsp.update(cx, |m, cx| {
                m.status = (!res.is_empty()).then(|| res.join("; "));
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn on_keystroke(
        &mut self,
        ev: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(steps) = self.user_steps(&ev.keystroke, false, window, cx) {
            cx.stop_propagation();
            let path = self.active().map(|f| f.path.clone()).unwrap_or_default();
            self.run_steps(path, steps, window, cx);
            return;
        }
        let Some(file) = self.files.last() else {
            return;
        };
        let editor = file.editor.clone();
        if !editor.read(cx).focus_handle(cx).is_focused(window) {
            return;
        }
        let Some(vimc) = self.vim.as_mut() else {
            return;
        };
        let Some(key) = crate::vim_mode::token(&ev.keystroke) else {
            return;
        };
        if vimc.passthrough.contains(&key) {
            return;
        }
        let (text, cursor) = {
            let s = editor.read(cx);
            (
                s.value().to_string(),
                crate::vim_mode::cursor_for(s, vimc.engine.mode()),
            )
        };
        let clipboard = cx.read_from_clipboard().and_then(|c| c.text());
        let out = vimc.engine.key(
            &key,
            &vim::Ctx {
                text: &text,
                cursor,
                clipboard,
                page_lines: 30,
            },
        );
        if !out.handled {
            self.sync_block_cursor(&editor, cx); // mode may still have changed
            cx.notify();
            return;
        }
        cx.stop_propagation();
        let edited = out.effects.iter().any(|e| {
            matches!(
                e,
                vim::Effect::Replace { .. } | vim::Effect::Undo | vim::Effect::Redo
            )
        });
        let (save, close) = crate::vim_mode::apply(&editor, out.effects, window, cx);
        let ix = self.files.len() - 1;
        if edited {
            self.update_gutter(ix, cx);
            self.schedule_autosave(ix, cx);
        }
        if save {
            self.before_save(ix, false, window, cx);
            self.save_file(ix, cx);
        }
        if close {
            self.on_close(&CloseEditor, window, cx);
        }
        self.sync_block_cursor(&editor, cx);
        cx.notify();
    }
}
