//! VS Code's Search view (⇧⌘F): query with Match Case / Whole Word / Regex
//! toggles, a Replace box (⇧⌘H), "files to include / exclude", results
//! grouped by file. Searching runs in the background on typing (debounced)
//! and is cancelled by newer queries; replacing is done by the workspace so
//! open editors change through their buffers (undoable).

use std::collections::HashSet;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::Sizable as _;
use gpui_component::input::{Input, InputEvent, InputState};
use regex::Regex;

use crate::search_engine::{self as engine, FileMatches, Generation, Query};
use crate::ui::{self, wb};

pub enum SearchEvent {
    /// Show a match: file, cursor position, match range.
    Open(PathBuf, lsp::lsp_types::Position, Range<usize>),
    /// Replace every match in these files.
    Replace {
        files: Vec<PathBuf>,
        re: Regex,
        replacement: String,
        regex: bool,
    },
    /// Replace one match (`range` in `path`, expected to read `found`).
    ReplaceOne {
        path: PathBuf,
        range: Range<usize>,
        found: String,
        with: String,
    },
}

#[derive(Clone, Copy)]
enum Row {
    File(usize),
    Match(usize, usize),
}

/// Open buffers (path, text), searched instead of the files on disk.
pub type Buffers = Rc<dyn Fn(&App) -> Vec<(PathBuf, String)>>;

pub struct SearchView {
    root: PathBuf,
    query: Entity<InputState>,
    replace: Entity<InputState>,
    include: Entity<InputState>,
    exclude: Entity<InputState>,
    match_case: bool,
    whole_word: bool,
    regex: bool,
    show_replace: bool,
    show_details: bool,
    files: Vec<FileMatches>,
    total: usize,
    limit_hit: bool,
    error: Option<String>,
    searching: bool,
    /// the regex of the shown results (for replacing)
    last_re: Option<Regex>,
    collapsed: HashSet<usize>,
    rows: Vec<Row>,
    selected: Option<(usize, usize)>,
    generation: Generation,
    debounce: Option<Task<()>>,
    default_excludes: String,
    buffers: Buffers,
    scroll: UniformListScrollHandle,
    _subs: Vec<Subscription>,
}

impl EventEmitter<SearchEvent> for SearchView {}

impl SearchView {
    pub fn new(
        root: PathBuf,
        settings: &serde_json::Value,
        buffers: Buffers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        let replace = cx.new(|cx| InputState::new(window, cx).placeholder("Replace"));
        let include =
            cx.new(|cx| InputState::new(window, cx).placeholder("e.g. *.ts, src/**/include"));
        let exclude =
            cx.new(|cx| InputState::new(window, cx).placeholder("e.g. *.ts, src/**/exclude"));
        let mut subs = Vec::new();
        for input in [&query, &include, &exclude] {
            subs.push(
                cx.subscribe_in(input, window, |this, _, ev: &InputEvent, _, cx| match ev {
                    InputEvent::Change => this.schedule(Duration::from_millis(300), cx),
                    InputEvent::PressEnter { .. } => this.schedule(Duration::ZERO, cx),
                    _ => {}
                }),
            );
        }
        subs.push(cx.subscribe_in(
            &replace,
            window,
            |this, _, ev: &InputEvent, _, cx| match ev {
                InputEvent::Change => cx.notify(), // replace preview
                InputEvent::PressEnter {
                    secondary: true, ..
                } => this.replace_all(cx),
                _ => {}
            },
        ));
        Self {
            root,
            query,
            replace,
            include,
            exclude,
            match_case: false,
            whole_word: false,
            regex: false,
            show_replace: false,
            show_details: false,
            files: Vec::new(),
            total: 0,
            limit_hit: false,
            error: None,
            searching: false,
            last_re: None,
            collapsed: HashSet::new(),
            rows: Vec::new(),
            selected: None,
            generation: Generation::default(),
            debounce: None,
            default_excludes: engine::settings_excludes(settings),
            buffers,
            scroll: UniformListScrollHandle::new(),
            _subs: subs,
        }
    }

