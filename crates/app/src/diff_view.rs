//! VS Code's diff editor for a changed file: HEAD vs working tree (or the
//! unsaved buffer), side by side or inline, unchanged regions folded.
//! Removed lines red, added lines green.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::diff::{
    Diff, DiffChangeIndicator, DiffFile, DiffHunkSeparator, DiffMode, DiffState,
};

use crate::ui::{self, wb};

pub enum DiffViewEvent {
    OpenFile(PathBuf),
    /// The user switched layouts; `true` = inline. Remembered for later diffs.
    ModeChanged(bool),
}

pub struct DiffView {
    pub path: PathBuf,
    repo: Rc<git::Repo>,
    state: Entity<DiffState>,
    mode: DiffMode,
    error: Option<String>,
    /// The patch last shown; a reload with the same patch does nothing, so
    /// git status refreshes don't disturb the view.
    patch: Option<String>,
    focus: FocusHandle,
}

impl EventEmitter<DiffViewEvent> for DiffView {}

impl DiffView {
    pub fn new(
        repo: Rc<git::Repo>,
        path: PathBuf,
        current: Option<String>,
        inline: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        // VS Code default: diffEditor.renderSideBySide = true
        let mode = if inline {
            DiffMode::Unified
        } else {
            DiffMode::Split
        };
        let state = cx.new(|cx| DiffState::new(Vec::<DiffFile>::new(), cx).with_mode(mode));
        let mut this = Self {
            path,
            repo,
            state,
            mode,
            error: None,
            patch: None,
            focus: cx.focus_handle(),
        };
        this.reload(current, cx);
        this
    }

    /// Re-diff (after saves / agent edits). `current` = unsaved buffer, if open.
    pub fn reload(&mut self, current: Option<String>, cx: &mut Context<Self>) {
        let Ok(rel) = self
            .path
            .strip_prefix(self.repo.root())
            .map(Path::to_path_buf)
        else {
            return;
        };
        let text =
            current.unwrap_or_else(|| std::fs::read_to_string(&self.path).unwrap_or_default());
        // Full-file context; the view folds unchanged runs itself.
        let patch = match self.repo.patch_for_buffer(&rel, &text, 1_000_000) {
            Ok(p) => p,
            Err(e) => {
                self.patch = None;
                self.error = Some(e.to_string());
                cx.notify();
                return;
            }
        };
        if self.patch.as_ref() == Some(&patch) {
            return;
        }
        let first = self.patch.is_none();
        match DiffFile::parse(&patch) {
            Ok(files) => {
                let lang = crate::files::language_for(&self.path);
                let files: Vec<DiffFile> = files
                    .into_iter()
                    .map(|f| f.with_language(lang.clone()))
                    .collect();
                self.error = files.is_empty().then(|| "No changes".to_string());
                self.state.update(cx, |s, cx| {
                    if first {
                        s.set_files(files, cx)
                    } else {
                        // keep the scroll position across edits
                        s.update_files(files, cx)
                    }
                });
                self.patch = Some(patch);
            }
            Err(e) => {
                self.patch = None;
                self.error = Some(e.message().to_string());
            }
        }
        cx.notify();
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus, cx);
    }

    fn set_mode(&mut self, mode: DiffMode, cx: &mut Context<Self>) {
        if self.mode == mode {
            return;
        }
        self.mode = mode;
        self.state.update(cx, |s, cx| s.set_mode(mode, cx));
        cx.emit(DiffViewEvent::ModeChanged(mode == DiffMode::Unified));
        cx.notify();
    }

    /// Diff Editor: Toggle Inline View.
    pub fn toggle_inline(&mut self, cx: &mut Context<Self>) {
        let mode = match self.mode {
            DiffMode::Split => DiffMode::Unified,
            _ => DiffMode::Split,
        };
        self.set_mode(mode, cx);
    }

    fn title(&self) -> String {
        let name = self
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        format!("{name} (Working Tree)")
    }
}

