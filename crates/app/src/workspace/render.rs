//! How the window is drawn.

use super::*;

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_window_title(&self.window_title(cx));
        self.update_blame(cx);
        // Safety net: if focus fell out of the window (a focused view was
        // dropped), bring it back so shortcuts keep working.
        if window.focused(cx).is_none() {
            cx.defer_in(window, |this, window, cx| {
                if window.focused(cx).is_none() {
                    this.restore_focus(window, cx);
                }
            });
        }
        let group_border = wb(cx, "editorGroup.border");
        let mut main = h_resizable("main");
        if self.sidebar_visible {
            main = main.child(
                resizable_panel()
                    .size(px(300.))
                    .size_range(px(170.)..px(800.))
                    .child(self.render_sidebar(cx)),
            );
        }
        let center = if self.terminal_visible {
            v_resizable("editor-terminal")
                .child(resizable_panel().child(self.render_editor(cx)))
                .child(
                    resizable_panel()
                        .size(px(280.))
                        .size_range(px(80.)..px(2000.))
                        .child(self.terminal.clone()),
                )
                .into_any_element()
        } else {
            self.render_editor(cx)
        };
        main = main.child(resizable_panel().child(center));
        if self.agent_visible {
            main = main.child(
                resizable_panel()
                    .size(px(520.))
                    .size_range(px(300.)..px(1200.))
                    .child(
                        div()
                            .size_full()
                            .border_l_1()
                            .border_color(group_border)
                            .bg(wb(cx, "editor.background"))
                            .child(self.agent.clone()),
                    ),
            );
        }

        div()
            .key_context("Workspace")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::on_save))
            .on_action(cx.listener(Self::on_close))
            .on_action(cx.listener(Self::on_refresh))
            .on_action(
                cx.listener(|this, _: &QuickOpenFile, window, cx| this.open_quick("", window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &GoToSymbol, window, cx| this.open_quick("@", window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &CommandPalette, window, cx| {
                    this.open_quick(">", window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &GoToLine, window, cx| this.open_quick(":", window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &OpenRecent, window, cx| {
                    this.open_recent_folders(window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &ToggleMarkdownPreview, window, cx| {
                this.toggle_preview(window, cx)
            }))
            .on_action(cx.listener(|this, _: &ReopenClosedEditor, window, cx| {
                this.reopen_closed(window, cx)
            }))
            .on_action(cx.listener(|this, _: &FormatDocument, window, cx| {
                this.run_command("editor.action.formatDocument", window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &NextProblem, window, cx| {
                    this.goto_problem(true, window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &PeekReferences, window, cx| {
                    this.peek_references(window, cx)
                }),
            )
            .on_action(cx.listener(|_, _: &NewWindow, _, cx| pick_folder(true, None, cx)))
            .on_action(cx.listener(Self::on_close_window))
            .on_action(
                cx.listener(|this, _: &SelectTheme, window, cx| this.open_theme_picker(window, cx)),
            )
            .on_action(cx.listener(|_, _: &OpenFolder, _, cx| {
                pick_folder(false, Some(cx.entity().downgrade()), cx)
            }))
            .on_action(
                cx.listener(|this, _: &PrevProblem, window, cx| {
                    this.goto_problem(false, window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &OrganizeImports, window, cx| {
                this.run_command("editor.action.organizeImports", window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &ToggleSidebar, window, cx| this.toggle_sidebar(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ToggleAgentPanel, window, cx| this.toggle_agent(window, cx)),
            )
            .on_action(cx.listener(|this, _: &CopyPath, _, cx| {
                if let Some(p) = this.active_path(cx) {
                    cx.write_to_clipboard(ClipboardItem::new_string(p.display().to_string()));
                }
            }))
            .on_action(cx.listener(|this, _: &CopyRelativePath, _, cx| {
                if let Some(p) = this.active_path(cx) {
                    let rel = p
                        .strip_prefix(&this.root)
                        .unwrap_or(&p)
                        .display()
                        .to_string();
                    cx.write_to_clipboard(ClipboardItem::new_string(rel));
                }
            }))
            .on_action(cx.listener(|this, _: &RevealInFinder, _, cx| {
                if let Some(p) = this.active_path(cx) {
                    files::reveal_in_os(&p);
                }
            }))
            .on_action(cx.listener(|this, _: &OpenInDefaultApp, _, cx| {
                if let Some(p) = this.active_path(cx) {
                    files::open_default(&p);
                }
            }))
            .on_action(cx.listener(|this, _: &AddSelectionToChat, window, cx| {
                this.add_selection_to_chat(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &ToggleTerminal, window, cx| {
                    this.toggle_terminal(window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &TogglePanel, window, cx| this.toggle_panel(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &NewTerminal, window, cx| this.new_terminal(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &AddFolderToWorkspace, window, cx| {
                    this.add_folder(window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &ShowExplorer, _, cx| {
                this.side = SideView::Explorer;
                this.sidebar_visible = true;
                cx.notify();
            }))
            .on_action(
                cx.listener(|this, _: &ShowSearch, window, cx| this.show_search(false, window, cx)),
            )
            .on_action(cx.listener(|this, _: &ReplaceInFiles, window, cx| {
                this.show_search(true, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleLineComment, window, cx| {
                this.toggle_line_comment(window, cx)
            }))
            .on_action(cx.listener(|this, _: &ShowScm, _, cx| {
                this.side = SideView::Scm;
                this.sidebar_visible = true;
                cx.notify();
            }))
            .size_full()
            .flex()
            .flex_col()
            .bg(wb(cx, "editor.background"))
            .text_color(wb(cx, "foreground"))
            .font_family(".SystemUIFont")
            .child(self.render_title_bar(window, cx))
            .child(div().flex_1().min_h_0().child(main))
            .child(self.render_status_bar(cx))
            .relative()
            .child(self.watch_mouse())
            .when_some(self.quick.as_ref().map(|q| q.0.clone()), |d, quick| {
                // VS Code's quick input: centered under the title bar
                d.child(
                    div()
                        .absolute()
                        .top(px(TITLE_BAR_H + 4.))
                        .left_0()
                        .right_0()
                        .flex()
                        .justify_center()
                        .child(quick),
                )
            })
    }
}

impl Workspace {
    fn render_title_bar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let active = window.is_window_active();
        div()
            .id("title-bar")
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .h(px(TITLE_BAR_H))
            .w_full()
            .bg(wb(
                cx,
                if active {
                    "titleBar.activeBackground"
                } else {
                    "titleBar.inactiveBackground"
                },
            ))
            .border_b_1()
            .border_color(wb(cx, "titleBar.border"))
            .text_size(px(13.))
            .text_color(wb(
                cx,
                if active {
                    "titleBar.activeForeground"
                } else {
                    "titleBar.inactiveForeground"
                },
            ))
            .window_control_area(WindowControlArea::Drag)
            .on_click(|ev, window, _| {
                if ev.click_count() == 2 {
                    // Linux has no titlebar_double_click: maximize like its window managers
                    if cfg!(target_os = "linux") {
                        window.zoom_window()
                    } else {
                        window.titlebar_double_click()
                    }
                }
            })
            // Linux: nothing moves the window for us (WindowControlArea is not
            // used there), so a drag that starts on the bar does.
            .when(cfg!(target_os = "linux"), |d| {
                d.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, _| this.title_drag = true),
                )
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _, _, _| this.title_drag = false),
                )
                .on_mouse_down_out(cx.listener(|this, _, _, _| this.title_drag = false))
                .on_mouse_move(cx.listener(|this, _, window, _| {
                    if this.title_drag {
                        this.title_drag = false;
                        window.start_window_move();
                    }
                }))
            })
            .relative()
            .child(self.window_title(cx))
            .child(
                div()
                    .absolute()
                    .right(px(8.))
                    .top_0()
                    .bottom_0()
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .child(self.layout_button(
                        "toggle-left",
                        if self.sidebar_visible {
                            "layout-sidebar-left"
                        } else {
                            "layout-sidebar-left-off"
                        },
                        |this, window, cx| this.toggle_sidebar(window, cx),
                        cx,
                    ))
                    .child(self.layout_button(
                        "toggle-right",
                        if self.agent_visible {
                            "layout-sidebar-right"
                        } else {
                            "layout-sidebar-right-off"
                        },
                        |this, window, cx| this.toggle_agent(window, cx),
                        cx,
                    ))
                    // Where the compositor draws no title bar (GNOME on
                    // Wayland) the window buttons are ours to provide.
                    .when(
                        matches!(window.window_decorations(), Decorations::Client { .. }),
                        |d| {
                            let controls = window.window_controls();
                            let maximize = if window.is_maximized() {
                                "chrome-restore"
                            } else {
                                "chrome-maximize"
                            };
                            d.child(div().w(px(6.)))
                                .when(controls.minimize, |d| {
                                    d.child(self.layout_button(
                                        "win-minimize",
                                        "chrome-minimize",
                                        |_, w, _| w.minimize_window(),
                                        cx,
                                    ))
                                })
                                .when(controls.maximize, |d| {
                                    d.child(self.layout_button(
                                        "win-maximize",
                                        maximize,
                                        |_, w, _| w.zoom_window(),
                                        cx,
                                    ))
                                })
                                .child(self.layout_button(
                                    "win-close",
                                    "chrome-close",
                                    |_, w, cx| w.dispatch_action(Box::new(CloseWindow), cx),
                                    cx,
                                ))
                        },
                    ),
            )
    }

    fn layout_button(
        &self,
        id: &'static str,
        icon: &'static str,
        on_click: fn(&mut Self, &mut Window, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let hover = wb(cx, "toolbar.hoverBackground");
        div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .size(px(22.))
            .rounded(px(4.))
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .child(ui::codicon_sized(
                cx,
                icon,
                16.,
                wb(cx, "titleBar.activeForeground"),
            ))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                on_click(this, window, cx);
            }))
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.scm.read(cx).count();
        let item = |id: &'static str,
                    icon: &'static str,
                    view: SideView,
                    badge: usize,
                    cx: &mut Context<Self>| {
            let active = self.side == view;
            let fg = wb(
                cx,
                if active {
                    "activityBarTop.foreground"
                } else {
                    "activityBarTop.inactiveForeground"
                },
            );
            let hover_fg = wb(cx, "activityBarTop.foreground");
            div()
                .id(id)
                .relative()
                .flex()
                .items_center()
                .justify_center()
                .w(px(32.))
                .h_full()
                .cursor_pointer()
                .text_color(fg)
                .hover(move |s| s.text_color(hover_fg))
                .when(active, |d| {
                    d.child(
                        div()
                            .absolute()
                            .bottom_0()
                            .left(px(4.))
                            .right(px(4.))
                            .h(px(1.))
                            .bg(wb(cx, "activityBarTop.activeBorder")),
                    )
                })
                .child(ui::codicon(cx, icon, fg))
                .when(badge > 0, |d| {
                    d.child(
                        div()
                            .absolute()
                            .top(px(4.))
                            .right(px(0.))
                            .px(px(3.))
                            .min_w(px(14.))
                            .h(px(14.))
                            .rounded(px(7.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(9.))
                            .bg(wb(cx, "activityBarBadge.background"))
                            .text_color(wb(cx, "activityBarBadge.foreground"))
                            .child(badge.to_string()),
                    )
                })
                .on_click(cx.listener(move |this, _, _, cx| this.show(view, cx)))
        };
        let activity = div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(35.))
            .px(px(4.))
            .child(item("act-explorer", "files", SideView::Explorer, 0, cx))
            .child(item("act-search", "search", SideView::Search, 0, cx))
            .child(item("act-scm", "source-control", SideView::Scm, count, cx));

        let body = match self.side {
            SideView::Explorer if !self.linked.is_empty() => {
                let section = |e: &Entity<Explorer>, cx: &App| {
                    let open = e.read(cx).is_open();
                    div()
                        .flex()
                        .flex_col()
                        .min_h(px(22.))
                        .when(open, |d| d.flex_1().min_h_0())
                        .when(!open, |d| d.flex_none().h(px(22.)))
                        .child(e.clone())
                };
                let mut col = div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(section(&self.explorer, cx));
                for (e, _) in &self.linked {
                    col = col.child(section(e, cx));
                }
                col.into_any_element()
            }
            SideView::Explorer => self.explorer.clone().into_any_element(),
            SideView::Search => self.search.clone().into_any_element(),
            SideView::Scm => self.scm.clone().into_any_element(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(wb(cx, "sideBar.background"))
            .text_color(wb(cx, "sideBar.foreground"))
            .border_r_1()
            .border_color(wb(cx, "sideBar.border"))
            .child(activity)
            .child(div().flex_1().min_h_0().child(body))
    }

    fn render_editor(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some((peek, _)) = &self.peek
            && let Some(f) = self.active()
        {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .bg(wb(cx, "editor.background"))
                .child(
                    div().flex_1().min_h_0().child(
                        Editor::new(&f.editor)
                            .h_full()
                            .bordered(false)
                            .appearance(false),
                    ),
                )
                .child(div().h(relative(0.42)).flex_none().child(peek.clone()))
                .into_any_element();
        }
        if let Some(view) = &self.time {
            return view.clone().into_any_element();
        }
        if let Some((view, _)) = &self.diff {
            return view.clone().into_any_element();
        }
        if let Some((i, _)) = &self.image {
            return i.clone().into_any_element();
        }
        if let Some((view, _)) = &self.doc {
            return view.clone().into_any_element();
        }
        match self.active() {
            Some(f) => {
                let body = match &f.preview {
                    Some(Preview::Markdown(v, _)) if f.previewing => v.clone().into_any_element(),
                    Some(Preview::Table(v)) if f.previewing => v.clone().into_any_element(),
                    _ => Editor::new(&f.editor)
                        .h_full()
                        .bordered(false)
                        .appearance(false)
                        .into_any_element(),
                };
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .bg(wb(cx, "editor.background"))
                    .when(has_preview(&f.path), |d| {
                        d.child(self.render_preview_bar(f, cx))
                    })
                    .child(div().flex_1().min_h_0().child(body))
                    .into_any_element()
            }
            None => self.render_watermark(cx),
        }
    }

    /// Above a Markdown or CSV file: the Edit | Preview switch.
    fn render_preview_bar(&self, f: &OpenFile, cx: &mut Context<Self>) -> impl IntoElement {
        let fg = wb(cx, "foreground");
        let secondary = wb(cx, "descriptionForeground");
        let on_bg = wb(cx, "list.activeSelectionBackground");
        let on_fg = wb(cx, "list.activeSelectionForeground");
        let previewing = f.previewing;
        let side = |id: &'static str, icon: &'static str, label: &'static str, preview: bool| {
            let on = previewing == preview;
            let color = if on { on_fg } else { secondary };
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(px(4.))
                .h(px(20.))
                .px(px(8.))
                .rounded(px(4.))
                .cursor_pointer()
                .text_color(color)
                .when(on, |d| d.bg(on_bg))
                .when(!on, |d| d.hover(move |s| s.text_color(fg)))
                .child(ui::codicon_sized(cx, icon, 14., color))
                .child(label)
        };
        let edit = side("md-edit", "edit", "Edit", false);
        let preview = side("md-preview", "open-preview", "Preview", true);
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_end()
            .h(px(30.))
            .px(px(8.))
            .text_size(px(12.))
            .border_b_1()
            .border_color(wb(cx, "editorGroup.border").opacity(0.5))
            .child(
                div()
                    .flex()
                    .gap(px(2.))
                    .p(px(1.))
                    .rounded(px(5.))
                    .bg(wb(cx, "input.background"))
                    .child(edit.on_click(cx.listener(move |this, _, window, cx| {
                        if previewing {
                            this.toggle_preview(window, cx)
                        }
                    })))
                    .child(preview.on_click(cx.listener(move |this, _, window, cx| {
                        if !previewing {
                            this.toggle_preview(window, cx)
                        }
                    }))),
            )
    }

    /// The empty editor area: VS Code's shortcut watermark.
    fn render_watermark(&self, cx: &mut Context<Self>) -> AnyElement {
        let fg = wb(cx, "editor.foreground").opacity(0.6);
        let key_bg = wb(cx, "editorWidget.background");
        let row = |label: &str, keys: &[&str]| {
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .child(
                    div()
                        .w(px(160.))
                        .flex()
                        .justify_end()
                        .child(label.to_string()),
                )
                .child(div().flex().gap(px(3.)).children(
                    ui::keycaps(&keys.concat()).into_iter().map(|k| {
                        div()
                            .px(px(5.))
                            .py(px(1.))
                            .rounded(px(3.))
                            .bg(key_bg)
                            .text_size(px(11.))
                            .child(k)
                    }),
                ))
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.))
            .bg(wb(cx, "editor.background"))
            .text_size(px(13.))
            .text_color(fg)
            .child(row("Show All Commands", &["⇧", "⌘", "P"]))
            .child(row("Go to File", &["⌘", "P"]))
            .child(row("Open Recent", &["⌘", "R"]))
            .child(row("Show Explorer", &["⇧", "⌘", "E"]))
            .child(row("Show Source Control", &["⌃", "⇧", "G"]))
            .into_any_element()
    }

    fn render_status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let fg = wb(cx, "statusBar.foreground");
        let hover = wb(cx, "statusBarItem.hoverBackground");
        let item = |id: &'static str| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(px(3.))
                .h_full()
                .px(px(5.))
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
        };
        let mut left = div().flex().items_center().h_full().pl(px(5.));
        if let (Some(v), Some(_)) = (&self.vim, self.active()) {
            left = left.child(item("sb-vim").child(v.engine.status()));
        }
        // branch of the active file's repository (VS Code's "active repository")
        let active_repo = self
            .active()
            .and_then(|f| crate::repos::repo_for(&self.repos, &f.path))
            .or_else(|| crate::repos::repo_for(&self.repos, &self.root))
            .or_else(|| (self.repos.len() == 1).then(|| &self.repos[0]));
        if let Some(branch) = active_repo.and_then(|r| r.branch()) {
            let branch = if self.repos.len() > 1 {
                format!(
                    "{} ({})",
                    branch,
                    active_repo.map(|r| r.name()).unwrap_or_default()
                )
            } else {
                branch
            };
            left = left.child(
                item("sb-branch")
                    .child(ui::codicon_sized(cx, "git-branch", 14., fg))
                    .child(branch),
            );
        }
        left = left.child({
            let (e, w) = self
                .lsp
                .read(cx)
                .problem_counts()
                .values()
                .fold((0, 0), |(e, w), (pe, pw)| (e + pe, w + pw));
            item("sb-problems")
                .child(ui::codicon_sized(cx, "error", 14., fg))
                .child(e.to_string())
                .child(ui::codicon_sized(cx, "warning", 14., fg))
                .child(w.to_string())
        });
        if let Some(status) = self.lsp.read(cx).status.clone() {
            left = left.child(
                item("sb-lsp")
                    .child(ui::codicon_sized(cx, "server-process", 14., fg))
                    .child(status),
            );
        }

        let mut right = div().flex().items_center().h_full().pr(px(5.));
        if let Some(f) = self.active() {
            let state = f.editor.read(cx);
            let pos = state.cursor_position();
            let text = state.value();
            if let Some(label) = self.blame_label(pos.line as usize) {
                right = right.child(
                    item("sb-blame")
                        .max_w(px(420.))
                        .child(ui::codicon_sized(cx, "git-commit", 14., fg))
                        .child(div().min_w_0().truncate().child(label)),
                );
            }
            right = right
                .child(item("sb-pos").child(format!(
                    "Ln {}, Col {}",
                    pos.line + 1,
                    pos.character + 1
                )))
                .child(item("sb-indent").child(f.indent.label()))
                .child(item("sb-enc").child("UTF-8"))
                .child(item("sb-eol").child(if text.contains("\r\n") { "CRLF" } else { "LF" }))
                .child(item("sb-lang").child(assets(cx).language_name(&f.path)));
        }
        right = right.child(
            item("sb-time")
                .child(ui::codicon_sized(cx, "watch", 14., fg))
                .child(time_stats::format_secs(self.time_today))
                .tooltip(|window, cx| {
                    gpui_component::tooltip::Tooltip::new("Time on this project today")
                        .build(window, cx)
                })
                .on_click(cx.listener(|this, _, window, cx| {
                    if this.time.is_some() {
                        this.hide_time(window, cx);
                    } else {
                        this.show_time(window, cx);
                    }
                })),
        );
        right = right.child(item("sb-bell").child(ui::codicon_sized(cx, "bell", 14., fg)));

        div()
            .flex()
            .flex_none()
            .justify_between()
            .items_center()
            .h(px(22.))
            .w_full()
            .text_size(px(12.))
            .bg(wb(cx, "statusBar.background"))
            .text_color(fg)
            .border_t_1()
            .border_color(wb(cx, "statusBar.border"))
            .child(left)
            .child(right)
    }
}
