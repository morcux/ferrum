//! The MCP servers menu.

use super::*;

impl AgentPanel {
    /// Opens / closes the MCP servers list; opening re-reads the servers.
    pub(super) fn toggle_mcp(&mut self, cx: &mut Context<Self>) {
        let open = !self.mcp_open;
        self.close_menus();
        self.mcp_open = open;
        self.completion = None;
        if self.mcp_open {
            self.mcp_polls = 5;
            self.run_mcp("/mcp".into(), "Loading…".into(), cx);
        }
        cx.notify();
    }

    /// Runs an `/mcp ...` command outside the chat; the answer (the new
    /// server list) arrives as `AgentEvent::Mcp`.
    pub(super) fn run_mcp(&mut self, command: String, label: SharedString, cx: &mut Context<Self>) {
        if self.mcp_running.is_some() {
            return;
        }
        if self.busy {
            self.mcp_queue.clear();
            self.mcp_error =
                Some("Claude is working: servers can be changed when it finishes.".into());
            cx.notify();
            return;
        }
        self.mcp_error = None;
        self.mcp_running = Some(label);
        self.send(AgentCommand::Mcp(command), cx);
        cx.notify();
    }

    /// Switches a server on or off (remembered by Claude Code for the project).
    fn set_mcp_enabled(&mut self, name: String, on: bool, cx: &mut Context<Self>) {
        let (verb, doing) = if on {
            ("enable", "Enabling")
        } else {
            ("disable", "Disabling")
        };
        self.mcp_polls = 5;
        self.run_mcp(
            format!("/mcp {verb} {name}"),
            format!("{doing} {name}…").into(),
            cx,
        );
    }

    /// Reconnects a server. One that needs it then asks to sign in (a card in
    /// the chat).
    fn reconnect_mcp(&mut self, name: String, cx: &mut Context<Self>) {
        self.mcp_polls = 5;
        self.run_mcp(
            format!("/mcp reconnect {name}"),
            format!("Reconnecting {name}…").into(),
            cx,
        );
    }

    /// Not a plain `/mcp reconnect`: that one asks to sign in to every
    /// connector of the account, used or not.
    fn reconnect_all_mcp(&mut self, cx: &mut Context<Self>) {
        if self.mcp_running.is_some() {
            return;
        }
        let Some(status) = &mut self.mcp else {
            return;
        };
        self.mcp_queue = status.to_reconnect(&self.mcp_were_connected).into();
        match self.mcp_queue.pop_front() {
            Some(name) => self.reconnect_mcp(name, cx),
            None => {
                status.messages = vec!["Nothing to reconnect.".into()];
                cx.notify();
            }
        }
    }

    pub(super) fn on_mcp(&mut self, result: Result<String, String>, cx: &mut Context<Self>) {
        self.mcp_running = None;
        match result {
            Ok(markdown) => {
                let status = crate::mcp::parse(&markdown);
                let connecting = status
                    .servers
                    .iter()
                    .any(|s| s.state == crate::mcp::State::Connecting);
                self.mcp_were_connected
                    .extend(status.connected().map(str::to_owned));
                self.mcp = Some(status);
                if let (Some(mut kept), Some(m)) = (self.mcp_kept.take(), self.mcp.as_mut()) {
                    kept.append(&mut m.messages);
                    m.messages = kept;
                }
                if let Some(next) = self.mcp_queue.pop_front() {
                    self.mcp_kept = self.mcp.as_ref().map(|m| m.messages.clone());
                    self.reconnect_mcp(next, cx);
                    return;
                }
                // servers connect in the background: look again shortly
                if connecting && self.mcp_open && self.mcp_polls > 0 {
                    self.mcp_polls -= 1;
                    cx.spawn(async move |this, cx| {
                        cx.background_executor()
                            .timer(std::time::Duration::from_secs(2))
                            .await;
                        let _ = this.update(cx, |this, cx| {
                            if this.mcp_open && !this.busy && this.mcp_running.is_none() {
                                // keeps the last action's result on screen
                                let messages =
                                    this.mcp.as_mut().map(|m| std::mem::take(&mut m.messages));
                                this.run_mcp("/mcp".into(), "Connecting…".into(), cx);
                                this.mcp_kept = messages.filter(|m| !m.is_empty());
                            }
                        });
                    })
                    .detach();
                }
            }
            Err(e) => {
                self.mcp_queue.clear();
                self.mcp_kept = None;
                self.mcp_error = Some(e.into());
            }
        }
    }

    /// Answers a sign-in card: open the page in the browser, or dismiss it.
    pub(super) fn answer_sign_in(&mut self, ix: usize, open: bool, cx: &mut Context<Self>) {
        if let Some(Item::SignIn {
            url,
            reply,
            answered,
            ..
        }) = self.items.get_mut(ix)
            && let Some(tx) = reply.take()
        {
            if open {
                cx.open_url(url);
            }
            *answered = Some(
                if open {
                    "Opened in the browser"
                } else {
                    "Cancelled"
                }
                .into(),
            );
            let action = if open { "accept" } else { "cancel" };
            let _ = tx.send(serde_json::json!({ "action": action }));
            // the server connects once the sign-in is done
            self.mcp_polls = 5;
            self.mark(ix);
            self.sync_list();
            cx.notify();
        }
    }

