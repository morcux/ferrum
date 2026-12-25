//! The side bar, Claude panel, terminal and linked folders.

use super::*;

fn selection_lines(text: &str, range: std::ops::Range<usize>) -> (usize, usize) {
    let starts = line_starts(text);
    let line_of = |off: usize| starts.partition_point(|&s| s <= off);
    let first = line_of(range.start);
    let end = if range.end > range.start && starts.contains(&range.end) {
        range.end - 1
    } else {
        range.end
    };
    (first, line_of(end).max(first))
}

#[cfg(test)]
mod selection_tests {
    #[test]
    fn selection_lines() {
        let t = "a\nbb\nccc\n";
        assert_eq!(super::selection_lines(t, 2..4), (2, 2));
        assert_eq!(super::selection_lines(t, 0..5), (1, 2));
        assert_eq!(super::selection_lines(t, 2..9), (2, 3));
    }
}

impl Workspace {
    pub(super) fn show(&mut self, view: SideView, cx: &mut Context<Self>) {
        // Clicking the active icon toggles the sidebar, like VS Code.
        if self.side == view && self.sidebar_visible {
            self.sidebar_visible = false;
        } else {
            self.side = view;
            self.sidebar_visible = true;
        }
        cx.notify();
    }

    pub(super) fn reveal_side(&mut self, view: SideView, cx: &mut Context<Self>) {
        self.side = view;
        self.sidebar_visible = true;
        cx.notify();
    }

    pub(super) fn toggle_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_visible = !self.sidebar_visible;
        if !self.sidebar_visible {
            self.restore_focus(window, cx);
        }
        cx.defer(crate::session::save);
        cx.notify();
    }

    pub(super) fn toggle_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.agent_visible = !self.agent_visible;
        if self.agent_visible {
            self.agent.update(cx, |a, cx| a.focus_input(window, cx));
        } else {
            self.restore_focus(window, cx);
        }
        cx.defer(crate::session::save);
        cx.notify();
    }

    pub(super) fn add_selection_to_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(f) = self.active() else { return };
        let path = f.path.clone();
        let (text, range) = {
            let e = f.editor.read(cx);
            (e.value().to_string(), e.selected_range())
        };
        let lines = (!range.is_empty()).then(|| selection_lines(&text, range));
        let mention = crate::agent_input::mention_text(&path, &self.root, lines);
        self.show_agent(cx);
        self.agent
            .update(cx, |a, cx| a.insert_text(format!("{mention} "), window, cx));
    }

    pub(super) fn folders(&self, cx: &App) -> Vec<PathBuf> {
        let mut out = vec![self.root.clone()];
        out.extend(self.linked_roots(cx));
        out
    }

    pub(super) fn linked_roots(&self, cx: &App) -> Vec<PathBuf> {
        self.linked
            .iter()
            .map(|(e, _)| e.read(cx).root().to_path_buf())
            .collect()
    }

    pub(super) fn set_linked(
        &mut self,
        roots: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut old = std::mem::take(&mut self.linked);
        for root in roots {
            if root == self.root || self.linked.iter().any(|(e, _)| e.read(cx).root() == root) {
                continue;
            }
            if let Some(i) = old.iter().position(|(e, _)| e.read(cx).root() == root) {
                self.linked.push(old.remove(i));
                continue;
            }
            let repos = discover_repos(&root, vscode_theme::workbench(cx).settings());
            let explorer = cx.new(|cx| Explorer::new(root.clone(), repos, cx).removable());
            let sub = cx.subscribe_in(
                &explorer,
                window,
                |this, _, ev: &ExplorerEvent, window, cx| this.on_explorer_event(ev, window, cx),
            );
            self.linked.push((explorer, sub));
        }
        let folders = self.folders(cx);
        let linked = self.linked_roots(cx);
        self.terminal.update(cx, |t, cx| t.set_folders(folders, cx));
        self.agent.update(cx, |a, cx| a.set_directories(linked, cx));
        cx.defer(crate::session::save);
        cx.notify();
    }

    pub(super) fn add_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: true,
            prompt: Some("Add".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                let mut roots = this.linked_roots(cx);
                roots.extend(paths.into_iter().map(|p| p.canonicalize().unwrap_or(p)));
                this.set_linked(roots, window, cx);
            });
        })
        .detach();
    }

    pub(super) fn toggle_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.terminal_visible {
            self.terminal_visible = false;
            self.restore_focus(window, cx);
            cx.notify();
        } else {
            self.toggle_terminal(window, cx);
        }
    }

    pub(super) fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focused = self.terminal.read(cx).has_focus(window, cx);
        if self.terminal_visible && focused {
            self.terminal_visible = false;
            self.restore_focus(window, cx);
        } else {
            self.terminal_visible = true;
            self.terminal.update(cx, |t, cx| {
                t.ensure_terminal(window, cx);
                t.focus(window, cx);
            });
        }
        cx.notify();
    }

    pub(super) fn run_selection_in_terminal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.active().map(|f| f.editor.clone()) else {
            return;
        };
        let (text, range) = {
            let e = editor.read(cx);
            (e.value().to_string(), e.selected_range())
        };
        let command = if range.is_empty() {
            let starts = line_starts(&text);
            let line = starts
                .partition_point(|&s| s <= range.start)
                .saturating_sub(1);
            let end = starts.get(line + 1).copied().unwrap_or(text.len());
            text[starts[line]..end].trim_end().to_string()
        } else {
            text[range].to_string()
        };
        if command.trim().is_empty() {
            return;
        }
        self.terminal_visible = true;
        self.terminal.update(cx, |t, cx| {
            t.send_to_active(&format!("{}\r", command.trim_end()), window, cx)
        });
        editor.update(cx, |e, cx| e.focus(window, cx));
        cx.notify();
    }

    pub(super) fn new_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.terminal_visible = true;
        let root = self.root.clone();
        self.terminal
            .update(cx, |t, cx| t.new_terminal(root, window, cx));
        cx.notify();
    }

    pub(super) fn show_agent(&mut self, cx: &mut Context<Self>) {
        if !self.agent_visible {
            self.agent_visible = true;
            cx.defer(crate::session::save);
            cx.notify();
        }
    }
}
