//! How the screen is drawn.

use super::*;

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let font_family = cx.theme().mono_font_family.clone();
        let font_size = cx.theme().mono_font_size;
        let font_id = window
            .text_system()
            .resolve_font(&font(font_family.clone()));
        let width = window
            .text_system()
            .advance(font_id, font_size, 'm')
            .map(|s| s.width)
            .unwrap_or(font_size * 0.6);
        let cell = size_px(width, (font_size * 1.3).round());
        let palette_bg = Palette::from_theme(cx).background;
        let palette_fg = Palette::from_theme(cx).foreground;
        let rows = self.render_rows(cx);
        let view = cx.entity().downgrade();
        div()
            .id("terminal")
            .key_context("Terminal")
            .track_focus(&self.focus)
            .size_full()
            .px(px(8.))
            .pt(px(4.))
            .bg(palette_bg)
            .text_color(palette_fg)
            .font_family(font_family)
            .text_size(font_size)
            .line_height(cell.height)
            .cursor(CursorStyle::IBeam)
            .on_key_down(cx.listener(Self::on_key))
            .on_action(cx.listener(|this, _: &SendTab, _, cx| this.send_key(&b"\t"[..], cx)))
            .on_action(
                cx.listener(|this, _: &SendBackTab, _, cx| this.send_key(&b"\x1b[Z"[..], cx)),
            )
            .on_scroll(cx.listener(Self::on_scroll))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                    this.focus(window, cx);
                    let (point, side) = this.point_at(ev.position);
                    let ty = match ev.click_count {
                        2 => SelectionType::Semantic,
                        3 => SelectionType::Lines,
                        _ => SelectionType::Simple,
                    };
                    this.term.lock().selection = Some(Selection::new(ty, point, side));
                    this.selecting = true;
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if this.selecting && ev.pressed_button == Some(MouseButton::Left) {
                    let (point, side) = this.point_at(ev.position);
                    if let Some(sel) = this.term.lock().selection.as_mut() {
                        sel.update(point, side);
                    }
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    this.selecting = false;
                    let mut term = this.term.lock();
                    if term.selection.as_ref().is_some_and(|s| s.is_empty()) {
                        term.selection = None;
                    }
                    drop(term);
                    cx.notify();
                }),
            )
            .child(
                div()
                    .relative()
                    .size_full()
                    .overflow_hidden()
                    .child(
                        canvas(
                            move |bounds, _, cx| {
                                if let Some(v) = view.upgrade() {
                                    v.update(cx, |v, cx| {
                                        let before = v.size;
                                        v.layout(bounds, cell);
                                        if v.size != before {
                                            cx.notify();
                                        }
                                    });
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_full(),
                    )
                    .child(div().flex().flex_col().children(rows)),
            )
    }
}

impl TerminalView {
    fn render_rows(&self, cx: &App) -> Vec<AnyElement> {
        let palette = Palette::from_theme(cx);
        let term = self.term.lock();
        let content = term.renderable_content();
        let offset = content.display_offset as i32;
        let selection = content.selection;
        let show_cursor = content.mode.contains(TermMode::SHOW_CURSOR) && offset == 0;
        let cursor = content.cursor.point;
        let colors = content.colors;
        type Highlights = Vec<(std::ops::Range<usize>, HighlightStyle)>;
        let mut rows: Vec<(String, Highlights)> = (0..self.size.1)
            .map(|_| (String::new(), Vec::new()))
            .collect();
        for cell in content.display_iter {
            let row = (cell.point.line.0 + offset) as usize;
            let Some((text, styles)) = rows.get_mut(row) else {
                continue;
            };
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            let mut fg = palette.resolve(&cell.fg, colors, true);
            let mut bg = palette.resolve(&cell.bg, colors, false);
            if cell.flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if cell.flags.contains(Flags::DIM) {
                fg = fg.opacity(0.6);
            }
            let selected = selection.is_some_and(|s| s.contains(cell.point));
            let at_cursor = show_cursor && cell.point == cursor;
            if selected {
                bg = palette.selection;
            }
            if at_cursor {
                bg = palette.cursor;
                fg = palette.background;
            }
            let ch = if cell.flags.contains(Flags::HIDDEN) || cell.c == '\0' {
                ' '
            } else {
                cell.c
            };
            let start = text.len();
            text.push(ch);
            let style =
                HighlightStyle {
                    color: Some(fg),
                    background_color: (bg != palette.background).then_some(bg),
                    font_weight: cell.flags.contains(Flags::BOLD).then_some(FontWeight::BOLD),
                    font_style: cell
                        .flags
                        .contains(Flags::ITALIC)
                        .then_some(FontStyle::Italic),
                    underline: cell.flags.intersects(Flags::ALL_UNDERLINES).then(|| {
                        UnderlineStyle {
                            thickness: px(1.),
                            color: Some(fg),
                            wavy: cell.flags.contains(Flags::UNDERCURL),
                        }
                    }),
                    strikethrough: cell.flags.contains(Flags::STRIKEOUT).then(|| {
                        StrikethroughStyle {
                            thickness: px(1.),
                            color: Some(fg),
                        }
                    }),
                    ..Default::default()
                };
            match styles.last_mut() {
                Some((range, last)) if *last == style && range.end == start => {
                    range.end = text.len()
                }
                _ => styles.push((start..text.len(), style)),
            }
        }
        rows.into_iter()
            .map(|(text, styles)| {
                div()
                    .h(self.cell.height)
                    .whitespace_nowrap()
                    .child(StyledText::new(text).with_highlights(styles))
                    .into_any_element()
            })
            .collect()
    }
}
