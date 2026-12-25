//! Repositories: status, gutter marks, diffs and blame.

use super::*;

/// By line of the file; `None` for lines that aren't committed.
pub(super) type BlameLines = Vec<Option<std::sync::Arc<git::BlameLine>>>;

/// Byte offset of the start of each line.
fn time_ago(secs: i64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let d = (now - secs).max(0);
    let (n, unit) = match d {
        0..60 => return "just now".into(),
        60..3600 => (d / 60, "minute"),
        3600..86400 => (d / 3600, "hour"),
        86400..2_592_000 => (d / 86400, "day"),
        2_592_000..31_536_000 => (d / 2_592_000, "month"),
        _ => (d / 31_536_000, "year"),
    };
    format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" })
}

/// VS Code's repository detection settings: git.autoRepositoryDetection,
/// git.repositoryScanMaxDepth (default 1), git.repositoryScanIgnoredFolders.
pub(super) fn discover_repos(root: &Path, settings: &serde_json::Value) -> Vec<Rc<git::Repo>> {
    let auto = settings.get("git.autoRepositoryDetection");
    let scan = !matches!(
        auto,
        Some(serde_json::Value::Bool(false)) | Some(serde_json::Value::String(_))
    ) || auto.and_then(|v| v.as_str()) == Some("subFolders");
    let depth = if scan {
        settings
            .get("git.repositoryScanMaxDepth")
            .and_then(|v| v.as_i64())
            .map_or(1, |d| if d < 0 { 8 } else { d as usize })
    } else {
        0
    };
    let ignored: Vec<String> = settings
        .get("git.repositoryScanIgnoredFolders")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_else(|| vec!["node_modules".into()]);
    git::Repo::discover_all(root, depth, &ignored)
        .into_iter()
        .map(Rc::new)
        .collect()
}

impl Workspace {
    /// Re-detects repositories; true when the set changed.
    pub(super) fn sync_repos(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let found = discover_repos(&self.root, vscode_theme::workbench(cx).settings());
        let same = found.len() == self.repos.len()
            && found
                .iter()
                .zip(&self.repos)
                .all(|(a, b)| a.root() == b.root());
        if same {
            return false;
        }
        self.repos = found;
        self.changes
            .retain(|(root, _)| self.repos.iter().any(|r| r.root() == root));
        let repos = self.repos.clone();
        self.explorer
            .update(cx, |e, cx| e.set_repos(repos.clone(), cx));
        self.scm.update(cx, |s, cx| s.set_repos(repos, window, cx));
        cx.notify();
        true
    }

    pub(super) fn update_gutter(&mut self, ix: usize, cx: &mut Context<Self>) {
        // every edit (typing, format, reload from disk) comes through here
        self.schedule_brackets(ix, cx);
        let colors = vscode_theme::editor_colors(cx);
        let file = &mut self.files[ix];
        let text = file.editor.read(cx).value().to_string();
        file.dirty = text != file.saved;
        let Some(repo) = crate::repos::repo_for(&self.repos, &file.path) else {
            return;
        };
        let Ok(rel) = file.path.strip_prefix(repo.root()) else {
            return;
        };
        let hunks = repo.diff_buffer(rel, &text).unwrap_or_default();
        let starts = line_starts(&text);
        let line_range = |start: u32, end: u32| {
            let s = starts
                .get(start as usize - 1)
                .copied()
                .unwrap_or(text.len());
            let e = starts
                .get(end as usize)
                .map(|o| o.saturating_sub(1))
                .unwrap_or(text.len());
            s..e.max(s)
        };
        let marks = git::gutter_marks(&hunks);
        let wbc = vscode_theme::workbench(cx);
        let ruler: Vec<OverviewRulerDecoration> = marks
            .iter()
            .map(|m| {
                let (range, key) = match *m {
                    git::GutterMark::Added { start, end } => (
                        line_range(start, end),
                        "editorOverviewRuler.addedForeground",
                    ),
                    git::GutterMark::Modified { start, end } => (
                        line_range(start, end),
                        "editorOverviewRuler.modifiedForeground",
                    ),
                    git::GutterMark::Removed { after } => {
                        let at = starts.get(after as usize).copied().unwrap_or(text.len());
                        (at..at, "editorOverviewRuler.deletedForeground")
                    }
                };
                OverviewRulerDecoration::new(range)
                    .with_lane(OverviewRulerLane::Left)
                    .with_color(wbc.color(key))
            })
            .collect();
        file.git_ruler.set(ruler, cx);
        let decorations = marks
            .into_iter()
            .map(|m| match m {
                git::GutterMark::Added { start, end } => {
                    GutterDecoration::new(line_range(start, end)).with_color(colors.added)
                }
                git::GutterMark::Modified { start, end } => {
                    GutterDecoration::new(line_range(start, end)).with_color(colors.modified)
                }
                git::GutterMark::Removed { after } => {
                    let at = starts.get(after as usize).copied().unwrap_or(text.len());
                    GutterDecoration::new(at..at).with_color(colors.deleted)
                }
            })
            .collect();
        file.gutter.set(decorations, cx);
        cx.notify();
    }

