//! How the tree is drawn.

use super::*;

fn deco_color_key(k: DecoKind) -> &'static str {
    match k {
        DecoKind::Ignored => "gitDecoration.ignoredResourceForeground",
        DecoKind::Added => "gitDecoration.addedResourceForeground",
        DecoKind::Untracked => "gitDecoration.untrackedResourceForeground",
        DecoKind::Renamed => "gitDecoration.renamedResourceForeground",
        DecoKind::Modified => "gitDecoration.modifiedResourceForeground",
        DecoKind::Deleted => "gitDecoration.deletedResourceForeground",
        DecoKind::Conflict => "gitDecoration.conflictingResourceForeground",
    }
}

impl Render for Explorer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus.contains_focused(window, cx);
        let removable = self.removable;
        let header_fg = wb(cx, "sideBarSectionHeader.foreground");
        let button =
            |id: &'static str, icon: &'static str, kind: EditKind, cx: &mut Context<Self>| {
                div()
                    .id(id)
                    .flex_none()
                    .p(px(2.))
                    .rounded(px(3.))
                    .hover(|s| s.bg(wb(cx, "toolbar.hoverBackground")))
                    .child(ui::codicon_sized(cx, icon, 14., header_fg))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.start_edit(kind.clone(), window, cx);
                    }))
            };
        let focus = self.focus.clone();
        let header = ui::section_header(cx, "explorer-root", &self.root_name(), self.root_open)
            .child(div().flex_1())
            .child(button(
                "explorer-new-file",
                "new-file",
                EditKind::NewFile,
                cx,
            ))
            .child(button(
                "explorer-new-folder",
                "new-folder",
                EditKind::NewFolder,
                cx,
            ))
            .when(removable, |d| {
                d.child(
                    div()
                        .id("explorer-remove")
                        .flex_none()
                        .pl(px(4.))
                        .child(ui::codicon_sized(
                            cx,
                            "close",
                            12.,
                            wb(cx, "sideBarSectionHeader.foreground"),
                        ))
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            cx.emit(ExplorerEvent::Remove(this.root.clone()));
                        })),
                )
            })
            .on_click(cx.listener(|this, _, _, cx| {
                this.root_open = !this.root_open;
                this.rebuild();
                cx.notify();
            }));
        div()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .key_context("Explorer")
            .on_key_down(cx.listener(Self::on_key))
            .on_action(cx.listener(|this, _: &CopyFile, _, cx| this.copy_selected(false, cx)))
            .on_action(cx.listener(|this, _: &CutFile, _, cx| this.copy_selected(true, cx)))
            .on_action(cx.listener(|this, _: &PasteFile, _, cx| this.paste(cx)))
            .on_action(
                cx.listener(|this, _: &crate::workspace::CopyPath, window, cx| {
                    if let Some(p) = this.selected_for_action(window, cx) {
                        cx.write_to_clipboard(ClipboardItem::new_string(p.display().to_string()));
                    }
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::workspace::CopyRelativePath, window, cx| {
                    if let Some(p) = this.selected_for_action(window, cx) {
                        let rel = p
                            .strip_prefix(&this.root)
                            .unwrap_or(&p)
                            .display()
                            .to_string();
                        cx.write_to_clipboard(ClipboardItem::new_string(rel));
                    }
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::workspace::RevealInFinder, window, cx| {
                    if let Some(p) = this.selected_for_action(window, cx) {
                        crate::files::reveal_in_os(&p);
                    }
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::workspace::OpenInDefaultApp, window, cx| {
                    if let Some(p) = this.selected_for_action(window, cx) {
                        crate::files::open_default(&p);
                    }
                }),
            )
            .on_action(cx.listener(
                |this, _: &crate::workspace::AddSelectionToChat, window, cx| {
                    if let Some(p) = this.selected_for_action(window, cx) {
                        cx.emit(ExplorerEvent::AddToChat(p));
                    }
                },
            ))
            .on_action(cx.listener(|this, _: &NewFile, window, cx| {
                this.start_edit(EditKind::NewFile, window, cx)
            }))
            .on_action(cx.listener(|this, _: &NewFolder, window, cx| {
                this.start_edit(EditKind::NewFolder, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &RenameEntry, window, cx| this.rename_selected(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &DeleteEntry, window, cx| this.delete_selected(window, cx)),
            )
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                if this.edit.is_some() {
                    this.cancel_edit(true, window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .child(header)
            // why the typed name can't be used
            .children(self.edit.as_ref().and_then(|e| e.error.clone()).map(|msg| {
                div()
                    .flex_none()
                    .px(px(8.))
                    .py(px(3.))
                    .text_size(px(12.))
                    .text_color(wb(cx, "foreground"))
                    .bg(wb(cx, "inputValidation.errorBackground"))
                    .border_1()
                    .border_color(wb(cx, "inputValidation.errorBorder"))
                    .child(msg)
            }))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .drag_over::<DraggedPaths>({
                        let bg = wb(cx, "list.dropBackground");
                        move |s, _, _, _| s.bg(bg)
                    })
                    .on_drop(cx.listener(|this, d: &DraggedPaths, window, cx| {
                        let cut = !window.modifiers().alt;
                        this.drop_paths(this.root.clone(), d.paths.clone(), cut, cx);
                    }))
                    .on_drop(cx.listener(|this, d: &ExternalPaths, _, cx| {
                        this.drop_paths(this.root.clone(), d.paths().to_vec(), false, cx);
                    }))
                    // a press on the empty space below the tree deselects: new entries go to the root
                    .on_any_mouse_down(cx.listener(|this, _, window, cx| {
                        if !std::mem::take(&mut this.row_pressed) && this.edit.is_none() {
                            this.selected = None;
                            window.focus(&this.focus, cx);
                            cx.notify();
                        }
                    }))
                    .child(
                        uniform_list(
                            "explorer-rows",
                            self.rows.len(),
                            cx.processor(
                                move |this, range: std::ops::Range<usize>, _window, cx| {
                                    range
                                        .map(|ix| this.render_row(ix, focused, cx))
                                        .collect::<Vec<_>>()
                                },
                            ),
                        )
                        .size_full()
                        .track_scroll(&self.scroll),
                    )
                    .context_menu(move |menu, _, _| {
                        menu.action_context(focus.clone())
                            .menu("New File...", Box::new(NewFile))
                            .menu("New Folder...", Box::new(NewFolder))
                            .menu(
                                "Open in Default App",
                                Box::new(crate::workspace::OpenInDefaultApp),
                            )
                            .menu(
                                "Reveal in Finder",
                                Box::new(crate::workspace::RevealInFinder),
                            )
                            .menu(
                                "Add to Chat",
                                Box::new(crate::workspace::AddSelectionToChat),
                            )
                            .separator()
                            .menu("Cut", Box::new(CutFile))
                            .menu("Copy", Box::new(CopyFile))
                            .menu("Paste", Box::new(PasteFile))
                            .separator()
                            .menu("Copy Path", Box::new(crate::workspace::CopyPath))
                            .menu(
                                "Copy Relative Path",
                                Box::new(crate::workspace::CopyRelativePath),
                            )
                            .separator()
                            .menu("Rename...", Box::new(RenameEntry))
                            .menu("Delete", Box::new(DeleteEntry))
                    }),
            )
    }
}

impl Explorer {
    fn render_row(&self, ix: usize, focused: bool, cx: &mut Context<Self>) -> AnyElement {
        let row = &self.rows[ix];
        let e = &row.entry;
        let editing = self
            .edit
            .as_ref()
            .filter(|ed| row.new || ed.kind == EditKind::Rename(e.path.clone()));
        if let Some(edit) = editing {
            return self.render_edit_row(row, edit, cx);
        }
        let selected = self.selected.as_ref() == Some(&e.path);
        let deco = self
            .decos
            .get(&e.path)
            .copied()
            .or(e.ignored.then_some(Deco {
                kind: DecoKind::Ignored,
                letter: None,
            }));
        let problem = self
            .problems
            .get(&e.path)
            .copied()
            .filter(|(e, w)| e + w > 0);
        let fg = match (problem, deco.map(|d| d.kind)) {
            // problems win over git colors, as in VS Code
            (Some((errs, _)), _) if errs > 0 => wb(cx, "list.errorForeground"),
            (Some(_), _) => wb(cx, "list.warningForeground"),
            (None, k) => match k {
                Some(k) => wb(cx, deco_color_key(k)),
                None if selected && focused => wb(cx, "list.activeSelectionForeground"),
                None => wb(cx, "sideBar.foreground"),
            },
        };
        let bg = if selected {
            Some(wb(
                cx,
                if focused {
                    "list.activeSelectionBackground"
                } else {
                    "list.inactiveSelectionBackground"
                },
            ))
        } else {
            None
        };
        let hover = wb(cx, "list.hoverBackground");
        let outline = wb(cx, "list.focusOutline");
        let drop_bg = wb(cx, "list.dropBackground");
        // a drop on a file goes to its folder
        let drop_dir = if e.is_dir {
            e.path.clone()
        } else {
            e.path.parent().map_or(self.root.clone(), Path::to_path_buf)
        };
        let drop_dir2 = drop_dir.clone();

        let twistie = if e.is_dir {
            let open = self.expanded.contains(&e.path);
            ui::codicon(
                cx,
                if open {
                    "chevron-down"
                } else {
                    "chevron-right"
                },
                wb(cx, "sideBar.foreground"),
            )
            .into_any_element()
        } else if !e.nested.is_empty() {
            let open = self.nest_open(e);
            let path = e.path.clone();
            div()
                .id(("nest-twistie", ix))
                .child(ui::codicon(
                    cx,
                    if open {
                        "chevron-down"
                    } else {
                        "chevron-right"
                    },
                    wb(cx, "sideBar.foreground"),
                ))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_nest(&path, cx);
                }))
                .into_any_element()
        } else {
            div().flex_none().w(px(16.)).into_any_element()
        };
        // Seti has no folder icons: folders show only the twistie (as in VS Code).
        let icon = (!e.is_dir).then(|| ui::file_icon(cx, &e.path, fg).mr(px(6.)));
        let problem_badge = problem.map(|(errs, warns)| {
            if e.is_dir {
                "•".to_string()
            } else {
                (errs + warns).to_string()
            }
        });
        let badge = problem_badge.or_else(|| {
            deco.and_then(|d| match (d.letter, e.is_dir) {
                (Some(l), false) => Some(l.to_string()),
                (None, true) if d.kind != DecoKind::Ignored => Some("•".to_string()),
                _ => None,
            })
        });

        div()
            .id(("explorer-row", ix))
            .flex()
            .items_center()
            .h(px(ROW_H))
            .w_full()
            .pr(px(12.))
            .cursor_pointer()
            .text_size(px(13.))
            .text_color(fg)
            .when_some(bg, |d, bg| d.bg(bg))
            .when(bg.is_none(), |d| d.hover(move |s| s.bg(hover)))
            .when(selected && focused, |d| d.border_1().border_color(outline))
            .child(div().flex_none().w(px(INDENT * row.depth as f32 + 8.)))
            .child(twistie)
            .children(icon)
            .child(div().flex_1().min_w_0().truncate().child(e.name.clone()))
            .children(badge.map(|b| div().flex_none().pl(px(4.)).text_size(px(12.)).child(b)))
            .on_click(cx.listener(move |this, _, window, cx| this.click(ix, window, cx)))
            .on_drag(
                DraggedPaths {
                    paths: vec![e.path.clone()],
                },
                |d, _, _, cx| cx.new(|_| d.clone()),
            )
            .drag_over::<DraggedPaths>(move |s, _, _, _| s.bg(drop_bg))
            .drag_over::<ExternalPaths>(move |s, _, _, _| s.bg(drop_bg))
            .on_drop(cx.listener(move |this, d: &DraggedPaths, window, cx| {
                cx.stop_propagation();
                // ⌥ copies, like Finder and VS Code
                let cut = !window.modifiers().alt;
                this.drop_paths(drop_dir.clone(), d.paths.clone(), cut, cx);
            }))
            .on_drop(cx.listener(move |this, d: &ExternalPaths, _, cx| {
                cx.stop_propagation();
                this.drop_paths(drop_dir2.clone(), d.paths().to_vec(), false, cx);
            }))
            // a right click acts on the row under the pointer
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, window, cx| {
                    this.row_pressed = true;
                    if let Some(r) = this.rows.get(ix) {
                        this.selected = Some(r.entry.path.clone());
                    }
                    window.focus(&this.focus, cx);
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.row_pressed = true),
            )
            .into_any_element()
    }

    /// The row where a name is typed: the usual indent and icon, then the input.
    fn render_edit_row(&self, row: &Row, edit: &Edit, cx: &mut Context<Self>) -> AnyElement {
        let fg = wb(cx, "sideBar.foreground");
        let border = wb(
            cx,
            if edit.error.is_some() {
                "inputValidation.errorBorder"
            } else {
                "focusBorder"
            },
        );
        let lead = if row.entry.is_dir {
            ui::codicon(cx, "chevron-right", fg)
        } else {
            let typed = edit.input.read(cx).value().to_string();
            let named = if typed.is_empty() {
                row.entry.path.clone()
            } else {
                edit.dir.join(typed)
            };
            div()
                .flex()
                .flex_none()
                .child(div().flex_none().w(px(16.)))
                .child(ui::file_icon(cx, &named, fg).mr(px(6.)))
        };
        div()
            .flex()
            .items_center()
            .h(px(ROW_H))
            .w_full()
            .pr(px(12.))
            .text_size(px(13.))
            .text_color(fg)
            .child(div().flex_none().w(px(INDENT * row.depth as f32 + 8.)))
            .child(lead)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h(px(ROW_H - 2.))
                    .flex()
                    .items_center()
                    .border_1()
                    .border_color(border)
                    .bg(wb(cx, "input.background"))
                    .child(Input::new(&edit.input).appearance(false).text_size(px(13.))),
            )
            .into_any_element()
    }
}
