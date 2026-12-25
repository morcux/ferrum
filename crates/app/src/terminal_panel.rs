use std::path::PathBuf;

use gpui::prelude::FluentBuilder as _;
use gpui::*;

use crate::terminal::{Shell, TerminalEvent, TerminalView};
use crate::ui::{self, wb};

pub enum TerminalPanelEvent {
    Hide,
}

pub struct TerminalPanel {
    folders: Vec<PathBuf>,
    tabs: Vec<(Entity<TerminalView>, Subscription)>,
    active: usize,
    menu: bool,
    error: Option<String>,
}

impl EventEmitter<TerminalPanelEvent> for TerminalPanel {}

impl TerminalPanel {
    pub fn new(folders: Vec<PathBuf>) -> Self {
        Self {
            folders,
            tabs: Vec::new(),
            active: 0,
            menu: false,
            error: None,
        }
    }

    pub fn set_folders(&mut self, folders: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.folders = folders;
        cx.notify();
    }

    pub fn has_focus(&self, window: &Window, cx: &App) -> bool {
        self.tabs
            .iter()
            .any(|(t, _)| t.read(cx).focus_handle(cx).contains_focused(window, cx))
    }

    pub fn new_terminal(&mut self, cwd: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = false;
        let shell = match Shell::spawn(cwd.clone()) {
            Ok(s) => s,
            Err(e) => {
                self.error = Some(format!("Could not start a shell in {}: {e}", cwd.display()));
                cx.notify();
                return;
            }
        };
        let view = cx.new(|cx| TerminalView::new(shell, cx));
        let sub = cx.subscribe_in(
            &view,
            window,
            |this, view, ev: &TerminalEvent, window, cx| match ev {
                TerminalEvent::Exited => {
                    if let Some(ix) = this.tabs.iter().position(|(t, _)| t == view) {
                        this.close(ix, window, cx);
                    }
                }
                TerminalEvent::TitleChanged => cx.notify(),
            },
        );
        self.error = None;
        self.tabs.push((view, sub));
        self.activate(self.tabs.len() - 1, window, cx);
    }

    pub fn ensure_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.is_empty()
            && let Some(root) = self.folders.first().cloned()
        {
            self.new_terminal(root, window, cx);
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        if let Some((t, _)) = self.tabs.get(self.active) {
            let handle = t.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
    }

    pub fn send_to_active(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_terminal(window, cx);
        if let Some((t, _)) = self.tabs.get(self.active) {
            t.read(cx).send_text(text);
        }
    }

    fn activate(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix < self.tabs.len() {
            self.active = ix;
            self.focus(window, cx);
            cx.notify();
        }
    }

    pub fn kill_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ix = self.active;
        self.close(ix, window, cx);
    }

    pub fn kill_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        while !self.tabs.is_empty() {
            self.close(0, window, cx);
        }
    }

    fn close(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.tabs.len() {
            return;
        }
        let (view, _) = self.tabs.remove(ix);
        view.read(cx).shutdown();
        if self.active >= self.tabs.len() {
            self.active = self.tabs.len().saturating_sub(1);
        }
        if self.tabs.is_empty() {
            cx.emit(TerminalPanelEvent::Hide);
        } else {
            self.focus(window, cx);
        }
        cx.notify();
    }

    fn label(&self, view: &TerminalView) -> String {
        let folder = view
            .cwd
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        match &view.title {
            Some(t) if !t.is_empty() && self.folders.len() > 1 => format!("{folder}: {t}"),
            Some(t) if !t.is_empty() => t.clone(),
            _ => folder,
        }
    }

    fn icon_button(id: &'static str, icon: &'static str, cx: &App) -> Stateful<Div> {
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
            .child(ui::codicon_sized(cx, icon, 14., wb(cx, "foreground")))
    }
}

