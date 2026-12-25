//! Search and replace across files.

use super::*;

impl Workspace {
    /// Open editors' text, searched instead of the files on disk.
    pub(super) fn open_buffers(&self, cx: &App) -> Vec<(PathBuf, String)> {
        self.files
            .iter()
            .map(|f| (f.path.clone(), f.editor.read(cx).value().to_string()))
            .collect()
    }

    pub(super) fn show_search(
        &mut self,
        replace: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.side = SideView::Search;
        self.sidebar_visible = true;
        // like VS Code: the editor's selection becomes the query
        let seed = self.active().and_then(|f| {
            let s = f.editor.read(cx);
            let r = s.selected_range();
            let text = s.value();
            (!r.is_empty() && r.end <= text.len())
                .then(|| text.get(r).unwrap_or_default().to_string())
        });
        self.search
            .update(cx, |s, cx| s.focus(seed, replace, window, cx));
        cx.notify();
    }

    pub(super) fn on_search_event(
        &mut self,
        ev: &SearchEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match ev {
            SearchEvent::Open(path, pos, range) => {
                self.open(path, window, cx);
                self.show_source(window, cx);
                if let Some(f) = self.files.last() {
                    let editor = f.editor.clone();
                    let len = editor.read(cx).value().len();
                    let (pos, range) = (*pos, range.clone());
                    editor.update(cx, |s, cx| {
                        s.set_cursor_position(pos, window, cx);
                        if range.end <= len {
                            s.set_selected_range(range, cx);
                        }
                    });
                }
                self.explorer.update(cx, |e, cx| e.reveal(path, cx));
            }
            SearchEvent::Replace {
                files,
                re,
                replacement,
                regex,
            } => {
                for path in files {
                    self.replace_in_file(
                        path,
                        |t| crate::search_engine::replace_all(t, re, replacement, *regex),
                        window,
                        cx,
                    );
                }
                self.after_replace(cx);
            }
            SearchEvent::ReplaceOne {
                path,
                range,
                found,
                with,
            } => {
                self.replace_in_file(
                    path,
                    |t| match t.get(range.clone()) {
                        Some(cur) if cur == found => {
                            let mut t = t.to_string();
                            t.replace_range(range.clone(), with);
                            t
                        }
                        _ => t.to_string(), // file changed since the search
                    },
                    window,
                    cx,
                );
                self.after_replace(cx);
            }
        }
    }

    /// Open editors change through their buffer (undoable, autosaved);
    /// other files are rewritten on disk.
    fn replace_in_file(
        &mut self,
        path: &Path,
        f: impl Fn(&str) -> String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ix) = self.files.iter().position(|o| o.path == path) {
            let old = self.files[ix].editor.read(cx).value().to_string();
            let new = f(&old);
            if let Some(rep) = crate::formatter::diff_replacement(&old, &new) {
                // also updates the gutter, autosave and the language servers
                self.apply_replacements(path, &old, vec![rep], window, cx);
            }
        } else if let Ok(old) = std::fs::read_to_string(path) {
            let new = f(&old);
            if new != old {
                let _ = std::fs::write(path, new);
            }
        }
    }

    fn after_replace(&mut self, cx: &mut Context<Self>) {
        self.refresh_git(cx);
        self.search.update(cx, |s, cx| s.rerun(cx));
        cx.notify();
    }
}
