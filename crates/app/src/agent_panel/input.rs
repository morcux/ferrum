//! Drawing the input, its attachments, pills and menus.

use gpui_component::progress::ProgressCircle;

use super::items::pulsing;
use super::*;

pub(super) fn input_border(cx: &App) -> Hsla {
    let b = wb(cx, "input.border");
    if b.a > 0. {
        b
    } else {
        wb(cx, "descriptionForeground").opacity(0.35)
    }
}

impl AgentPanel {
    fn mode_label(&self) -> (String, &'static str) {
        let id = self
            .mode
            .as_ref()
            .map(|m| m.to_string())
            .unwrap_or_else(|| "default".into());
        match id.as_str() {
            "default" => ("Ask before edits".into(), "shield"),
            "acceptEdits" => ("Edit automatically".into(), "edit"),
            "plan" => ("Plan mode".into(), "checklist"),
            "bypassPermissions" => ("Bypass permissions".into(), "warning"),
            other => (
                self.modes
                    .iter()
                    .find(|m| m.id.to_string() == other)
                    .map(|m| m.name.clone())
                    .unwrap_or(other.into()),
                "settings",
            ),
        }
    }

    pub(super) fn render_empty(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(12.))
            .pt(px(120.))
            .child(
                div()
                    .text_size(px(40.))
                    .text_color(rgb(CLAUDE_ORANGE))
                    .child("✻"),
            )
            .child(
                div()
                    .text_color(wb(cx, "descriptionForeground"))
                    .child("Ask Claude to build, fix or explain code in this workspace."),
            )
            .into_any_element()
    }

    pub(super) fn pill(
        id: impl Into<ElementId>,
        icon: Option<&'static str>,
        label: String,
        active: bool,
        cx: &App,
    ) -> Stateful<Div> {
        let secondary = wb(cx, "descriptionForeground");
        let hover = wb(cx, "list.hoverBackground");
        let fg = if active {
            rgb(CLAUDE_ORANGE).into()
        } else {
            secondary
        };
        div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .h(px(22.))
            .px(px(6.))
            .rounded(px(4.))
            .cursor_pointer()
            .text_size(px(12.))
            .text_color(fg)
            .hover(move |s| s.bg(hover))
            .when_some(icon, |d, icon| {
                d.child(ui::codicon_sized(cx, icon, 14., fg))
            })
            .when(!label.is_empty(), |d| d.child(label))
    }

    /// A ring that fills up with the context window (warns when high, like the
    /// extension; Claude compacts automatically near the limit).
    fn usage_ring(&self, cx: &App) -> Option<AnyElement> {
        let (used, size) = self.usage?;
        if size == 0 || used == 0 {
            return None;
        }
        let pct = used as f64 / size as f64 * 100.;
        let color: Hsla = if pct >= 90. {
            rgb(DOT_FAILURE).into()
        } else if pct >= 75. {
            rgb(DOT_WARNING).into()
        } else {
            wb(cx, "descriptionForeground")
        };
        let tip = format!(
            "{pct:.0}% of context used ({}k of {}k tokens)",
            used.div_ceil(1000),
            size / 1000
        );
        Some(
            div()
                .id("context")
                .flex()
                .flex_none()
                .items_center()
                .h(px(22.))
                .px(px(6.))
                .child(
                    ProgressCircle::new("context-ring")
                        .size(px(14.))
                        .color(color)
                        .value(pct as f32),
                )
                .tooltip(move |window, cx| {
                    gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                })
                .into_any_element(),
        )
    }

    /// Opens the list of agents and background tasks. Lights up and counts
    /// only the agents at work.
    fn agents_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.tasks.listed().next()?;
        let working = self.tasks.agents_working();
        let fg = if working > 0 {
            rgb(CLAUDE_ORANGE).into()
        } else {
            wb(cx, "descriptionForeground")
        };
        let tip = self.tasks.summary();
        let open = self.agents_open;
        Some(
            Self::pill("agents", None, String::new(), working > 0, cx)
                .when(open, |d| d.bg(wb(cx, "list.hoverBackground")))
                .child(pulsing(
                    div().child(ui::codicon_sized(cx, "organization", 14., fg)),
                    "agents-working",
                    working > 0,
                ))
                .when(working > 0, |d| d.child(working.to_string()))
                .tooltip(move |window, cx| {
                    gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.close_menus();
                    this.completion = None;
                    this.agents_open = !open;
                    cx.notify();
                }))
                .into_any_element(),
        )
    }

    /// The ⚙ list: one row per setting (mode, model, effort, fast mode, ...)
    /// with its current value, and MCP. A choice opens that setting's values.
    fn render_settings(&self, mut list: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        let secondary = wb(cx, "descriptionForeground");
        let hover = wb(cx, "list.hoverBackground");
        let row = |id: ElementId, name: String, value: String, more: bool, cx: &App| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(px(8.))
                .h(px(24.))
                .px(px(8.))
                .rounded(px(4.))
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .child(div().flex_1().min_w_0().truncate().child(name))
                .child(
                    div()
                        .flex_none()
                        .text_size(px(12.))
                        .text_color(secondary)
                        .child(value),
                )
                .when(more, |d| {
                    d.child(ui::codicon_sized(cx, "chevron-right", 12., secondary))
                })
        };
        let (mode, _) = self.mode_label();
        list = list.child(
            row("set-mode".into(), "Mode".into(), mode, false, cx)
                .tooltip(|window, cx| {
                    gpui_component::tooltip::Tooltip::new("Next mode (⇧Tab)").build(window, cx)
                })
                .on_click(cx.listener(|this, _, _, cx| this.cycle_mode(cx))),
        );
        for (i, opt) in self.config.iter().enumerate() {
            let is_mode = matches!(opt.category, Some(SessionConfigOptionCategory::Mode))
                || opt.id.to_string() == "mode";
            if is_mode {
                continue;
            }
            let id = opt.id.clone();
            match &opt.kind {
                SessionConfigKind::Select(sel) => {
                    let current = ai::select_values(sel)
                        .into_iter()
                        .find(|v| v.0 == sel.current_value.to_string())
                        .map_or_else(|| sel.current_value.to_string(), |v| v.1);
                    list = list.child(
                        row(("set-cfg", i).into(), opt.name.clone(), current, true, cx).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.settings_open = false;
                                this.open_menu = Some(id.clone());
                                cx.notify();
                            }),
                        ),
                    );
                }
                SessionConfigKind::Boolean(b) => {
                    let on = b.current_value;
                    let value = if on { "On" } else { "Off" };
                    list = list.child(
                        row(
                            ("set-cfg", i).into(),
                            opt.name.clone(),
                            value.into(),
                            false,
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_config(id.clone(), SessionConfigOptionValue::boolean(!on), cx);
                            // stay in the list to flip more
                            this.settings_open = true;
                        })),
                    );
                }
                _ => {}
            }
        }
        list.child(
            row(
                "set-mcp".into(),
                "MCP servers".into(),
                String::new(),
                true,
                cx,
            )
            .on_click(cx.listener(|this, _, _, cx| this.toggle_mcp(cx))),
        )
    }

    /// Floating list above the input: completion rows or an option's values.
    fn render_popup(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let secondary = wb(cx, "descriptionForeground");
        let hover = wb(cx, "list.hoverBackground");
        let sel_bg = wb(cx, "list.activeSelectionBackground");
        let sel_fg = wb(cx, "list.activeSelectionForeground");
        let row = |id: ElementId, selected: bool, label: String, detail: String| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(px(8.))
                .h(px(24.))
                .px(px(8.))
                .rounded(px(4.))
                .cursor_pointer()
                .when(selected, |d| d.bg(sel_bg).text_color(sel_fg))
                .when(!selected, |d| d.hover(move |s| s.bg(hover)))
                .child(div().flex_none().child(label))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(secondary)
                        .child(detail),
                )
        };
        let mut list = div()
            .id("popup-list")
            .flex()
            .flex_col()
            .p(px(4.))
            .max_h(px(320.))
            .overflow_y_scroll();
        if let Some(c) = &self.completion {
            if c.rows.is_empty() {
                let msg = match c.kind {
                    TokenKind::Mention if self.file_index.is_none() => "Indexing files…",
                    TokenKind::Mention => "No matching files",
                    TokenKind::Slash if self.slash_commands.is_empty() => {
                        "Commands load when Claude starts…"
                    }
                    TokenKind::Slash => "No matching commands",
                };
                list = list.child(div().px(px(8.)).py(px(4.)).text_color(secondary).child(msg));
            }
            for (i, r) in c.rows.iter().enumerate() {
                list = list.child(
                    row(
                        ("completion", i).into(),
                        i == c.selected,
                        r.label.clone(),
                        r.detail.clone(),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(c) = &mut this.completion {
                            c.selected = i;
                        }
                        this.accept_completion(window, cx);
                    })),
                );
            }
        } else if let Some(id) = &self.open_menu {
            let opt = self.config.iter().find(|o| &o.id == id)?;
            let SessionConfigKind::Select(sel) = &opt.kind else {
                return None;
            };
            list = list.child(
                div()
                    .px(px(8.))
                    .py(px(2.))
                    .text_size(px(11.))
                    .text_color(secondary)
                    .child(opt.name.clone()),
            );
            for (i, (value, name, desc)) in ai::select_values(sel).into_iter().enumerate() {
                let current = value == sel.current_value.to_string();
                let id = id.clone();
                let label = if current {
                    format!("✓ {name}")
                } else {
                    format!("   {name}")
                };
                list = list.child(
                    row(("option", i).into(), false, label, desc.unwrap_or_default()).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.set_config(
                                id.clone(),
                                SessionConfigOptionValue::value_id(value.clone()),
                                cx,
                            )
                        }),
                    ),
                );
            }
        } else if self.mcp_open {
            list = self.render_mcp(list, cx);
        } else if self.settings_open {
            list = self.render_settings(list, cx);
        } else if self.agents_open && self.tasks.listed().next().is_some() {
            list = self.render_agents(list, cx);
        } else {
            return None;
        }
        Some(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom(relative(1.))
                .mb(px(4.))
                .occlude()
                .rounded(px(6.))
                .border_1()
                .border_color(input_border(cx))
                .bg(wb(cx, "editorWidget.background"))
                .shadow(vec![BoxShadow {
                    color: hsla(0., 0., 0., 0.3),
                    offset: point(px(0.), px(2.)),
                    blur_radius: px(8.),
                    spread_radius: px(0.),
                    inset: false,
                }])
                .text_size(px(13.))
                .child(list)
                .into_any_element(),
        )
    }

    fn render_attachments(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.attachments.is_empty() {
            return None;
        }
        let secondary = wb(cx, "descriptionForeground");
        let mut row = div().flex().flex_wrap().gap(px(6.)).px(px(6.)).pt(px(6.));
        for (i, a) in self.attachments.iter().enumerate() {
            row = row.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .p(px(2.))
                    .pr(px(4.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(input_border(cx))
                    .child(img(a.image.clone()).size(px(32.)).rounded(px(3.)))
                    .child(
                        div()
                            .max_w(px(120.))
                            .truncate()
                            .text_size(px(11.))
                            .text_color(secondary)
                            .child(a.name.clone()),
                    )
                    .child(
                        div()
                            .id(("remove-attachment", i))
                            .cursor_pointer()
                            .child(ui::codicon_sized(cx, "close", 12., secondary))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if i < this.attachments.len() {
                                    this.attachments.remove(i);
                                }
                                cx.notify();
                            })),
                    ),
            );
        }
        Some(row.into_any_element())
    }

    pub(super) fn render_input(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let focused = self.input.read(cx).focus_handle(cx).is_focused(window);
        let orange: Hsla = rgb(CLAUDE_ORANGE).into();
        let secondary = wb(cx, "descriptionForeground");
        // while Claude works: stop, or send (steer) once something is typed
        let typing = !self.input.read(cx).value().trim().is_empty() || !self.attachments.is_empty();
        let stop = self.busy && !typing;
        let send = div()
            .id("send")
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(26.))
            .rounded(px(5.))
            .cursor_pointer()
            .bg(rgb(CLAY_BUTTON))
            .child(ui::codicon(
                cx,
                if stop { "debug-stop" } else { "arrow-up" },
                rgb(IVORY).into(),
            ))
            .on_click(cx.listener(move |this, _, window, cx| {
                if stop {
                    this.stop(cx)
                } else {
                    this.submit(window, cx)
                }
            }));
        let (mode_label, _) = self.mode_label();
        let settings_active = self.settings_shown();
        // the one mode worth seeing at all times: nothing asks before acting
        let bypass = self
            .mode
            .as_ref()
            .is_some_and(|m| m.to_string() == "bypassPermissions");
        let settings = Self::pill(
            "settings",
            Some(if bypass { "warning" } else { "settings" }),
            if bypass {
                mode_label.clone()
            } else {
                String::new()
            },
            settings_active || bypass,
            cx,
        )
        .tooltip(move |window, cx| {
            gpui_component::tooltip::Tooltip::new(format!("Settings · {mode_label}"))
                .build(window, cx)
        })
        .on_click(cx.listener(|this, _, _, cx| {
            let open = !this.settings_shown();
            this.close_menus();
            this.settings_open = open;
            this.completion = None;
            cx.notify();
        }));
        div()
            .relative()
            .m(px(8.))
            .flex()
            .flex_col()
            .rounded(px(8.))
            .border_1()
            .border_color(if focused { orange } else { input_border(cx) })
            .when(focused, |d| {
                d.shadow(vec![BoxShadow {
                    color: orange.opacity(0.12),
                    offset: point(px(0.), px(0.)),
                    blur_radius: px(0.),
                    spread_radius: px(3.),
                    inset: false,
                }])
            })
            .bg(wb(cx, "input.background"))
            .children(self.render_attachments(cx))
            .child(
                div()
                    .px(px(6.))
                    .pt(px(4.))
                    .child(Textarea::new(&self.input).appearance(false)),
            )
            .child(
                // one compact row: ⚙ settings, context, agents, status; send at the right
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .px(px(6.))
                    .pb(px(6.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(2.))
                            .child(settings)
                            .children(self.usage_ring(cx))
                            .children(self.agents_button(cx))
                            .when(!self.busy && !self.status.is_empty(), |d| {
                                d.child(
                                    div()
                                        .px(px(6.))
                                        .max_w_full()
                                        .text_size(px(12.))
                                        .text_color(secondary)
                                        .truncate()
                                        .child(self.status.clone()),
                                )
                            }),
                    )
                    .child(send),
            )
            .children(self.render_popup(cx))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use agent::{TaskEnd, TaskEvent};

    /// Draws the panel without a window; no `PATH`, so that no agent starts:
    /// `SHOTS=/tmp/shots cargo test -p app agents_screenshot --no-run`, then
    /// run the printed binary with `HOME=/tmp/h PATH= ... --ignored`
    #[test]
    #[ignore]
    #[cfg(target_os = "macos")]
    fn agents_screenshot() {
        use gpui::{AppContext as _, HeadlessAppContext, px, size};

        let out = std::path::PathBuf::from(std::env::var("SHOTS").unwrap());
        let mut cx = HeadlessAppContext::with_platform(
            std::sync::Arc::new(gpui_apple::AppleTextSystem::new()),
            std::sync::Arc::new(()),
            gpui_platform::current_headless_renderer,
        );
        cx.allow_parking();
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::vscode_assets::load(cx);
            crate::vscode_theme::apply(cx);
        });
        for (name, agents, open, used) in [
            ("open", true, true, 200_000),
            ("closed", true, false, 800_000),
            ("background", false, false, 950_000),
        ] {
            let window = cx
                .open_window(size(px(620.), px(300.)), |window, cx| {
                    let v = cx.new(|cx| {
                        let mut p = super::AgentPanel::new("/tmp".into(), window, cx);
                        let now = std::time::Instant::now();
                        for (id, kind, end) in [
                            ("Review the dialog", "local_agent", Some(TaskEnd::Completed)),
                            ("Write tests", "local_agent", None),
                            ("Stopped one", "local_agent", Some(TaskEnd::Stopped)),
                            ("Build the page", "local_agent", None),
                            ("Dev server", "local_bash", None),
                            ("Failed command", "local_bash", Some(TaskEnd::Failed)),
                        ] {
                            if kind == "local_agent" && !agents {
                                continue;
                            }
                            p.tasks.apply(
                                TaskEvent::Started {
                                    id: id.into(),
                                    tool_call: None,
                                    description: id.into(),
                                    agent_type: Some("front-dev".into()),
                                    kind: kind.into(),
                                    background: true,
                                    ambient: false,
                                },
                                now,
                            );
                            if let Some(end) = end {
                                p.tasks.apply(TaskEvent::Ended { id: id.into(), end }, now);
                            }
                        }
                        p.agents_open = open;
                        p.usage = Some((used, 1_000_000));
                        p
                    });
                    cx.new(|cx| gpui_component::Root::new(v, window, cx))
                })
                .unwrap();
            // twice: the ring moves to its value
            for _ in 0..2 {
                let _ = cx.update_window(window.into(), |_, window, cx| {
                    window.refresh();
                    let _ = window.draw(cx);
                });
                std::thread::sleep(std::time::Duration::from_millis(600));
            }
            let _ = cx.update_window(window.into(), |_, window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
            let shot = cx.capture_screenshot(window.into()).unwrap();
            shot.save(out.join(format!("agents-{name}.png"))).unwrap();
        }
    }
}
