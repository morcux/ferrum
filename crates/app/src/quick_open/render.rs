//! How the picker is drawn.

use super::*;

impl Render for QuickOpen {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows: Vec<AnyElement> = self
            .rows
            .iter()
            .enumerate()
            .map(|(ix, r)| self.render_row(ix, r, cx))
            .collect();
        div()
            .id("quick-open")
            .w(px(600.))
            .max_w(relative(0.9))
            .flex()
            .flex_col()
            .gap(px(6.))
            .p(px(6.))
            .rounded(px(6.))
            .bg(wb(cx, "quickInput.background"))
            .text_color(wb(cx, "quickInput.foreground"))
            .shadow(vec![BoxShadow {
                color: wb(cx, "widget.shadow"),
                offset: point(px(0.), px(0.)),
                blur_radius: px(8.),
                spread_radius: px(2.),
                inset: false,
            }])
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                cx.stop_propagation();
                this.move_sel(1, cx);
            }))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                cx.stop_propagation();
                this.move_sel(-1, cx);
            }))
            .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                cx.stop_propagation();
                this.dismiss(cx);
            }))
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                let m = &ev.keystroke.modifiers;
                if ev.keystroke.key == "tab"
                    && !m.shift
                    && !m.control
                    && !m.platform
                    && !m.alt
                    && this.complete(window, cx)
                {
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.dismiss(cx)))
            .child(
                div()
                    .rounded(px(2.))
                    .border_1()
                    .border_color(wb(cx, "focusBorder"))
                    .bg(wb(cx, "input.background"))
                    .child(Input::new(&self.input).appearance(false)),
            )
            .child(
                div()
                    .id("qo-list")
                    .flex()
                    .flex_col()
                    .max_h(px(22. * 20.))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .children(rows),
            )
    }
}

/// VS Code's keybinding label: one small box per key.
pub(super) fn keybinding(keys: &str, cx: &App) -> Div {
    div()
        .flex()
        .flex_none()
        .gap(px(2.))
        .children(ui::keycaps(keys).into_iter().map(|k| {
            div()
                .px(px(4.))
                .rounded(px(3.))
                .border_1()
                .border_color(wb(cx, "keybindingLabel.border"))
                .bg(wb(cx, "keybindingLabel.background"))
                .text_color(wb(cx, "keybindingLabel.foreground"))
                .text_size(px(11.))
                .child(k)
        }))
}

/// "symbol-enum-member" -> "enumeratorMember" (VS Code's symbolIcon.* colors).
fn symbol_color_key(icon: &str) -> String {
    let name = icon.trim_start_matches("symbol-");
    match name {
        "enum-member" => "enumeratorMember".into(),
        "type-parameter" => "typeParameter".into(),
        "key" => "key".into(),
        other => other.to_string(),
    }
}

impl QuickOpen {
    fn render_row(&self, ix: usize, row: &Row, cx: &mut Context<Self>) -> AnyElement {
        let selected = ix == self.selected;
        let fg = wb(
            cx,
            if selected {
                "list.activeSelectionForeground"
            } else {
                "foreground"
            },
        );
        let desc = wb(cx, "descriptionForeground");
        let hl = HighlightStyle {
            color: Some(wb(cx, "list.highlightForeground")),
            font_weight: Some(FontWeight::BOLD),
            ..Default::default()
        };
        let label = |text: &str, hits: &[usize], offset: usize| {
            let highlights: Vec<(std::ops::Range<usize>, HighlightStyle)> = hits
                .iter()
                .filter(|&&h| h >= offset && h < offset + text.len())
                .map(|&h| {
                    let s = h - offset;
                    let len = text[s..].chars().next().map_or(1, char::len_utf8);
                    (s..s + len, hl)
                })
                .collect();
            StyledText::new(text.to_string()).with_highlights(highlights)
        };
        let base = div()
            .id(("qo-row", ix))
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(22.))
            .px(px(11.))
            .rounded(px(3.))
            .text_size(px(13.))
            .text_color(fg)
            .cursor_pointer()
            .when(selected, |d| d.bg(wb(cx, "quickInputList.focusBackground")))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.selected = ix;
                this.accept(false, window, cx);
            }));
        match row {
            Row::File {
                path,
                rel,
                hits,
                recent,
            } => {
                let name_start = rel.rfind('/').map_or(0, |i| i + 1);
                let name = &rel[name_start..];
                let dir = rel[..name_start].trim_end_matches('/');
                base.child(ui::file_icon(cx, path, fg))
                    .child(div().flex_none().child(label(name, hits, name_start)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(desc)
                            .child(label(dir, hits, 0)),
                    )
                    .when(*recent && ix == 0, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .text_size(px(12.))
                                .text_color(desc)
                                .child("recently opened"),
                        )
                    })
                    .into_any_element()
            }
            Row::Command { cmd, hits, recent } => base
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(label(cmd.title, hits, 0)),
                )
                .when(*recent && ix == 0, |d| {
                    d.child(
                        div()
                            .flex_none()
                            .text_size(px(12.))
                            .text_color(desc)
                            .child("recently used"),
                    )
                })
                .when(!cmd.keys.is_empty(), |d| d.child(keybinding(cmd.keys, cx)))
                .into_any_element(),
            Row::GotoLine { label: l, .. } => base.child(l.clone()).into_any_element(),
            Row::Symbol { sym, hits } => base
                .child(ui::codicon(
                    cx,
                    sym.icon,
                    wb(
                        cx,
                        &format!("symbolIcon.{}Foreground", symbol_color_key(sym.icon)),
                    ),
                ))
                .child(div().flex_none().child(label(&sym.name, hits, 0)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(desc)
                        .child(sym.container.clone()),
                )
                .into_any_element(),
            Row::Folder {
                display,
                name_start,
                hits,
                ..
            }
            | Row::Dir {
                display,
                name_start,
                hits,
                ..
            } => {
                let name = &display[*name_start..];
                let dir = display[..*name_start].trim_end_matches('/');
                base.child(ui::codicon(cx, "folder", fg))
                    .child(div().flex_none().child(label(name, hits, *name_start)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(desc)
                            .child(label(dir, hits, 0)),
                    )
                    .when(
                        ix == 0 && self.query(cx).is_empty() && matches!(row, Row::Folder { .. }),
                        |d| {
                            d.child(
                                div()
                                    .flex_none()
                                    .text_size(px(12.))
                                    .text_color(desc)
                                    .child("recently opened"),
                            )
                        },
                    )
                    .into_any_element()
            }
            Row::Theme { name, hits, header } => base
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(label(name, hits, 0)),
                )
                .when_some(*header, |d, h| {
                    d.child(
                        div()
                            .flex_none()
                            .text_size(px(12.))
                            .text_color(desc)
                            .child(h),
                    )
                })
                .into_any_element(),
            Row::Message(m) => base.text_color(desc).child(m.clone()).into_any_element(),
        }
    }
}
