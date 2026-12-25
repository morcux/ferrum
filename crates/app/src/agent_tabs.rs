//! Several Claude conversations at once, like the extension's tabs: each tab
//! is an [`AgentPanel`] with its own agent process, so one conversation can
//! keep working while you talk in another. The tab strip shows once there is
//! more than one; "+" opens a new tab when the current one is in use.

use std::path::PathBuf;

use gpui::prelude::FluentBuilder as _;
use gpui::*;

use crate::agent_panel::{AgentPanel, PanelEvent};
use crate::ui::{self, wb};

pub struct AgentTabs {
    cwd: PathBuf,
    dirs: Vec<PathBuf>,
    tabs: Vec<(Entity<AgentPanel>, Subscription)>,
    active: usize,
}

impl EventEmitter<PanelEvent> for AgentTabs {}

impl AgentTabs {
    pub fn new(cwd: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            cwd,
            dirs: Vec::new(),
            tabs: Vec::new(),
            active: 0,
        };
        this.add_tab(window, cx);
        this
    }

    fn add_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<AgentPanel> {
        let cwd = self.cwd.clone();
        let dirs = self.dirs.clone();
        let panel = cx.new(|cx| {
            let mut p = AgentPanel::new(cwd, window, cx);
            p.set_directories(dirs);
            p
        });
        let sub = cx.subscribe_in(
            &panel,
            window,
            |this, panel, ev: &PanelEvent, window, cx| match ev {
                PanelEvent::FilesChanged(paths) => cx.emit(PanelEvent::FilesChanged(paths.clone())),
                PanelEvent::NewConversation => this.new_conversation(window, cx),
                PanelEvent::OpenElsewhere(id, title) => {
                    let (id, title) = (id.clone(), title.clone());
                    // already open in a tab? switch to it
                    if let Some(ix) = this.tab_with(&id, cx) {
                        this.activate(ix, window, cx);
                    } else {
                        let p = this.add_tab(window, cx);
                        p.update(cx, |p, cx| p.resume(id, title, cx));
                        this.active = this.tabs.len() - 1;
                    }
                    let _ = panel;
                    cx.emit(PanelEvent::Changed);
                    cx.notify();
                }
                PanelEvent::Changed => {
                    cx.emit(PanelEvent::Changed);
                    cx.notify();
                }
            },
        );
        self.tabs.push((panel.clone(), sub));
        panel
    }

    fn active_panel(&self) -> &Entity<AgentPanel> {
        &self.tabs[self.active.min(self.tabs.len() - 1)].0
    }

    fn tab_with(&self, id: &str, cx: &App) -> Option<usize> {
        self.tabs
            .iter()
            .position(|(p, _)| p.read(cx).current_session().is_some_and(|(s, _)| s == id))
    }

    fn activate(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix < self.tabs.len() {
            self.active = ix;
            let p = self.tabs[ix].0.clone();
            p.update(cx, |p, cx| p.focus_input(window, cx));
            cx.defer(crate::session::save);
            cx.notify();
        }
    }

    /// "+" / `claude-vscode.newConversation`: reuse an empty tab, else open
    /// a new one (the old conversation keeps running in its tab).
    pub fn new_conversation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.tabs.iter().position(|(p, _)| p.read(cx).is_empty()) {
            self.activate(ix, window, cx);
            return;
        }
        self.add_tab(window, cx);
        self.activate(self.tabs.len() - 1, window, cx);
    }

    fn close_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.len() <= 1 || ix >= self.tabs.len() {
            return;
        }
        // dropping the panel ends its agent connection (and process)
        drop(self.tabs.remove(ix));
        if self.active >= ix && self.active > 0 {
            self.active -= 1;
        }
        self.activate(self.active, window, cx);
    }

    pub fn toggle_history(&mut self, cx: &mut Context<Self>) {
        let p = self.active_panel().clone();
        p.update(cx, |p, cx| p.toggle_history(cx));
    }

    pub fn focus_input(&self, window: &mut Window, cx: &mut App) {
        let p = self.active_panel().clone();
        p.update(cx, |p, cx| p.focus_input(window, cx));
    }

    pub fn insert_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let p = self.active_panel().clone();
        p.update(cx, |p, cx| p.insert_text(text, window, cx));
    }

    pub fn set_directories(&mut self, dirs: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.dirs = dirs.clone();
        for (p, _) in &self.tabs {
            p.update(cx, |p, _| p.set_directories(dirs.clone()));
        }
    }

    pub fn send_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let p = self.active_panel().clone();
        p.update(cx, |p, cx| p.send_text(text, window, cx));
    }

    /// The active tab's conversation (id, title).
    pub fn current_session(&self, cx: &App) -> Option<(String, Option<String>)> {
        self.active_panel().read(cx).current_session()
    }

    /// Every tab's conversation, for window session restore.
    pub fn sessions(&self, cx: &App) -> Vec<(String, Option<String>)> {
        self.tabs
            .iter()
            .filter_map(|(p, _)| p.read(cx).current_session())
            .collect()
    }

    /// Reopens saved tabs; `active` is the conversation that was in front.
    pub fn restore(
        &mut self,
        tabs: &[(String, Option<String>)],
        active: Option<&String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for (i, (id, title)) in tabs.iter().enumerate() {
            let panel = if i == 0 {
                self.tabs[0].0.clone()
            } else {
                self.add_tab(window, cx)
            };
            let (id, title) = (id.clone(), title.clone());
            panel.update(cx, |p, cx| p.resume(id, title, cx));
        }
        self.active = active
            .and_then(|a| tabs.iter().position(|(id, _)| id == a))
            .unwrap_or(0);
        cx.notify();
    }

    /// Shows conversation `id` (a clicked notification): its tab, else the
    /// current tab if empty, else a new tab.
    pub fn open_session(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.tab_with(&id, cx) {
            self.activate(ix, window, cx);
            return;
        }
        let empty = self.active_panel().read(cx).is_empty();
        if !empty {
            self.add_tab(window, cx);
            self.active = self.tabs.len() - 1;
        }
        let p = self.active_panel().clone();
        p.update(cx, |p, cx| {
            p.open_session(id, cx);
            p.focus_input(window, cx);
        });
        cx.notify();
    }

    fn render_strip(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let fg = wb(cx, "foreground");
        let secondary = wb(cx, "descriptionForeground");
        let hover = wb(cx, "list.hoverBackground");
        let active_bg = wb(cx, "tab.activeBackground");
        let border = wb(cx, "tab.activeBorderTop");
        let mut strip = div()
            .id("claude-tabs")
            .flex()
            .flex_none()
            .h(px(30.))
            .px(px(4.))
            .gap(px(2.))
            .items_end()
            .overflow_x_scroll()
            .border_b_1()
            .border_color(wb(cx, "editorGroupHeader.tabsBorder"));
        for (ix, (p, _)) in self.tabs.iter().enumerate() {
            let p = p.read(cx);
            let active = ix == self.active;
            let busy = p.is_busy();
            strip = strip.child(
                div()
                    .id(("claude-tab", ix))
                    .group("claude-tab")
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(4.))
                    .h(px(26.))
                    .max_w(px(180.))
                    .pl(px(8.))
                    .pr(px(4.))
                    .rounded_t(px(4.))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(if active { fg } else { secondary })
                    .when(active, |d| {
                        d.bg(active_bg).border_t_1().border_color(border)
                    })
                    .when(!active, |d| d.hover(move |s| s.bg(hover)))
                    // working tabs get Claude's orange dot
                    .when(busy, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .size(px(6.))
                                .rounded_full()
                                .bg(rgb(0xd97757)),
                        )
                    })
                    .child(div().min_w_0().truncate().child(p.tab_title()))
                    .child(
                        div()
                            .id(("claude-tab-close", ix))
                            .flex_none()
                            .rounded(px(3.))
                            .when(!active, |d| {
                                d.invisible().group_hover("claude-tab", |s| s.visible())
                            })
                            .hover(move |s| s.bg(hover))
                            .child(ui::codicon_sized(cx, "close", 12., secondary))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.close_tab(ix, window, cx);
                            })),
                    )
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.activate(ix, window, cx)),
                    ),
            );
        }
        strip
    }
}

impl Render for AgentTabs {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .when(self.tabs.len() > 1, |d| d.child(self.render_strip(cx)))
            .child(div().flex_1().min_h_0().child(self.active_panel().clone()))
    }
}