impl Render for DiffView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fg = wb(cx, "foreground");
        let desc = wb(cx, "descriptionForeground");
        let hover = wb(cx, "toolbar.hoverBackground");
        let split = self.mode == DiffMode::Split;
        let action = |id: &'static str,
                      icon: &'static str,
                      tip: &'static str,
                      active: bool,
                      cx: &mut Context<Self>| {
            div()
                .id(id)
                .flex()
                .items_center()
                .justify_center()
                .size(px(22.))
                .rounded(px(4.))
                .cursor_pointer()
                .when(active, |d| d.bg(hover))
                .hover(move |s| s.bg(hover))
                .tooltip(move |window, cx| {
                    gpui_component::tooltip::Tooltip::new(tip).build(window, cx)
                })
                .child(ui::codicon(cx, icon, fg))
        };
        let rel = self
            .path
            .strip_prefix(self.repo.root())
            .unwrap_or(&self.path)
            .display()
            .to_string();
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .h(px(35.))
            .px(px(10.))
            .border_b_1()
            .border_color(wb(cx, "editorGroup.border"))
            .text_size(px(13.))
            .child(ui::file_icon(cx, &self.path, fg))
            .child(div().flex_none().text_color(fg).child(self.title()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(desc)
                    .child(format!("{} · {}", self.repo.name(), rel)),
            )
            .child(
                action("diff-split", "split-horizontal", "Side by Side", split, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.set_mode(DiffMode::Split, cx))),
            )
            .child(
                action("diff-inline", "diff-single", "Inline", !split, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.set_mode(DiffMode::Unified, cx))),
            )
            .child(
                action("diff-open", "go-to-file", "Open File", false, cx).on_click(cx.listener(
                    |this, _, _, cx| {
                        cx.emit(DiffViewEvent::OpenFile(this.path.clone()));
                    },
                )),
            );

        let body = match &self.error {
            Some(e) => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(desc)
                .child(e.clone())
                .into_any_element(),
            None => Diff::new(&self.state)
                .header_visible(false)
                .hunk_separator(DiffHunkSeparator::Simple)
                .change_indicator(DiffChangeIndicator::Signs)
                .soft_wrap(false)
                .size_full()
                .into_any_element(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .bg(wb(cx, "editor.background"))
            .child(header)
            .child(div().flex_1().min_h_0().child(body))
    }
}

#[cfg(test)]
mod tests {
    use gpui_component::diff::DiffFile;

    #[test]
    fn git_patch_parses_with_empty_lines() {
        let dir = tempfile::tempdir().unwrap();
        let run = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(dir.path())
                .output()
                .unwrap();
        };
        run(&["init", "-q"]);
        std::fs::write(dir.path().join("a.py"), "a = 1\n\nb = 2\n\nc = 3\n").unwrap();
        run(&["add", "."]);
        run(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "init",
        ]);
        let repo = git::Repo::discover(dir.path()).unwrap().unwrap();
        let patch = repo
            .patch_for_buffer("a.py", "a = 1\n\nb = 20\n\nc = 3\nd = 4\n", 1_000_000)
            .unwrap();
        let files = DiffFile::parse(&patch).expect("parses");
        assert_eq!(files.len(), 1);
        assert_eq!((files[0].additions(), files[0].deletions()), (2, 1));
        // context includes the blank lines
        assert!(patch.contains("\n \n"), "{patch}");
    }

    /// A full-context patch where every line changed; `last` replaces the
    /// final new line.
    fn patch(last: &str) -> String {
        let n = 300;
        let mut p = format!(
            "diff --git a/long.txt b/long.txt\n--- a/long.txt\n+++ b/long.txt\n@@ -1,{n} +1,{n} @@\n"
        );
        for i in 0..n {
            p.push_str(&format!("-old {i}\n"));
        }
        for i in 0..n {
            if i == n - 1 {
                p.push_str(&format!("+{last}\n"));
            } else {
                p.push_str(&format!("+new {i}\n"));
            }
        }
        p
    }

    struct Host {
        state: gpui::Entity<gpui_component::diff::DiffState>,
    }

    impl gpui::Render for Host {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            use gpui::{ParentElement as _, Styled as _};
            gpui::div()
                .w(gpui::px(400.))
                .h(gpui::px(200.))
                .child(gpui_component::diff::Diff::new(&self.state).size_full())
        }
    }

    #[gpui::test]
    fn an_edit_keeps_the_scroll_position(cx: &mut gpui::TestAppContext) {
        use gpui::AppContext as _;
        use gpui_component::diff::{DiffLinePosition, DiffSide, DiffState};
        cx.update(gpui_component::init);
        let files = DiffFile::parse(&patch("new 299")).unwrap();
        let state = cx.new(|cx| DiffState::new(files, cx));
        let (_, cx) = cx.add_window_view({
            let state = state.clone();
            move |_, _| Host { state }
        });
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                _ = window.draw(cx);
            });
        };
        for _ in 0..3 {
            draw(cx);
        }
        let line = DiffLinePosition::new("long.txt", DiffSide::Modified, 150);
        state.update(cx, |s, cx| s.scroll_to_line(line, cx));
        draw(cx);
        let top = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| state.read(cx).scroll_top().item_ix)
        };
        let before = top(cx);
        assert!(before > 40, "scrolled to row {before}");

        let files = DiffFile::parse(&patch("newer")).unwrap();
        state.update(cx, |s, cx| s.update_files(files, cx));
        draw(cx);
        assert_eq!(top(cx), before);

        // the old behaviour, for contrast: set_files goes back to the top
        let files = DiffFile::parse(&patch("newest")).unwrap();
        state.update(cx, |s, cx| s.set_files(files, cx));
        draw(cx);
        assert_eq!(top(cx), 0);
    }
}