impl Render for TerminalPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fg = wb(cx, "panelTitle.activeForeground");
        let secondary = wb(cx, "panelTitle.inactiveForeground");
        let border = wb(cx, "panel.border");
        let active_border = wb(cx, "panelTitle.activeBorder");
        let mut tabs = div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(2.))
            .overflow_x_hidden();
        for (ix, (t, _)) in self.tabs.iter().enumerate() {
            let active = ix == self.active;
            let label = self.label(t.read(cx));
            tabs = tabs.child(
                div()
                    .id(("term-tab", ix))
                    .group("term-tab")
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(4.))
                    .h(px(28.))
                    .px(px(6.))
                    .max_w(px(220.))
                    .cursor_pointer()
                    .text_color(if active { fg } else { secondary })
                    .when(active, |d| d.border_b_1().border_color(active_border))
                    .child(ui::codicon_sized(
                        cx,
                        "terminal",
                        13.,
                        if active { fg } else { secondary },
                    ))
                    .child(div().min_w_0().truncate().child(label))
                    .child(
                        div()
                            .id(("term-close", ix))
                            .flex_none()
                            .when(!active, |d| {
                                d.invisible().group_hover("term-tab", |s| s.visible())
                            })
                            .child(ui::codicon_sized(cx, "close", 12., secondary))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.close(ix, window, cx);
                            })),
                    )
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.activate(ix, window, cx)),
                    ),
            );
        }
        let add = Self::icon_button("term-new", "add", cx).on_click(cx.listener(
            |this, _, window, cx| {
                if this.folders.len() > 1 {
                    this.menu = !this.menu;
                    cx.notify();
                } else if let Some(root) = this.folders.first().cloned() {
                    this.new_terminal(root, window, cx);
                }
            },
        ));
        let kill = Self::icon_button("term-kill", "trash", cx).on_click(cx.listener(
            |this, _, window, cx| {
                let ix = this.active;
                this.close(ix, window, cx);
            },
        ));
        let hide = Self::icon_button("term-hide", "chevron-down", cx)
            .on_click(cx.listener(|_, _, _, cx| cx.emit(TerminalPanelEvent::Hide)));
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(30.))
            .px(px(8.))
            .gap(px(4.))
            .text_size(px(12.))
            .border_t_1()
            .border_color(border)
            .child(tabs)
            .child(add)
            .child(kill)
            .child(hide);
        let menu = self.menu.then(|| {
            let hover = wb(cx, "list.hoverBackground");
            let mut list = div()
                .id("term-menu")
                .absolute()
                .top(px(30.))
                .right(px(60.))
                .flex()
                .flex_col()
                .min_w(px(220.))
                .p(px(4.))
                .rounded(px(5.))
                .border_1()
                .border_color(wb(cx, "menu.border"))
                .bg(wb(cx, "menu.background"))
                .text_size(px(12.))
                .child(
                    div()
                        .px(px(6.))
                        .py(px(2.))
                        .text_color(secondary)
                        .child("New terminal in"),
                );
            for (i, folder) in self.folders.iter().enumerate() {
                let name = folder
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let folder = folder.clone();
                list = list.child(
                    div()
                        .id(("term-folder", i))
                        .flex()
                        .gap(px(6.))
                        .px(px(6.))
                        .py(px(3.))
                        .rounded(px(3.))
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover))
                        .child(ui::codicon_sized(cx, "folder", 13., fg))
                        .child(name)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.new_terminal(folder.clone(), window, cx)
                        })),
                );
            }
            list.on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.menu = false;
                cx.notify();
            }))
        });
        let body = match self.tabs.get(self.active) {
            Some((t, _)) => div().flex_1().min_h_0().child(t.clone()).into_any_element(),
            None => div()
                .flex_1()
                .p(px(12.))
                .text_color(secondary)
                .child(self.error.clone().unwrap_or_default())
                .into_any_element(),
        };
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(wb(cx, "panel.background"))
            .child(header)
            .child(body)
            .children(menu)
    }
}
