//! Drawing the timeline: messages, tool calls, cards.

use super::*;

/// Fades `el` in and out while `on` (a running step).
fn pulsing(el: Div, id: impl Into<ElementId>, on: bool) -> AnyElement {
    if !on {
        return el.into_any_element();
    }
    el.with_animation(
        id,
        Animation::new(std::time::Duration::from_millis(1200))
            .repeat()
            .with_easing(pulsating_between(0.3, 1.)),
        |el, t| el.opacity(t),
    )
    .into_any_element()
}

fn diff_box(d: &DiffBlock, mono: &SharedString, cx: &App) -> Div {
    let colors = crate::vscode_theme::editor_colors(cx);
    div()
        .my(px(6.))
        .flex()
        .flex_col()
        .rounded(px(5.))
        .border_1()
        .border_color(input_border(cx))
        .overflow_hidden()
        .font_family(mono.clone())
        .text_size(px(12.))
        .child(
            div()
                .px(px(6.))
                .py(px(2.))
                .text_color(wb(cx, "descriptionForeground"))
                .child(d.path.clone()),
        )
        // `split('\n')` keeps empty lines (`lines()` + an empty div would collapse them)
        .children(diff_lines(&d.old).map(|l| {
            div()
                .px(px(6.))
                .bg(colors.removed_bg)
                .child(format!("- {l}"))
        }))
        .children(diff_lines(&d.new).map(|l| {
            div()
                .px(px(6.))
                .bg(colors.inserted_bg)
                .child(format!("+ {l}"))
        }))
}

fn diff_lines(text: &str) -> impl Iterator<Item = &str> {
    let t = text.strip_suffix('\n').unwrap_or(text);
    t.split('\n').filter(move |_| !text.is_empty())
}

/// ("Read", "src/main.rs") from the ACP kind + title.
fn tool_label(kind: &ToolKind, title: &str) -> (String, String) {
    let name = match kind {
        ToolKind::Read => "Read",
        ToolKind::Edit => "Edit",
        ToolKind::Delete => "Delete",
        ToolKind::Move => "Move",
        ToolKind::Search => "Search",
        ToolKind::Execute => "Bash",
        ToolKind::Think => "Think",
        ToolKind::Fetch => "Fetch",
        ToolKind::SwitchMode => "Mode",
        _ => {
            let (first, rest) = title.split_once(' ').unwrap_or((title, ""));
            return (first.to_string(), rest.to_string());
        }
    };
    let args = title
        .strip_prefix(name)
        .map(str::trim)
        .unwrap_or(title)
        .trim_matches('`')
        .to_string();
    (name.to_string(), args)
}

fn lower_first(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_lowercase().chain(c).collect(),
        None => String::new(),
    }
}

/// 42s, 3m 07s
fn fmt_secs(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else {
        format!("{}m {:02}s", secs / 60, secs % 60)
    }
}

/// Replies' markdown like the VS Code extension: code at 12px (the editor's
/// font size is far too big next to 13px prose), compact padding.
pub(super) fn markdown_style() -> TextViewStyle {
    let mut code = gpui::StyleRefinement::default()
        .text_size(px(12.))
        .line_height(gpui::relative(1.5));
    code.padding.left = Some(px(12.).into());
    code.padding.right = Some(px(12.).into());
    code.padding.bottom = Some(px(10.).into());
    TextViewStyle::default().code_block(code)
}

