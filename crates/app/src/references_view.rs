//! VS Code's "Peek References" (⇧F12): a panel with a read-only preview of
//! the selected reference on the left and the references grouped by file on
//! the right. ↑/↓ select, Enter / double-click opens, Esc closes.

use std::path::{Path, PathBuf};

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::input::{
    Editor, EditorState, RangeDecoration, RangeDecorationCollection, RangeDecorationStyle, TabSize,
};
use lsp::lsp_types as lt;

use crate::formatter::offset_of;
use crate::ui::{self, wb};

pub enum PeekEvent {
    Open(PathBuf, lt::Position),
    Close,
}

struct RefLine {
    pos: lt::Position,
    /// byte range of the match in `text` (the trimmed line)
    hit: std::ops::Range<usize>,
    text: String,
    /// byte range of the match in the whole file
    range: std::ops::Range<usize>,
}

struct RefFile {
    path: PathBuf,
    rel: String,
    content: String,
    lines: Vec<RefLine>,
    open: bool,
}

pub struct ReferencesPeek {
    symbol: String,
    files: Vec<RefFile>,
    /// (file, line)
    selected: (usize, usize),
    preview: Entity<EditorState>,
    highlight: RangeDecorationCollection,
    preview_file: Option<usize>,
    focus: FocusHandle,
    scroll: ScrollHandle,
}

impl EventEmitter<PeekEvent> for ReferencesPeek {}

impl ReferencesPeek {
    /// `buffers`: current text of open files (unsaved edits win over disk).
    pub fn new(
        root: &Path,
        symbol: String,
        locations: Vec<lt::Location>,
        buffers: &[(PathBuf, String)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut files: Vec<RefFile> = Vec::new();
        for loc in locations {
            let Some(path) = lsp::uri_to_path(&loc.uri) else {
                continue;
            };
            let ix = match files.iter().position(|f| f.path == path) {
                Some(ix) => ix,
                None => {
                    let content = buffers
                        .iter()
                        .find(|(p, _)| *p == path)
                        .map(|(_, t)| t.clone())
                        .or_else(|| std::fs::read_to_string(&path).ok())
                        .unwrap_or_default();
                    let rel = path
                        .strip_prefix(root)
                        .unwrap_or(&path)
                        .display()
                        .to_string();
                    files.push(RefFile {
                        path: path.clone(),
                        rel,
                        content,
                        lines: vec![],
                        open: true,
                    });
                    files.len() - 1
                }
            };
            let f = &mut files[ix];
            let start = offset_of(&f.content, loc.range.start);
            let end = offset_of(&f.content, loc.range.end).max(start);
            let ls = f.content[..start].rfind('\n').map_or(0, |i| i + 1);
            let le = f.content[start..]
                .find('\n')
                .map_or(f.content.len(), |i| start + i);
            let raw = &f.content[ls..le];
            let trimmed = raw.trim_start();
            let cut = raw.len() - trimmed.len();
            let hit_start = (start - ls).saturating_sub(cut);
            let hit_end = (end.min(le) - ls).saturating_sub(cut).max(hit_start);
            f.lines.push(RefLine {
                pos: loc.range.start,
                hit: hit_start..hit_end,
                text: trimmed.trim_end().to_string(),
                range: start..end,
            });
        }
        for f in &mut files {
            f.lines.sort_by_key(|l| (l.pos.line, l.pos.character));
            f.lines.dedup_by_key(|l| (l.pos.line, l.pos.character));
        }
        files.sort_by(|a, b| a.rel.cmp(&b.rel));

        let preview = cx.new(|cx| {
            let mut s = EditorState::new(window, cx).soft_wrap(false);
            s.set_readonly(true, cx);
            s
        });
        let highlight = preview.update(cx, |s, cx| {
            s.create_range_decorations_collection(vec![], cx)
        });
        let mut this = Self {
            symbol,
            files,
            selected: (0, 0),
            preview,
            highlight,
            preview_file: None,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
        };
        this.show_selected(window, cx);
        this
    }

    pub fn count(&self) -> usize {
        self.files.iter().map(|f| f.lines.len()).sum()
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus, cx);
    }

