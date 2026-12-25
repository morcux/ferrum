//! Time per project (see `time_stats`): a bar for each, over a chosen period.

use std::path::{Path, PathBuf};

use gpui::prelude::FluentBuilder as _;
use gpui::*;

use crate::time_stats::{Log, Period, format_secs, today};
use crate::ui::{self, wb};

pub struct TimeView {
    /// The project of this window.
    root: PathBuf,
    log: Log,
    period: Period,
    focus: FocusHandle,
}

impl TimeView {
    pub fn new(root: PathBuf, log: Log, cx: &mut Context<Self>) -> Self {
        Self {
            root,
            log,
            period: Period::Week,
            focus: cx.focus_handle(),
        }
    }

    pub fn set_log(&mut self, log: Log, cx: &mut Context<Self>) {
        self.log = log;
        cx.notify();
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    fn render_periods(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let fg = wb(cx, "foreground");
        let secondary = wb(cx, "descriptionForeground");
        let on_bg = wb(cx, "list.activeSelectionBackground");
        let on_fg = wb(cx, "list.activeSelectionForeground");
        div()
            .flex()
            .flex_none()
            .gap(px(2.))
            .p(px(1.))
            .rounded(px(5.))
            .bg(wb(cx, "input.background"))
            .text_size(px(12.))
            .children(Period::EVERY.map(|period| {
                let on = self.period == period;
                div()
                    .id(period.label())
                    .flex()
                    .items_center()
                    .h(px(20.))
                    .px(px(8.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_color(if on { on_fg } else { secondary })
                    .when(on, |d| d.bg(on_bg))
                    .when(!on, |d| d.hover(move |s| s.text_color(fg)))
                    .child(period.label())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.period = period;
                        cx.notify();
                    }))
            }))
    }

    fn render_project(&self, root: &Path, secs: u64, max: u64, cx: &App) -> impl IntoElement {
        let current = root == self.root;
        let name = root.file_name().map_or_else(
            || root.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        let folder = root.parent().map(home_relative).unwrap_or_default();
        div()
            .flex()
            .flex_col()
            .gap(px(5.))
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_none()
                            .max_w(relative(0.6))
                            .truncate()
                            .when(current, |d| d.font_weight(FontWeight::SEMIBOLD))
                            .child(name),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.))
                            .text_color(wb(cx, "descriptionForeground"))
                            .child(folder),
                    )
                    .child(div().flex_none().child(format_secs(secs))),
            )
            .child(
                div()
                    .h(px(6.))
                    .min_w(px(3.))
                    .w(relative(secs as f32 / max.max(1) as f32))
                    .rounded_r(px(3.))
                    .bg(wb(cx, "button.background")),
            )
    }
}

fn home_relative(path: &Path) -> String {
    std::env::var_os("HOME")
        .and_then(|home| path.strip_prefix(home).ok())
        .map_or_else(
            || path.display().to_string(),
            |rest| Path::new("~").join(rest).display().to_string(),
        )
}

impl Render for TimeView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let secondary = wb(cx, "descriptionForeground");
        let projects = self.log.projects(self.period, today());
        let total: u64 = projects.iter().map(|(_, secs)| secs).sum();
        let max = projects.first().map_or(0, |(_, secs)| *secs);
        div()
            .id("time-view")
            .track_focus(&self.focus)
            .size_full()
            .overflow_y_scroll()
            .bg(wb(cx, "editor.background"))
            .text_color(wb(cx, "foreground"))
            .text_size(px(13.))
            .child(
                div()
                    .max_w(px(720.))
                    .w_full()
                    .mx_auto()
                    .p(px(24.))
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(px(12.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(ui::codicon_sized(cx, "watch", 18., secondary))
                                    .child(
                                        div()
                                            .text_size(px(20.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(if total == 0 {
                                                "0m".into()
                                            } else {
                                                format_secs(total)
                                            }),
                                    )
                                    .child(div().text_color(secondary).child("on all projects")),
                            )
                            .child(self.render_periods(cx)),
                    )
                    .children(
                        projects
                            .iter()
                            .map(|(root, secs)| self.render_project(root, *secs, max, cx)),
                    )
                    .when(projects.is_empty(), |d| {
                        d.child(div().text_color(secondary).child("Nothing counted yet."))
                    })
                    .child(div().text_size(px(11.)).text_color(secondary).child(
                        "Counts while a project's window is in front and in use; \
                         pauses after 5 minutes without input.",
                    )),
            )
    }
}

#[cfg(test)]
mod tests {
    /// Draws the view without a window, with the log in `~/.config/ferrum`:
    /// `HOME=/tmp/h SHOTS=/tmp/shots cargo test -p app time_screenshot -- --ignored`
    #[test]
    #[ignore]
    #[cfg(target_os = "macos")]
    fn time_screenshot() {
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
        for (name, width) in [("wide", 900.), ("narrow", 340.)] {
            let window = cx
                .open_window(size(px(width), px(480.)), |window, cx| {
                    let root = std::env::home_dir().unwrap().join("code/ferrum");
                    let v = cx.new(|cx| super::TimeView::new(root, super::Log::load(), cx));
                    cx.new(|cx| gpui_component::Root::new(v, window, cx))
                })
                .unwrap();
            cx.run_until_parked();
            let _ = cx.update_window(window.into(), |_, window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
            let shot = cx.capture_screenshot(window.into()).unwrap();
            shot.save(out.join(format!("time-{name}.png"))).unwrap();
        }
    }
}