impl AgentPanel {
    /// Subagents and background commands above the input: what each is doing
    /// and for how long. They stay while they run, also past the end of the
    /// turn; once all are done one line remains until the next message. Click
    /// a row to scroll to its card.
    pub(super) fn render_agents(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.show_history || self.tasks.listed().next().is_none() {
            return None;
        }
        let now = std::time::Instant::now();
        let running = self.tasks.any_running();
        let secondary = wb(cx, "descriptionForeground");
        let orange: Hsla = rgb(CLAUDE_ORANGE).into();
        let mono = cx.theme().mono_font_family.clone();
        let hover = wb(cx, "list.hoverBackground");
        let mut col = div()
            .id("agents-strip")
            .w_full()
            .flex()
            .flex_col()
            .flex_none()
            .max_h(px(180.))
            .overflow_y_scroll()
            .px(px(10.))
            .pb(px(4.))
            .text_size(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(4.))
                    .child(ui::codicon(
                        cx,
                        "organization",
                        if running { orange } else { secondary },
                    ))
                    .child(
                        div()
                            .when(running, |d| d.font_weight(FontWeight::SEMIBOLD))
                            .when(!running, |d| d.text_color(secondary))
                            .child(self.tasks.summary()),
                    ),
            );
        for (row, t) in self.tasks.listed().enumerate() {
            let run = t.running();
            let failed = t.ended.is_some_and(|(_, e)| e == agent::TaskEnd::Failed);
            if !running && !failed {
                continue;
            }
            let dot: Hsla = match t.ended {
                None => orange,
                Some((_, agent::TaskEnd::Completed)) => rgb(DOT_SUCCESS).into(),
                Some((_, agent::TaskEnd::Failed)) => rgb(DOT_FAILURE).into(),
                Some((_, agent::TaskEnd::Stopped)) => secondary,
            };
            // its card in the chat, and the latest tool call shown there
            let card = t.tool_call.as_ref().and_then(|call| {
                self.items
                    .iter()
                    .rposition(|it| matches!(it, Item::Tool { id, .. } if id.to_string() == *call))
            });
            let last = card.and_then(|ix| match &self.items[ix] {
                Item::Tool { children, .. } => children.last(),
                _ => None,
            });
            let doing = run.then(|| match last {
                Some(c) => {
                    let (name, args) = tool_label(&c.kind, &c.title);
                    format!("{name} {args}").trim_end().to_string()
                }
                None => t.doing.clone().unwrap_or_default(),
            });
            let mut facts = Vec::new();
            if let Some(q) = t.quiet(now) {
                facts.push(format!("quiet {}", fmt_secs(q.as_secs())));
            }
            if t.is_agent() {
                facts.push(format!("{} tools", t.tools));
            }
            facts.push(fmt_secs(t.elapsed(now).as_secs()));
            if let Some((_, end)) = t.ended {
                facts.push(
                    match end {
                        agent::TaskEnd::Completed => "done",
                        agent::TaskEnd::Failed => "failed",
                        agent::TaskEnd::Stopped => "stopped",
                    }
                    .to_string(),
                );
            }
            let agent = t.is_agent();
            let kind = if agent {
                t.agent_type.clone()
            } else {
                Some("background".to_string())
            };
            // agents: a dot and a filled badge; background tasks: an icon and
            // a quiet outlined one; ended ones: how they ended, and faded
            let mark = if let Some((_, end)) = t.ended {
                let icon = match end {
                    agent::TaskEnd::Completed => "check",
                    agent::TaskEnd::Failed => "error",
                    agent::TaskEnd::Stopped => "circle-slash",
                };
                ui::codicon_sized(cx, icon, 13., dot).into_any_element()
            } else if agent {
                let dot = div().flex_none().size(px(7.)).rounded_full().bg(dot);
                pulsing(dot, ("agent-dot", row), true)
            } else {
                ui::codicon_sized(cx, "terminal", 13., secondary).into_any_element()
            };
            col = col.child(
                div()
                    .id(("agent-row", row))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .min_w_0()
                    .px(px(4.))
                    .py(px(1.))
                    .rounded(px(4.))
                    .when(!run, |d| d.opacity(0.55))
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .justify_center()
                            .w(px(13.))
                            .child(mark),
                    )
                    .children(kind.map(|k| {
                        div()
                            .flex_none()
                            .px(px(4.))
                            .rounded(px(3.))
                            .text_size(px(11.))
                            .border_1()
                            .map(|d| {
                                if agent {
                                    let bg = wb(cx, "badge.background");
                                    d.bg(bg)
                                        .border_color(bg)
                                        .text_color(wb(cx, "badge.foreground"))
                                } else {
                                    d.border_color(secondary.opacity(0.5)).text_color(secondary)
                                }
                            })
                            .child(k)
                    }))
                    .child(
                        div()
                            .flex_none()
                            .max_w(px(220.))
                            .truncate()
                            .when(!agent, |d| d.text_color(secondary))
                            .child(t.name.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(mono.clone())
                            .text_size(px(11.))
                            .text_color(secondary)
                            .child(doing.unwrap_or_default()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(secondary)
                            .child(facts.join(" · ")),
                    )
                    .when_some(card, |d, ix| {
                        d.cursor_pointer()
                            .hover(move |s| s.bg(hover))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.list.scroll_to_reveal_item(ix);
                                cx.notify();
                            }))
                    }),
            );
        }
        Some(col.into_any_element())
    }

    /// Under a command or subagent that Claude waits for: lets Claude go on
    /// while it keeps running.
    fn render_run_in_background(
        &self,
        ix: usize,
        call: String,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let secondary = wb(cx, "descriptionForeground");
        let fg = wb(cx, "foreground");
        let asked = self.backgrounding.get(&call).copied();
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .pt(px(4.))
            .text_size(px(12.))
            .text_color(secondary)
            .when(asked != Some(true), |d| {
                d.child(
                    div()
                        .id(("run-in-background", ix))
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .px(px(6.))
                        .py(px(1.))
                        .rounded(px(4.))
                        .border_1()
                        .border_color(secondary.opacity(0.5))
                        .cursor_pointer()
                        .hover(move |s| s.text_color(fg).border_color(fg))
                        .child(ui::codicon_sized(cx, "run-all", 12., secondary))
                        .child("Run in background")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.backgrounding.insert(call.clone(), true);
                            this.mark(ix);
                            this.sync_list();
                            this.send(AgentCommand::Background(call.clone()), cx);
                            cx.notify();
                        })),
                )
            })
            .when(asked == Some(true), |d| {
                d.child("Moving to the background…")
            })
            .when(asked == Some(false), |d| {
                d.child("Could not move it: it may have just finished.")
            })
    }

    /// Claude works though no message of the user is being answered, e.g. it
    /// reacts to a background command that finished.
    pub(super) fn background_turn(&self) -> Option<std::time::Instant> {
        self.tasks
            .session_since()
            .filter(|_| !self.busy && self.mcp_running.is_none())
    }

    /// "✻ Thinking… 12s · stop with ■" above the input while Claude works, so
    /// it is always clear whether it is still going.
    pub(super) fn render_working(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.show_history {
            return None;
        }
        let background = self.background_turn();
        let since = self.busy_since.filter(|_| self.busy).or(background)?;
        let secondary = wb(cx, "descriptionForeground");
        let orange: Hsla = rgb(CLAUDE_ORANGE).into();
        let status = if background.is_some() {
            SharedString::from("Working in the background…")
        } else if self.status.is_empty() {
            SharedString::from("Working…")
        } else {
            self.status.clone()
        };
        let waiting = status.starts_with("Waiting");
        let elapsed = fmt_secs(since.elapsed().as_secs());
        Some(
            div()
                .w_full()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.))
                .px(px(14.))
                .pb(px(4.))
                .text_size(px(12.))
                .child(pulsing(
                    div().text_color(orange).child("✻"),
                    "working-star",
                    true,
                ))
                .child(
                    div()
                        .text_color(if waiting {
                            orange
                        } else {
                            wb(cx, "foreground")
                        })
                        .child(status),
                )
                .child(div().text_color(secondary).child(elapsed))
                .into_any_element(),
        )
    }

    pub(super) fn timeline(&self, ix: usize, dot: Hsla, child: AnyElement, cx: &App) -> AnyElement {
        self.timeline_dot(ix, dot, false, child, cx)
    }

    /// `pulse`: the step is still running (the extension blinks its dot).
    fn timeline_dot(
        &self,
        ix: usize,
        dot: Hsla,
        pulse: bool,
        child: AnyElement,
        cx: &App,
    ) -> AnyElement {
        let prev = ix > 0 && self.items[ix - 1].on_timeline();
        let next = self.items.get(ix + 1).is_some_and(Item::on_timeline);
        let line = wb(cx, "descriptionForeground").opacity(0.3);
        div()
            .relative()
            .pl(px(30.))
            .py(px(8.))
            .when(prev || next, |d| {
                d.child(
                    div()
                        .absolute()
                        .left(px(12.))
                        .w(px(1.))
                        .bg(line)
                        .top(if prev { px(0.) } else { px(18.) })
                        .when(next, |d| d.bottom_0())
                        .when(!next, |d| d.h(px(18.))),
                )
            })
            .child(pulsing(
                div()
                    .absolute()
                    .left(px(9.))
                    .top(px(15.))
                    .size(px(7.))
                    .rounded_full()
                    .bg(dot),
                ("dot", ix),
                pulse,
            ))
            .child(child)
            .into_any_element()
    }

    pub(super) fn render_item(&self, ix: usize, item: &Item, cx: &mut Context<Self>) -> AnyElement {
        let secondary = wb(cx, "descriptionForeground");
        let border = input_border(cx);
        match item {
            Item::User(t) => div()
                .py(px(8.))
                .child(
                    div()
                        .px(px(6.))
                        .py(px(4.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(border)
                        .bg(wb(cx, "input.background"))
                        .relative()
                        .group("user-message")
                        // a markdown view (of the text escaped) for its mouse
                        // selection and ⌘C, like the replies
                        .child(
                            TextView::markdown(("user-md", ix), crate::mcp::plain_markdown(t))
                                .style(markdown_style()),
                        )
                        .child({
                            let text = t.clone();
                            let hover = wb(cx, "list.hoverBackground");
                            div()
                                .id(("copy-user", ix))
                                .absolute()
                                .top(px(2.))
                                .right(px(2.))
                                .p(px(3.))
                                .rounded(px(4.))
                                .cursor_pointer()
                                .bg(wb(cx, "input.background"))
                                .invisible()
                                .group_hover("user-message", |s| s.visible())
                                .hover(move |s| s.bg(hover))
                                .child(ui::codicon_sized(cx, "copy", 13., secondary))
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()))
                                })
                        }),
                )
                .into_any_element(),
            Item::Agent(t) => {
                let body = TextView::markdown(("md", ix), t.clone())
                    .style(markdown_style())
                    .into_any_element();
                self.timeline(ix, secondary, body, cx)
            }
            Item::Thought { text, open } => {
                let body = div()
                    .id(("thought", ix))
                    .cursor_pointer()
                    .text_color(secondary)
                    .italic()
                    .child(if *open {
                        text.clone()
                    } else {
                        "Thinking…".to_string()
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_open(ix, cx)))
                    .into_any_element();
                self.timeline(ix, secondary, body, cx)
            }
            Item::Error(e) => {
                let body = div()
                    .text_color(wb(cx, "errorForeground"))
                    .child(e.clone())
                    .into_any_element();
                self.timeline(ix, rgb(DOT_FAILURE).into(), body, cx)
            }
            Item::Tool {
                id,
                kind,
                title,
                status,
                output,
                diffs,
                open,
                children,
                agent,
                ..
            } => {
                // an agent's call completes at its launch: ask whether it still runs
                let running = (self.busy
                    && matches!(status, ToolCallStatus::Pending | ToolCallStatus::InProgress))
                    || (agent.is_some() && self.tasks.runs(&id.to_string()));
                let failed = matches!(status, ToolCallStatus::Failed);
                let dot: Hsla = match status {
                    _ if running && agent.is_some() => rgb(CLAUDE_ORANGE).into(),
                    ToolCallStatus::Completed => rgb(DOT_SUCCESS).into(),
                    ToolCallStatus::Failed => rgb(DOT_FAILURE).into(),
                    _ if running => rgb(CLAUDE_ORANGE).into(),
                    _ => secondary,
                };
                let (name, args) = match agent {
                    Some(a) => (
                        "Agent".to_string(),
                        match &a.kind {
                            Some(k) => format!("{k} · {title}"),
                            None => title.clone(),
                        },
                    ),
                    None => tool_label(kind, title),
                };
                let mono = cx.theme().mono_font_family.clone();
                let has_body = !output.is_empty() || !diffs.is_empty() || !children.is_empty();
                let head = div()
                    .id(("tool", ix))
                    .flex()
                    .items_start()
                    .gap(px(4.))
                    .when(has_body, |d| d.cursor_pointer())
                    .child(div().flex_none().font_weight(FontWeight::BOLD).child(name))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .pt(px(1.))
                            .font_family(mono.clone())
                            .text_size(px(11.)) // .85em of 13px
                            .text_color(secondary)
                            .child(args),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_open(ix, cx)));
                let mut col = div().flex().flex_col().child(head);
                if !children.is_empty() {
                    // a subagent's tool calls: the last few while collapsed, all when open
                    let shown = if *open {
                        0
                    } else {
                        children.len().saturating_sub(3)
                    };
                    let mut sub = div()
                        .flex()
                        .flex_col()
                        .gap(px(1.))
                        .pl(px(10.))
                        .py(px(4.))
                        .text_size(px(12.));
                    if shown > 0 {
                        sub = sub.child(
                            div()
                                .text_color(secondary)
                                .child(format!("+{shown} more tool uses")),
                        );
                    }
                    for c in &children[shown..] {
                        let dot: Hsla = match c.status {
                            ToolCallStatus::Completed => rgb(DOT_SUCCESS).into(),
                            ToolCallStatus::Failed => rgb(DOT_FAILURE).into(),
                            _ => secondary,
                        };
                        let (name, args) = tool_label(&c.kind, &c.title);
                        sub = sub.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .min_w_0()
                                .child(div().flex_none().size(px(5.)).rounded_full().bg(dot))
                                .child(
                                    div()
                                        .flex_none()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(name),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .font_family(mono.clone())
                                        .text_size(px(11.))
                                        .text_color(secondary)
                                        .child(args),
                                ),
                        );
                    }
                    col = col.child(sub);
                }
                if self.tasks.can_background(&id.to_string()) {
                    col = col.child(self.render_run_in_background(ix, id.to_string(), cx));
                }
                if *open || !diffs.is_empty() {
                    for d in diffs {
                        col = col.child(diff_box(d, &mono, cx));
                    }
                }
                // a failure shows its error right away (first lines), like the extension
                if (*open || failed) && !output.is_empty() {
                    let max = if *open { 40 } else { 6 };
                    let shown: String = output.lines().take(max).collect::<Vec<_>>().join("\n");
                    col = col.child(
                        div()
                            .my(px(8.))
                            .p(px(6.))
                            .rounded(px(5.))
                            .border_1()
                            .border_color(border)
                            .font_family(mono)
                            .text_size(px(12.))
                            .text_color(if failed {
                                wb(cx, "errorForeground")
                            } else {
                                secondary
                            })
                            .child(shown),
                    );
                }
                self.timeline_dot(ix, dot, running, col.into_any_element(), cx)
            }
            Item::Notice {
                severity,
                title,
                description,
            } => {
                let dot: Hsla = match severity {
                    NoticeSeverity::Error => rgb(DOT_FAILURE).into(),
                    NoticeSeverity::Warning => rgb(DOT_WARNING).into(),
                    _ => secondary,
                };
                let body = div()
                    .flex()
                    .flex_col()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title.clone()))
                    .when_some(description.clone(), |d, desc| {
                        d.child(div().text_color(secondary).child(desc))
                    })
                    .into_any_element();
                self.timeline(ix, dot, body, cx)
            }
            Item::Compaction {
                status,
                summary,
                error,
                open,
                ..
            } => {
                let (label, dot): (String, Hsla) = match status {
                    CompactionStatus::Completed => {
                        ("Conversation compacted".into(), rgb(DOT_SUCCESS).into())
                    }
                    CompactionStatus::Failed => (
                        format!(
                            "Compacting failed{}",
                            error.as_ref().map(|e| format!(": {e}")).unwrap_or_default()
                        ),
                        rgb(DOT_FAILURE).into(),
                    ),
                    CompactionStatus::Cancelled => ("Compacting cancelled".into(), secondary),
                    _ => ("Compacting conversation…".into(), rgb(DOT_WARNING).into()),
                };
                let has_summary = !summary.trim().is_empty();
                let body = div()
                    .id(("compaction", ix))
                    .flex()
                    .flex_col()
                    .when(has_summary, |d| d.cursor_pointer())
                    .child(div().italic().text_color(secondary).child(label))
                    .when(*open && has_summary, |d| {
                        d.child(
                            TextView::markdown(("compaction-md", ix), summary.clone())
                                .style(markdown_style())
                                .text_color(secondary),
                        )
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_open(ix, cx)))
                    .into_any_element();
                self.timeline(ix, dot, body, cx)
            }
            Item::Question {
                message,
                fields,
                picks,
                texts,
                answered,
                ..
            } => {
                let hover = wb(cx, "list.hoverBackground");
                let mut card = div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .p(px(8.))
                    .mb(px(6.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(if answered.is_none() {
                        rgb(DOT_WARNING).into()
                    } else {
                        border
                    })
                    .bg(wb(cx, "editorWidget.background"))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(div().flex_none().child(ui::codicon(
                                cx,
                                "question",
                                rgb(CLAUDE_ORANGE).into(),
                            )))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(message.clone()),
                            ),
                    );
                if let Some(a) = answered {
                    card = card.child(div().text_color(secondary).child(a.clone()));
                    return card.into_any_element();
                }
                for (fi, f) in fields.iter().enumerate() {
                    let mut q = div().flex().flex_col().gap(px(2.));
                    if fields.len() > 1 || f.title.is_some() {
                        let head = f.title.clone().unwrap_or_default();
                        q = q.child(
                            div()
                                .flex()
                                .gap(px(6.))
                                .items_start()
                                .when(!head.is_empty(), |d| {
                                    d.child(
                                        div()
                                            .flex_none()
                                            .mt(px(2.))
                                            .px(px(5.))
                                            .rounded(px(3.))
                                            .text_size(px(11.))
                                            .bg(wb(cx, "badge.background"))
                                            .text_color(wb(cx, "badge.foreground"))
                                            .child(head),
                                    )
                                })
                                .when_some(f.description.clone(), |d, desc| {
                                    d.child(div().flex_1().min_w_0().child(desc))
                                }),
                        );
                    }
                    for (oi, (_, label, desc)) in f.options.iter().enumerate() {
                        let on = picks.get(fi).is_some_and(|p| p.contains(&oi));
                        let icon = match (f.multi, on) {
                            (true, true) => "pass-filled",
                            (true, false) => "circle-large-outline",
                            (false, true) => "circle-large-filled",
                            (false, false) => "circle-large-outline",
                        };
                        let fg: Hsla = if on {
                            rgb(CLAUDE_ORANGE).into()
                        } else {
                            secondary
                        };
                        q = q.child(
                            div()
                                .id(("q-opt", ix * 1024 + fi * 32 + oi))
                                .flex()
                                .items_start()
                                .gap(px(8.))
                                .px(px(8.))
                                .py(px(4.))
                                .rounded(px(4.))
                                .cursor_pointer()
                                .bg(wb(cx, "input.background"))
                                .hover(move |s| s.bg(hover))
                                .child(
                                    div()
                                        .flex_none()
                                        .pt(px(1.))
                                        .child(ui::codicon(cx, icon, fg)),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .flex_1()
                                        .min_w_0()
                                        .child(label.clone())
                                        .when_some(desc.clone(), |d, desc| {
                                            d.child(
                                                div()
                                                    .text_size(px(12.))
                                                    .text_color(secondary)
                                                    .child(desc),
                                            )
                                        }),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_pick(ix, fi, oi, cx)
                                })),
                        );
                    }
                    if let Some(Some(t)) = texts.get(fi) {
                        q = q.child(
                            div()
                                .px(px(4.))
                                .rounded(px(4.))
                                .border_1()
                                .border_color(border)
                                .bg(wb(cx, "input.background"))
                                .child(Input::new(t).appearance(false)),
                        );
                    }
                    card = card.child(q);
                }
                let button = |id: &'static str, label: &'static str, primary: bool| {
                    div()
                        .id((id, ix))
                        .px(px(10.))
                        .py(px(3.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .when(primary, |d| d.bg(rgb(CLAY_BUTTON)).text_color(rgb(IVORY)))
                        .when(!primary, |d| d.border_1().border_color(border))
                        .child(label)
                };
                card.child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .child(button("q-submit", "Submit", true).on_click(
                            cx.listener(move |this, _, _, cx| this.answer_question(ix, false, cx)),
                        ))
                        .child(button("q-skip", "Skip", false).on_click(
                            cx.listener(move |this, _, _, cx| this.answer_question(ix, true, cx)),
                        )),
                )
                .into_any_element()
            }
            Item::SignIn {
                message,
                url,
                answered,
                ..
            } => {
                let host = url
                    .split("://")
                    .nth(1)
                    .and_then(|r| r.split(['/', '?']).next())
                    .unwrap_or_default()
                    .to_string();
                let mut card = div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .p(px(8.))
                    .mb(px(6.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(if answered.is_none() {
                        rgb(DOT_WARNING).into()
                    } else {
                        border
                    })
                    .bg(wb(cx, "editorWidget.background"))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(message.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(secondary)
                            .child(format!(
                                "Sign in on {host}; the server connects when you finish."
                            )),
                    );
                if let Some(a) = answered {
                    card = card.child(div().text_color(secondary).child(format!("→ {a}")));
                } else {
                    let button = |id: &'static str, label: &'static str, primary: bool| {
                        div()
                            .id((id, ix))
                            .px(px(10.))
                            .py(px(3.))
                            .rounded(px(4.))
                            .cursor_pointer()
                            .when(primary, |d| d.bg(rgb(CLAY_BUTTON)).text_color(rgb(IVORY)))
                            .when(!primary, |d| d.border_1().border_color(border))
                            .child(label)
                    };
                    card = card.child(
                        div()
                            .flex()
                            .gap(px(6.))
                            .child(button("sign-in-open", "Open sign-in page", true).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.answer_sign_in(ix, true, cx)
                                }),
                            ))
                            .child(button("sign-in-cancel", "Cancel", false).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.answer_sign_in(ix, false, cx)
                                }),
                            )),
                    );
                }
                card.into_any_element()
            }
            Item::Permission {
                title,
                diffs,
                options,
                answered,
                ..
            } => {
                let mono = cx.theme().mono_font_family.clone();
                let mut card = div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .p(px(8.))
                    .mb(px(6.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(if answered.is_none() {
                        rgb(DOT_WARNING).into()
                    } else {
                        border
                    })
                    .bg(wb(cx, "editorWidget.background"))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("Allow Claude to {}?", lower_first(title))),
                    );
                for d in diffs {
                    card = card.child(diff_box(d, &mono, cx));
                }
                if let Some(a) = answered {
                    card = card.child(div().text_color(secondary).child(format!("→ {a}")));
                } else {
                    let hover = wb(cx, "list.hoverBackground");
                    for (i, (id, name)) in options.iter().enumerate() {
                        let choice = (id.clone(), name.clone());
                        card = card.child(
                            div()
                                .id(("perm", ix * 16 + i))
                                .flex()
                                .gap(px(8.))
                                .px(px(8.))
                                .py(px(4.))
                                .rounded(px(4.))
                                .cursor_pointer()
                                .bg(wb(cx, "input.background"))
                                .hover(move |s| s.bg(hover))
                                .child(div().text_color(secondary).child(format!("{}", i + 1)))
                                .child(name.clone())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.answer(ix, Some(choice.clone()), cx)
                                })),
                        );
                    }
                }
                card.into_any_element()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ToolKind, tool_label};

    #[test]
    fn tool_labels() {
        assert_eq!(
            tool_label(&ToolKind::Read, "Read src/main.rs"),
            ("Read".into(), "src/main.rs".into())
        );
        assert_eq!(
            tool_label(&ToolKind::Execute, "`ls -la`"),
            ("Bash".into(), "ls -la".into())
        );
        assert_eq!(
            tool_label(&ToolKind::Other, "TodoWrite update"),
            ("TodoWrite".into(), "update".into())
        );
    }
}