    /// Loads the selected reference's file into the preview and highlights it.
    fn show_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (fi, li) = self.selected;
        let Some(file) = self.files.get(fi) else {
            return;
        };
        let Some(line) = file.lines.get(li) else {
            return;
        };
        if self.preview_file != Some(fi) {
            let lang = crate::files::language_for(&file.path);
            let content = file.content.clone();
            let indent = crate::indent::detect_from(&content).unwrap_or(crate::indent::Indent {
                tab_size: 4,
                hard_tabs: false,
            });
            self.preview = cx.new(|cx| {
                let mut s = EditorState::new(window, cx)
                    .language(lang)
                    .soft_wrap(false)
                    .tab_size(TabSize {
                        tab_size: indent.tab_size,
                        hard_tabs: indent.hard_tabs,
                    });
                s.set_value(content, window, cx);
                s.set_readonly(true, cx);
                s
            });
            self.highlight = self.preview.update(cx, |s, cx| {
                s.create_range_decorations_collection(vec![], cx)
            });
            self.preview_file = Some(fi);
        }
        let color = wb(cx, "peekViewEditor.matchHighlightBackground");
        let range = line.range.clone();
        let pos = line.pos;
        self.highlight.set(
            vec![
                RangeDecoration::new(range)
                    .with_style(RangeDecorationStyle::Fill)
                    .with_color(color),
            ],
            cx,
        );
        self.preview
            .update(cx, |s, cx| s.set_cursor_position(pos, window, cx));
        cx.notify();
    }

    fn flat(&self) -> Vec<(usize, usize)> {
        self.files
            .iter()
            .enumerate()
            .filter(|(_, f)| f.open)
            .flat_map(|(fi, f)| (0..f.lines.len()).map(move |li| (fi, li)))
            .collect()
    }

    fn move_sel(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let flat = self.flat();
        if flat.is_empty() {
            return;
        }
        let cur = flat.iter().position(|x| *x == self.selected).unwrap_or(0) as isize;
        let n = flat.len() as isize;
        self.selected = flat[((cur + delta).rem_euclid(n)) as usize];
        self.show_selected(window, cx);
    }

    fn open_selected(&mut self, cx: &mut Context<Self>) {
        let (fi, li) = self.selected;
        if let Some(l) = self.files.get(fi).and_then(|f| f.lines.get(li)) {
            cx.emit(PeekEvent::Open(self.files[fi].path.clone(), l.pos));
        }
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev.keystroke.key.as_str() {
            "down" => self.move_sel(1, window, cx),
            "up" => self.move_sel(-1, window, cx),
            "enter" => self.open_selected(cx),
            "escape" => cx.emit(PeekEvent::Close),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn render_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = div()
            .id("peek-list")
            .flex()
            .flex_col()
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll);
        let file_fg = wb(cx, "peekViewResult.fileForeground");
        let line_fg = wb(cx, "peekViewResult.lineForeground");
        let desc = wb(cx, "descriptionForeground");
        let sel_bg = wb(cx, "peekViewResult.selectionBackground");
        let hover = wb(cx, "list.hoverBackground");
        let hl = HighlightStyle {
            background_color: Some(wb(cx, "peekViewResult.matchHighlightBackground")),
            ..Default::default()
        };
        for (fi, f) in self.files.iter().enumerate() {
            let name = f
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let dir = f
                .rel
                .rsplit_once('/')
                .map(|(d, _)| d.to_string())
                .unwrap_or_default();
            list = list.child(
                div()
                    .id(("peek-file", fi))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .h(px(22.))
                    .pl(px(4.))
                    .pr(px(8.))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .child(ui::codicon(
                        cx,
                        if f.open {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        },
                        file_fg,
                    ))
                    .child(ui::file_icon(cx, &f.path, file_fg))
                    .child(div().flex_none().text_color(file_fg).child(name))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(desc)
                            .child(dir),
                    )
                    .child(ui::badge(cx, f.lines.len()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.files[fi].open = !this.files[fi].open;
                        cx.notify();
                    })),
            );
            if !f.open {
                continue;
            }
            for (li, l) in f.lines.iter().enumerate() {
                let selected = self.selected == (fi, li);
                let hit = if l.hit.end <= l.text.len()
                    && l.text.is_char_boundary(l.hit.start)
                    && l.text.is_char_boundary(l.hit.end)
                {
                    vec![(l.hit.clone(), hl)]
                } else {
                    vec![]
                };
                list = list.child(
                    div()
                        .id(("peek-line", fi * 100_000 + li))
                        .flex()
                        .items_center()
                        .h(px(22.))
                        .pl(px(40.))
                        .pr(px(8.))
                        .cursor_pointer()
                        .text_color(line_fg)
                        .when(selected, |d| d.bg(sel_bg))
                        .when(!selected, |d| d.hover(move |s| s.bg(hover)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(StyledText::new(l.text.clone()).with_highlights(hit)),
                        )
                        .child(
                            div()
                                .flex_none()
                                .pl(px(8.))
                                .text_size(px(11.))
                                .text_color(desc)
                                .child(format!("{}", l.pos.line + 1)),
                        )
                        .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                            this.selected = (fi, li);
                            this.show_selected(window, cx);
                            if ev.click_count() >= 2 {
                                this.open_selected(cx);
                            }
                        })),
                );
            }
        }
        list
    }
}

impl Render for ReferencesPeek {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let border = wb(cx, "peekView.border");
        let title_bg = wb(cx, "peekViewTitle.background");
        let (fi, _) = self.selected;
        let file_label = self
            .files
            .get(fi)
            .map(|f| f.rel.clone())
            .unwrap_or_default();
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .h(px(26.))
            .px(px(10.))
            .bg(title_bg)
            .text_size(px(13.))
            .child(
                div()
                    .text_color(wb(cx, "peekViewTitleLabel.foreground"))
                    .child(file_label),
            )
            .child(
                div()
                    .flex_1()
                    .text_color(wb(cx, "peekViewTitleDescription.foreground"))
                    .child(format!("— {} · {} references", self.symbol, self.count())),
            )
            .child(
                div()
                    .id("peek-close")
                    .cursor_pointer()
                    .child(ui::codicon(cx, "close", wb(cx, "foreground")))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(PeekEvent::Close))),
            );
        div()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .border_t_2()
            .border_b_2()
            .border_color(border)
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .bg(wb(cx, "peekViewEditor.background"))
                            .child(
                                Editor::new(&self.preview)
                                    .h_full()
                                    .bordered(false)
                                    .appearance(false),
                            ),
                    )
                    .child(
                        div()
                            .w(relative(0.35))
                            .h_full()
                            .border_l_1()
                            .border_color(border)
                            .bg(wb(cx, "peekViewResult.background"))
                            .text_size(px(13.))
                            .child(self.render_list(cx)),
                    ),
            )
    }
}