    /// The MCP servers list: status, what each offers or why it failed, a
    /// switch to turn it off / on, reconnect.
    pub(super) fn render_mcp(
        &self,
        mut list: Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        use crate::mcp::State;
        let secondary = wb(cx, "descriptionForeground");
        let hover = wb(cx, "list.hoverBackground");
        let fg = wb(cx, "foreground");
        let idle = self.mcp_running.is_none() && !self.busy;
        let icon_btn = |id: ElementId, icon: &'static str, cx: &App| {
            div()
                .id(id)
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(20.))
                .rounded(px(4.))
                .when(idle, |d| d.cursor_pointer().hover(move |s| s.bg(hover)))
                .when(!idle, |d| d.opacity(0.4))
                .child(ui::codicon_sized(cx, icon, 13., secondary))
        };
        let note: Option<SharedString> = self
            .mcp_running
            .clone()
            .or_else(|| self.busy.then(|| "Claude is working…".into()));
        list = list.child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .h(px(22.))
                .px(px(8.))
                .text_size(px(11.))
                .text_color(secondary)
                .child("MCP servers")
                .child(div().flex_1().min_w_0().truncate().children(note))
                .child(
                    icon_btn("mcp-reconnect-all".into(), "debug-disconnect", cx)
                        .tooltip(|window, cx| {
                            gpui_component::tooltip::Tooltip::new(
                                "Reconnect the ones that lost connection",
                            )
                            .build(window, cx)
                        })
                        .on_click(cx.listener(|this, _, _, cx| this.reconnect_all_mcp(cx))),
                )
                .child(
                    icon_btn("mcp-refresh".into(), "refresh", cx).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.mcp_polls = 5;
                            this.run_mcp("/mcp".into(), "Loading…".into(), cx)
                        },
                    )),
                ),
        );
        let line = |text: SharedString, color: Hsla| {
            div()
                .px(px(8.))
                .py(px(3.))
                .text_size(px(12.))
                .text_color(color)
                .child(text)
        };
        if let Some(e) = &self.mcp_error {
            list = list.child(line(e.clone(), wb(cx, "errorForeground")));
        }
        let Some(status) = &self.mcp else {
            return list;
        };
        for m in &status.messages {
            list = list.child(line(m.clone().into(), fg));
        }
        if let Some(raw) = &status.raw {
            return list.child(
                div()
                    .px(px(8.))
                    .py(px(4.))
                    .child(TextView::markdown("mcp-raw", raw.clone()).style(markdown_style())),
            );
        }
        if status.servers.is_empty() {
            return list.child(line(
                "No MCP servers. Add them with `claude mcp add` or a project .mcp.json.".into(),
                secondary,
            ));
        }
        for (i, s) in status.servers.iter().enumerate() {
            let on = s.state != State::Disabled;
            let (dot, what): (Hsla, &str) = match s.state {
                State::Connected => (rgb(DOT_SUCCESS).into(), ""),
                State::Connecting => (rgb(DOT_WARNING).into(), "connecting…"),
                State::NeedsAuth => (rgb(DOT_WARNING).into(), "needs sign-in"),
                State::Failed => (rgb(DOT_FAILURE).into(), "failed"),
                State::Disabled => (secondary.opacity(0.5), "disabled"),
                State::Other => (secondary, ""),
            };
            let detail = match (what, s.detail.as_str()) {
                ("", d) => d.to_string(),
                (w, "") => w.to_string(),
                (w, d) => format!("{w}: {d}"),
            };
            let (name, name2) = (s.name.clone(), s.name.clone());
            let retry = matches!(
                s.state,
                State::Failed | State::NeedsAuth | State::Connecting
            );
            let orange: Hsla = rgb(CLAUDE_ORANGE).into();
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .min_h(px(26.))
                    .px(px(8.))
                    .rounded(px(4.))
                    .hover(move |st| st.bg(hover))
                    .child(div().flex_none().size(px(7.)).rounded_full().bg(dot))
                    .child(
                        div()
                            .flex_none()
                            .max_w(relative(0.6))
                            .truncate()
                            .when(!on, |d| d.text_color(secondary))
                            .child(s.name.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(secondary)
                            .child(detail),
                    )
                    .when(retry, |d| {
                        let label = if s.state == State::NeedsAuth {
                            "Sign in"
                        } else {
                            "Reconnect"
                        };
                        d.child(
                            div()
                                .id(("mcp-retry", i))
                                .flex_none()
                                .px(px(6.))
                                .rounded(px(4.))
                                .border_1()
                                .border_color(input_border(cx))
                                .text_size(px(11.))
                                .when(idle, |d| d.cursor_pointer())
                                .when(!idle, |d| d.opacity(0.4))
                                .child(label)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.reconnect_mcp(name2.clone(), cx)
                                })),
                        )
                    })
                    .child(
                        div()
                            .id(("mcp-switch", i))
                            .flex()
                            .flex_none()
                            .items_center()
                            .w(px(26.))
                            .h(px(14.))
                            .p(px(2.))
                            .rounded_full()
                            .bg(if on { orange } else { secondary.opacity(0.35) })
                            .when(on, |d| d.justify_end())
                            .when(idle, |d| d.cursor_pointer())
                            .when(!idle, |d| d.opacity(0.4))
                            .child(div().size(px(10.)).rounded_full().bg(rgb(IVORY)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_mcp_enabled(name.clone(), !on, cx)
                            })),
                    ),
            );
        }
        list
    }
}