    /// Focuses the search box; `seed` (the editor's selection) becomes the
    /// query like in VS Code.
    pub fn focus(
        &mut self,
        seed: Option<String>,
        show_replace: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if show_replace {
            self.show_replace = true;
        }
        if let Some(seed) = seed.filter(|s| !s.is_empty() && !s.contains('\n')) {
            let seed = if self.regex {
                regex::escape(&seed)
            } else {
                seed
            };
            self.query.update(cx, |s, cx| s.set_value(seed, window, cx));
            self.schedule(Duration::ZERO, cx);
        }
        let target = if show_replace {
            &self.replace
        } else {
            &self.query
        };
        target.update(cx, |s, cx| {
            s.focus(window, cx);
            s.select_all(window, cx);
        });
        cx.notify();
    }

    fn current_query(&self, cx: &App) -> Query {
        Query {
            pattern: self.query.read(cx).value().to_string(),
            regex: self.regex,
            match_case: self.match_case,
            whole_word: self.whole_word,
            include: self.include.read(cx).value().to_string(),
            exclude: self.exclude.read(cx).value().to_string(),
        }
    }

    fn schedule(&mut self, delay: Duration, cx: &mut Context<Self>) {
        self.debounce = Some(cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let _ = this.update(cx, |this, cx| this.run(cx));
        }));
    }

    /// Re-runs the current query (after replacing, or the refresh button).
    pub fn rerun(&mut self, cx: &mut Context<Self>) {
        // deferred: callers may be inside an update of the workspace, which
        // the search reads (open buffers)
        self.schedule(Duration::ZERO, cx);
    }

    fn run(&mut self, cx: &mut Context<Self>) {
        let gen_id = self.generation.fetch_add(1, Ordering::Relaxed) + 1;
        let q = self.current_query(cx);
        if q.pattern.is_empty() {
            self.set_results(Vec::new(), 0, false, None);
            self.searching = false;
            cx.notify();
            return;
        }
        let re = match engine::build_regex(&q) {
            Ok(re) => re,
            Err(e) => {
                self.error = Some(e);
                self.searching = false;
                cx.notify();
                return;
            }
        };
        self.error = None;
        self.searching = true;
        cx.notify();
        let root = self.root.clone();
        let excludes = self.default_excludes.clone();
        let buffers = (self.buffers)(cx);
        let generation = self.generation.clone();
        let re2 = re.clone();
        cx.spawn(async move |this, cx| {
            let results = cx
                .background_executor()
                .spawn(async move {
                    engine::search(&root, &q, &re2, &excludes, &buffers, &generation, gen_id)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.generation.load(Ordering::Relaxed) != gen_id {
                    return; // a newer search is running
                }
                this.searching = false;
                this.last_re = Some(re);
                this.set_results(results.files, results.total, results.limit_hit, None);
                cx.notify();
            });
        })
        .detach();
    }

    fn set_results(
        &mut self,
        files: Vec<FileMatches>,
        total: usize,
        limit_hit: bool,
        error: Option<String>,
    ) {
        self.files = files;
        self.total = total;
        self.limit_hit = limit_hit;
        self.error = error;
        self.collapsed.clear();
        self.selected = None;
        self.rebuild();
    }

    fn rebuild(&mut self) {
        self.rows.clear();
        for (fi, f) in self.files.iter().enumerate() {
            self.rows.push(Row::File(fi));
            if !self.collapsed.contains(&fi) {
                self.rows
                    .extend((0..f.matches.len()).map(|mi| Row::Match(fi, mi)));
            }
        }
    }

    fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.generation.fetch_add(1, Ordering::Relaxed);
        self.query.update(cx, |s, cx| s.set_value("", window, cx));
        self.replace.update(cx, |s, cx| s.set_value("", window, cx));
        self.set_results(Vec::new(), 0, false, None);
        self.searching = false;
        cx.notify();
    }

    fn replacement(&self, cx: &App) -> String {
        self.replace.read(cx).value().to_string()
    }

    fn replace_all(&mut self, cx: &mut Context<Self>) {
        let files = self.files.iter().map(|f| f.path.clone()).collect();
        self.replace_files(files, cx);
    }

    fn replace_files(&mut self, files: Vec<PathBuf>, cx: &mut Context<Self>) {
        let Some(re) = self.last_re.clone() else {
            return;
        };
        if files.is_empty() {
            return;
        }
        let replacement = self.replacement(cx);
        cx.emit(SearchEvent::Replace {
            files,
            re,
            replacement,
            regex: self.regex,
        });
    }

    fn replace_one(&mut self, fi: usize, mi: usize, cx: &mut Context<Self>) {
        let (Some(re), Some(f)) = (self.last_re.clone(), self.files.get(fi)) else {
            return;
        };
        let Some(m) = f.matches.get(mi) else { return };
        let found = m.preview.get(m.hit.clone()).unwrap_or_default().to_string();
        let with = engine::replace_all(&found, &re, &self.replacement(cx), self.regex);
        cx.emit(SearchEvent::ReplaceOne {
            path: f.path.clone(),
            range: m.range.clone(),
            found,
            with,
        });
    }

    fn open(&mut self, fi: usize, mi: usize, cx: &mut Context<Self>) {
        let Some(f) = self.files.get(fi) else { return };
        let Some(m) = f.matches.get(mi) else { return };
        self.selected = Some((fi, mi));
        let pos = lsp::lsp_types::Position {
            line: m.line,
            character: m.character,
        };
        cx.emit(SearchEvent::Open(f.path.clone(), pos, m.range.clone()));
        cx.notify();
    }

    // ---------- rendering ----------

    fn toggle(
        id: &'static str,
        icon: &'static str,
        on: bool,
        cx: &mut Context<Self>,
        f: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let fg = if on {
            wb(cx, "inputOption.activeForeground")
        } else {
            wb(cx, "input.foreground")
        };
        let hover = wb(cx, "inputOption.hoverBackground");
        div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(20.))
            .rounded(px(3.))
            .border_1()
            .cursor_pointer()
            .when(on, |d| {
                d.bg(wb(cx, "inputOption.activeBackground"))
                    .border_color(wb(cx, "inputOption.activeBorder"))
            })
            .when(!on, |d| {
                d.border_color(transparent_black())
                    .hover(move |s| s.bg(hover))
            })
            .child(ui::codicon(cx, icon, fg))
            .on_click(cx.listener(move |this, _, _, cx| {
                f(this, cx);
                cx.notify();
            }))
    }

    fn icon_button(id: impl Into<ElementId>, icon: &'static str, cx: &App) -> Stateful<Div> {
        let hover = wb(cx, "toolbar.hoverBackground");
        div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(22.))
            .rounded(px(4.))
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .child(ui::codicon(cx, icon, wb(cx, "icon.foreground")))
    }

    fn input_box(input: &Entity<InputState>, cx: &App) -> Div {
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .h(px(26.))
            .pl(px(2.))
            .pr(px(2.))
            .gap(px(2.))
            .rounded(px(2.))
            .border_1()
            .border_color(wb(cx, "input.border"))
            .bg(wb(cx, "input.background"))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(input).appearance(false).small()),
            )
    }

    fn render_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let hover = wb(cx, "list.hoverBackground");
        let desc = wb(cx, "descriptionForeground");
        match self.rows[ix] {
            Row::File(fi) => {
                let f = &self.files[fi];
                let open = !self.collapsed.contains(&fi);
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
                let path = f.path.clone();
                div()
                    .id(("search-file", ix))
                    .group("search-row")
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
                        if open {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        },
                        wb(cx, "sideBar.foreground"),
                    ))
                    .child(ui::file_icon(cx, &f.path, wb(cx, "sideBar.foreground")))
                    .child(div().flex_none().child(name))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(desc)
                            .child(dir),
                    )
                    .when(self.show_replace, |d| {
                        d.child(
                            div()
                                .invisible()
                                .group_hover("search-row", |s| s.visible())
                                .child(
                                    Self::icon_button(("replace-file", ix), "replace-all", cx)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.replace_files(vec![path.clone()], cx);
                                        })),
                                ),
                        )
                    })
                    .child(ui::badge(cx, f.matches.len()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.collapsed.remove(&fi) {
                            this.collapsed.insert(fi);
                        }
                        this.rebuild();
                        cx.notify();
                    }))
                    .into_any_element()
            }
            Row::Match(fi, mi) => {
                let m = &self.files[fi].matches[mi];
                let selected = self.selected == Some((fi, mi));
                let replacement = self.replacement(cx);
                let valid = m.hit.end <= m.preview.len()
                    && m.preview.is_char_boundary(m.hit.start)
                    && m.preview.is_char_boundary(m.hit.end);
                let (text, highlights) = if !valid {
                    (m.preview.clone(), vec![])
                } else if self.show_replace && self.last_re.is_some() {
                    // VS Code's replace preview: old text struck out, new text after it
                    let found = &m.preview[m.hit.clone()];
                    let new = self
                        .last_re
                        .as_ref()
                        .map(|re| engine::replace_all(found, re, &replacement, self.regex))
                        .unwrap_or_default();
                    let text = format!(
                        "{}{found}{new}{}",
                        &m.preview[..m.hit.start],
                        &m.preview[m.hit.end..]
                    );
                    let old_r = m.hit.clone();
                    let new_r = m.hit.end..m.hit.end + new.len();
                    let old_style = HighlightStyle {
                        background_color: Some(wb(cx, "diffEditor.removedTextBackground")),
                        strikethrough: Some(StrikethroughStyle {
                            thickness: px(1.),
                            color: None,
                        }),
                        ..Default::default()
                    };
                    let new_style = HighlightStyle {
                        background_color: Some(wb(cx, "diffEditor.insertedTextBackground")),
                        ..Default::default()
                    };
                    let mut h = vec![(old_r, old_style)];
                    if !new.is_empty() {
                        h.push((new_r, new_style));
                    }
                    (text, h)
                } else {
                    let style = HighlightStyle {
                        background_color: Some(wb(cx, "editor.findMatchHighlightBackground")),
                        ..Default::default()
                    };
                    (m.preview.clone(), vec![(m.hit.clone(), style)])
                };
                let sel_bg = wb(cx, "list.activeSelectionBackground");
                div()
                    .id(("search-match", ix))
                    .group("search-row")
                    .flex()
                    .items_center()
                    .h(px(22.))
                    .pl(px(28.))
                    .pr(px(8.))
                    .cursor_pointer()
                    .when(selected, |d| d.bg(sel_bg))
                    .when(!selected, |d| d.hover(move |s| s.bg(hover)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(StyledText::new(text).with_highlights(highlights)),
                    )
                    .when(self.show_replace, |d| {
                        d.child(
                            div()
                                .invisible()
                                .group_hover("search-row", |s| s.visible())
                                .child(
                                    Self::icon_button(("replace-one", ix), "replace", cx).on_click(
                                        cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.replace_one(fi, mi, cx);
                                        }),
                                    ),
                                ),
                        )
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.open(fi, mi, cx)))
                    .into_any_element()
            }
        }
    }
}