    /// Status of every repository, computed off the main thread (dozens of
    /// nested repos can take a while).
    pub(super) fn refresh_git(&mut self, cx: &mut Context<Self>) {
        self.git_generation += 1;
        let generation = self.git_generation;
        let roots: Vec<PathBuf> = self.repos.iter().map(|r| r.root().to_path_buf()).collect();
        cx.spawn(async move |this, cx| {
            let results = cx
                .background_executor()
                .spawn(async move {
                    roots
                        .into_iter()
                        .map(|root| {
                            // git2 repos aren't Sync: open a fresh handle here
                            let st = git::Repo::discover(&root)
                                .ok()
                                .flatten()
                                .and_then(|r| r.status().ok());
                            (root, st.unwrap_or_default())
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.git_generation == generation {
                    this.changes = results;
                    this.publish_git(cx);
                }
            });
        })
        .detach();
        for ix in 0..self.files.len() {
            self.update_gutter(ix, cx);
        }
    }

    /// Status of one repository, synchronously (after save / stage / commit).
    pub(super) fn refresh_repo(&mut self, root: &Path, cx: &mut Context<Self>) {
        let Some(repo) = self.repos.iter().find(|r| r.root() == root) else {
            return;
        };
        let st = repo.status().unwrap_or_default();
        match self.changes.iter_mut().find(|(r, _)| r == root) {
            Some(entry) => entry.1 = st,
            None => self.changes.push((root.to_path_buf(), st)),
        }
        self.publish_git(cx);
        for ix in 0..self.files.len() {
            if self.files[ix].path.starts_with(root) {
                self.update_gutter(ix, cx);
            }
        }
    }

    fn publish_git(&mut self, cx: &mut Context<Self>) {
        self.reload_diff(cx);
        let changes = self.changes.clone();
        self.explorer.update(cx, |e, cx| e.set_git(&changes, cx));
        self.scm.update(cx, |s, cx| {
            for (root, list) in changes {
                s.set_changes(&root, list, cx);
            }
        });
        cx.notify();
    }

    /// VS Code: clicking a change in Source Control opens a diff editor.
    pub(super) fn open_diff(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = crate::repos::repo_for(&self.repos, path).cloned() else {
            return self.open(path, window, cx);
        };
        // diff the unsaved buffer if the file is open
        let current = self
            .files
            .iter()
            .find(|f| f.path == path)
            .map(|f| f.editor.read(cx).value().to_string());
        let inline = self.state.diff_inline();
        let view = cx.new(|cx| DiffView::new(repo, path.to_path_buf(), current, inline, cx));
        let sub = cx.subscribe_in(
            &view,
            window,
            |this, _, ev: &DiffViewEvent, window, cx| match ev {
                DiffViewEvent::OpenFile(p) => {
                    let p = p.clone();
                    if p.is_file() {
                        this.open(&p, window, cx);
                        this.explorer.update(cx, |e, cx| e.reveal(&p, cx));
                    }
                }
                DiffViewEvent::ModeChanged(inline) => {
                    this.state.set_diff_inline(*inline);
                    this.state.save();
                }
            },
        );
        view.update(cx, |v, cx| v.focus(window, cx));
        self.diff_title = path.file_name().map(|n| n.to_string_lossy().into_owned());
        self.diff = Some((view, sub));
        self.time = None;
        self.sync_scm_active(cx);
        cx.notify();
    }

    /// Selects the open diff's file in Source Control.
    pub(super) fn sync_scm_active(&mut self, cx: &mut Context<Self>) {
        let path = self.diff.as_ref().map(|(v, _)| v.read(cx).path.clone());
        self.scm.update(cx, |s, cx| s.set_active(path, cx));
    }

    fn reload_diff(&mut self, cx: &mut Context<Self>) {
        if let Some((view, _)) = &self.diff {
            let path = view.read(cx).path.clone();
            let current = self
                .files
                .iter()
                .find(|f| f.path == path)
                .map(|f| f.editor.read(cx).value().to_string());
            view.update(cx, |v, cx| v.reload(current, cx));
        }
    }

    pub(super) fn update_blame(&mut self, cx: &mut Context<Self>) {
        let Some(f) = self.active() else { return };
        let Some(repo) = crate::repos::repo_for(&self.repos, &f.path) else {
            return;
        };
        let path = f.path.clone();
        let text = f.editor.read(cx).value().to_string();
        let dirty = text != f.saved;
        let key = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            text.hash(&mut h);
            h.finish()
        };
        let current =
            |k: &Option<(PathBuf, u64)>| k.as_ref().is_some_and(|(p, h)| *p == path && *h == key);
        if self
            .blame
            .as_ref()
            .is_some_and(|(p, h, _)| *p == path && *h == key)
            || current(&self.blame_pending)
        {
            return;
        }
        self.blame_pending = Some((path.clone(), key));
        let root = repo.root().to_path_buf();
        let rel = path.strip_prefix(&root).unwrap_or(&path).to_path_buf();
        cx.spawn(async move |this, cx| {
            let lines = cx
                .background_executor()
                .spawn(async move {
                    let repo = git::Repo::discover(&root).ok().flatten()?;
                    repo.blame(&rel, dirty.then_some(text.as_str())).ok()
                })
                .await
                .unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                if this
                    .blame_pending
                    .as_ref()
                    .is_some_and(|(p, h)| *p == path && *h == key)
                {
                    this.blame_pending = None;
                }
                this.blame = Some((path, key, lines));
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn blame_label(&self, line: usize) -> Option<String> {
        let f = self.active()?;
        let (path, _, lines) = self.blame.as_ref()?;
        if *path != f.path || lines.is_empty() {
            return None;
        }
        Some(match lines.get(line) {
            Some(Some(b)) => {
                let summary: String = b.summary.chars().take(60).collect();
                format!("{}, {} · {}", b.author, time_ago(b.time), summary)
            }
            _ => "You, uncommitted".to_string(),
        })
    }
}