impl Render for SearchView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let desc = wb(cx, "search.resultsInfoForeground");
        let title = div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(35.))
            .pl(px(20.))
            .pr(px(8.))
            .gap(px(2.))
            .child(
                div()
                    .flex_1()
                    .text_size(px(11.))
                    .text_color(wb(cx, "sideBarTitle.foreground"))
                    .child("SEARCH"),
            )
            .child(
                Self::icon_button("search-refresh", "refresh", cx)
                    .on_click(cx.listener(|this, _, _, cx| this.rerun(cx))),
            )
            .child(
                Self::icon_button("search-clear", "clear-all", cx)
                    .on_click(cx.listener(|this, _, window, cx| this.clear(window, cx))),
            )
            .child(
                Self::icon_button("search-collapse", "collapse-all", cx).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.collapsed = (0..this.files.len()).collect();
                        this.rebuild();
                        cx.notify();
                    },
                )),
            );

        let search_row = Self::input_box(&self.query, cx)
            .child(Self::toggle(
                "opt-case",
                "case-sensitive",
                self.match_case,
                cx,
                |this, cx| {
                    this.match_case = !this.match_case;
                    this.schedule(Duration::ZERO, cx);
                },
            ))
            .child(Self::toggle(
                "opt-word",
                "whole-word",
                self.whole_word,
                cx,
                |this, cx| {
                    this.whole_word = !this.whole_word;
                    this.schedule(Duration::ZERO, cx);
                },
            ))
            .child(Self::toggle(
                "opt-regex",
                "regex",
                self.regex,
                cx,
                |this, cx| {
                    this.regex = !this.regex;
                    this.schedule(Duration::ZERO, cx);
                },
            ));
        let can_replace = !self.files.is_empty();
        let replace_row = div()
            .flex()
            .items_center()
            .gap(px(2.))
            .child(Self::input_box(&self.replace, cx))
            .child(
                Self::icon_button("replace-all", "replace-all", cx)
                    .when(!can_replace, |d| d.opacity(0.4))
                    .on_click(cx.listener(|this, _, _, cx| this.replace_all(cx))),
            );
        let fields = div()
            .flex()
            .gap(px(2.))
            .pl(px(2.))
            .pr(px(10.))
            .child(
                // the arrow on the left shows/hides Replace, like VS Code
                div()
                    .id("toggle-replace")
                    .flex()
                    .flex_none()
                    .justify_center()
                    .w(px(16.))
                    .pt(px(4.))
                    .cursor_pointer()
                    .child(ui::codicon(
                        cx,
                        if self.show_replace {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        },
                        wb(cx, "icon.foreground"),
                    ))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_replace = !this.show_replace;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(search_row)
                    .when(self.show_replace, |d| d.child(replace_row))
                    .child(div().flex().justify_end().child(
                        Self::icon_button("toggle-details", "ellipsis", cx).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.show_details = !this.show_details;
                                cx.notify();
                            },
                        )),
                    ))
                    .when(self.show_details, |d| {
                        d.child(
                            div()
                                .text_size(px(11.))
                                .text_color(desc)
                                .child("files to include"),
                        )
                        .child(Self::input_box(&self.include, cx))
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(desc)
                                .child("files to exclude"),
                        )
                        .child(Self::input_box(&self.exclude, cx))
                    }),
            );

        let info = if let Some(e) = &self.error {
            Some(div().text_color(wb(cx, "errorForeground")).child(e.clone()))
        } else if self.searching {
            Some(div().text_color(desc).child("Searching…"))
        } else if !self.query.read(cx).value().is_empty() {
            let files = self.files.len();
            let text = if self.total == 0 {
                "No results found. Review your settings for configured exclusions and check your gitignore files.".to_string()
            } else {
                let r = if self.total == 1 { "result" } else { "results" };
                let f = if files == 1 { "file" } else { "files" };
                let more = if self.limit_hit {
                    " (limit reached, narrow the search)"
                } else {
                    ""
                };
                format!("{} {r} in {files} {f}{more}", self.total)
            };
            Some(div().text_color(desc).child(text))
        } else {
            None
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .text_size(px(13.))
            .child(title)
            .child(fields)
            .children(info.map(|i| i.px(px(20.)).py(px(4.)).text_size(px(12.))))
            .child(
                uniform_list(
                    "search-results",
                    self.rows.len(),
                    cx.processor(|this, range: Range<usize>, _window, cx| {
                        range.map(|ix| this.render_row(ix, cx)).collect::<Vec<_>>()
                    }),
                )
                .flex_1()
                .track_scroll(&self.scroll),
            )
    }
}
