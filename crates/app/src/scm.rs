//! VS Code-style Source Control view. One repository: message box, Commit,
//! "Staged Changes" / "Changes". Several repositories (nested repos in the
//! folder): one collapsible section per repository, each with its own box.
//! Hovering a group or a repository shows Stage All / Unstage All; a
//! repository can be hidden (the eye) into the "Hidden" list at the bottom,
//! and its files no longer count in the badge.

use std::path::PathBuf;
use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::input::{Input, InputEvent, InputState};

use crate::ui::{self, wb};

pub enum ScmEvent {
    Open(PathBuf),
    /// Index or HEAD of this repository changed; refresh its status.
    Changed(PathBuf),
}

struct Section {
    repo: Rc<git::Repo>,
    changes: Vec<git::FileStatus>,
    message: Entity<InputState>,
    /// None = follow the default (expanded when there are changes).
    open: Option<bool>,
    staged_open: bool,
    changes_open: bool,
    /// The branch the commit box's hint names.
    hinted: Option<String>,
    /// Moved to the "Hidden" list by the user; remembered across restarts.
    hidden: bool,
    error: Option<String>,
    _sub: Subscription,
}

pub struct ScmView {
    sections: Vec<Section>,
    /// The file whose diff is open in the editor area; its row is selected.
    active: Option<PathBuf>,
    /// Which group the row was clicked in, for a file both staged and changed.
    active_staged: Option<bool>,
    /// The "Hidden" list is unfolded.
    hidden_open: bool,
}

impl EventEmitter<ScmEvent> for ScmView {}

impl ScmView {
    pub fn new(repos: Vec<Rc<git::Repo>>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            sections: Self::sections(repos, Vec::new(), window, cx),
            active: None,
            active_staged: None,
            hidden_open: false,
        }
    }

    /// The diff open in the editor area changed (`None` = closed).
    pub fn set_active(&mut self, path: Option<PathBuf>, cx: &mut Context<Self>) {
        if self.active == path {
            return;
        }
        if path.is_none() {
            self.active_staged = None;
        }
        self.active = path;
        cx.notify();
    }

    /// The repositories changed (one was created or deleted): keep the
    /// sections (typed messages, folding) of those that are still there.
    pub fn set_repos(
        &mut self,
        repos: Vec<Rc<git::Repo>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let old = std::mem::take(&mut self.sections);
        self.sections = Self::sections(repos, old, window, cx);
        cx.notify();
    }

    fn sections(
        repos: Vec<Rc<git::Repo>>,
        mut old: Vec<Section>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Section> {
        let hidden = crate::recent::hidden_repos();
        repos
            .into_iter()
            .enumerate()
            .map(|(ix, repo)| {
                if let Some(i) = old.iter().position(|s| s.repo.root() == repo.root()) {
                    let mut s = old.remove(i);
                    // the commit box subscription captured the old index
                    let message = s.message.clone();
                    s._sub = cx.subscribe_in(
                        &message,
                        window,
                        move |this, _, ev: &InputEvent, window, cx| {
                            if let InputEvent::PressEnter {
                                secondary: true, ..
                            } = ev
                            {
                                this.commit(ix, window, cx);
                            }
                        },
                    );
                    s.repo = repo;
                    return s;
                }
                let message = cx.new(|cx| InputState::new(window, cx));
                let sub = cx.subscribe_in(
                    &message,
                    window,
                    move |this, _, ev: &InputEvent, window, cx| {
                        if let InputEvent::PressEnter {
                            secondary: true, ..
                        } = ev
                        {
                            this.commit(ix, window, cx);
                        }
                    },
                );
                Section {
                    hidden: hidden.iter().any(|h| h == repo.root()),
                    repo,
                    changes: Vec::new(),
                    message,
                    open: None,
                    staged_open: true,
                    changes_open: true,
                    hinted: None,
                    error: None,
                    _sub: sub,
                }
            })
            .collect()
    }

    /// The branch can change at any time (a checkout in a terminal).
    fn sync_hints(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for s in &mut self.sections {
            let branch = s.repo.branch().unwrap_or_default();
            if s.hinted.as_ref() == Some(&branch) {
                continue;
            }
            let hint = format!("Message ({} to commit on \"{branch}\")", ui::shortcut("⌘⏎"));
            s.message
                .update(cx, |m, cx| m.set_placeholder(hint, window, cx));
            s.hinted = Some(branch);
        }
    }

    /// Status for the repository at `root`.
    pub fn set_changes(
        &mut self,
        root: &std::path::Path,
        changes: Vec<git::FileStatus>,
        cx: &mut Context<Self>,
    ) {
        if let Some(s) = self.sections.iter_mut().find(|s| s.repo.root() == root) {
            s.changes = changes;
            cx.notify();
        }
    }

    pub fn count(&self) -> usize {
        self.sections
            .iter()
            .filter(|s| !self.is_hidden(s))
            .map(|s| s.changes.len())
            .sum()
    }

    /// A folder's only repository always shows: there is no list to hide it from.
    fn is_hidden(&self, s: &Section) -> bool {
        s.hidden && self.sections.len() > 1
    }

    fn set_hidden(&mut self, ix: usize, hidden: bool, cx: &mut Context<Self>) {
        let Some(sec) = self.sections.get_mut(ix) else {
            return;
        };
        sec.hidden = hidden;
        crate::recent::set_repo_hidden(sec.repo.root(), hidden);
        // the sidebar badge counts visible repositories only
        cx.emit(ScmEvent::Changed(sec.repo.root().to_path_buf()));
        cx.notify();
    }

    /// Stages every change of the repository (conflicts and repositories
    /// inside it stay), or unstages everything.
    fn stage_all(&mut self, ix: usize, stage: bool, cx: &mut Context<Self>) {
        let Some(sec) = self.sections.get_mut(ix) else {
            return;
        };
        let res = if stage {
            // the list on screen may be a moment old: stage what is there now
            sec.repo.status().and_then(|now| {
                let paths: Vec<_> = now
                    .iter()
                    .filter(|f| f.can_stage())
                    .map(|f| &f.path)
                    .collect();
                sec.repo.stage_files(&paths)?;
                Ok(now
                    .iter()
                    .filter(|f| f.kind == git::ChangeKind::Conflicted)
                    .count())
            })
        } else {
            sec.repo.unstage_all().map(|_| 0)
        };
        sec.error = match res {
            Ok(0) => None,
            Ok(n) => Some(format!("Files with merge conflicts were not staged: {n}.")),
            Err(e) => Some(e.to_string()),
        };
        if sec.error.is_some() {
            sec.open = Some(true); // the message shows under the commit box
        }
        cx.emit(ScmEvent::Changed(sec.repo.root().to_path_buf()));
        cx.notify();
    }

    /// An icon button of a header row, visible while the row is hovered.
    fn header_button(
        id: (&'static str, usize),
        icon: &'static str,
        tip: &'static str,
        group: SharedString,
        cx: &mut Context<Self>,
        act: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        div()
            .id(id)
            .flex_none()
            .mr(px(4.))
            .invisible()
            .group_hover(group, |s| s.visible())
            .rounded(px(3.))
            .hover(|s| s.bg(gpui::white().opacity(0.1)))
            .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(tip).build(window, cx))
            .child(ui::codicon(cx, icon, wb(cx, "foreground")))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                act(this, cx);
            }))
            .into_any_element()
    }

    fn commit(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sec) = self.sections.get_mut(ix) else {
            return;
        };
        let msg = sec.message.read(cx).value().trim().to_string();
        if msg.is_empty() {
            sec.error = Some("Please provide a commit message.".into());
            cx.notify();
            return;
        }
        let repo = sec.repo.clone();
        // Nothing staged: commit all changes (like accepting VS Code's
        // "stage all and commit directly" prompt).
        let res = (|| {
            if !repo.has_staged()? {
                repo.stage_all()?;
            }
            repo.commit(&msg)
        })();
        match res {
            Ok(_) => {
                sec.error = None;
                sec.message.update(cx, |s, cx| s.set_value("", window, cx));
                cx.emit(ScmEvent::Changed(repo.root().to_path_buf()));
            }
            Err(e) => sec.error = Some(e.to_string()),
        }
        cx.notify();
    }

    fn toggle_stage(&mut self, ix: usize, f: &git::FileStatus, cx: &mut Context<Self>) {
        let Some(sec) = self.sections.get_mut(ix) else {
            return;
        };
        let res = if f.staged {
            sec.repo.unstage(&f.path)
        } else {
            sec.repo.stage(&f.path)
        };
        sec.error = res.err().map(|e| e.to_string());
        cx.emit(ScmEvent::Changed(sec.repo.root().to_path_buf()));
    }

    fn render_row(
        &self,
        sec_ix: usize,
        i: usize,
        f: &git::FileStatus,
        indent: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let root = self.sections[sec_ix].repo.root().to_path_buf();
        let abs = root.join(&f.path);
        let name = f
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let dir = f
            .path
            .parent()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let (letter, key) = match f.kind {
            git::ChangeKind::Added => ("A", "gitDecoration.addedResourceForeground"),
            git::ChangeKind::Modified | git::ChangeKind::TypeChange => (
                "M",
                if f.staged {
                    "gitDecoration.stageModifiedResourceForeground"
                } else {
                    "gitDecoration.modifiedResourceForeground"
                },
            ),
            git::ChangeKind::Deleted => (
                "D",
                if f.staged {
                    "gitDecoration.stageDeletedResourceForeground"
                } else {
                    "gitDecoration.deletedResourceForeground"
                },
            ),
            git::ChangeKind::Renamed => ("R", "gitDecoration.renamedResourceForeground"),
            git::ChangeKind::Untracked => ("U", "gitDecoration.untrackedResourceForeground"),
            git::ChangeKind::Conflicted => ("!", "gitDecoration.conflictingResourceForeground"),
        };
        let color = wb(cx, key);
        let deleted = f.kind == git::ChangeKind::Deleted;
        let hover = wb(cx, "list.hoverBackground");
        let uid = sec_ix * 100_000 + i * 2 + f.staged as usize;
        let group: SharedString = format!("scm-row-{uid}").into();
        let fs = f.clone();
        let open = abs.clone();
        let staged = f.staged;
        let selected = self.active.as_deref() == Some(abs.as_path())
            && self.active_staged.is_none_or(|s| {
                s == f.staged
                    || !self.sections[sec_ix]
                        .changes
                        .iter()
                        .any(|c| c.path == f.path && c.staged == s)
            });
        let selected_bg = wb(cx, "list.inactiveSelectionBackground");
        div()
            .id(("scm-row", uid))
            .group(group.clone())
            .flex()
            .items_center()
            .h(px(22.))
            .pl(px(indent))
            .pr(px(12.))
            .text_size(px(13.))
            .cursor_pointer()
            .when(selected, |d| d.bg(selected_bg))
            .hover(move |s| s.bg(hover))
            .child(ui::file_icon(cx, &abs, color).flex_none().mr(px(6.)))
            // a long name shrinks (…) so the stage button and status stay visible
            .child(
                div()
                    .flex_shrink(1.)
                    .min_w(px(24.))
                    .truncate()
                    .text_color(color)
                    .when(deleted, |d| d.line_through())
                    .child(name),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .pl(px(6.))
                    .truncate()
                    .text_size(px(12.))
                    .text_color(wb(cx, "descriptionForeground"))
                    .child(dir),
            )
            .child(
                div()
                    .id(("scm-stage-btn", uid))
                    .flex_none()
                    .ml(px(4.))
                    .invisible()
                    .group_hover(group, |s| s.visible())
                    .rounded(px(3.))
                    .hover(|s| s.bg(gpui::white().opacity(0.1)))
                    .child(ui::codicon(
                        cx,
                        if f.staged { "remove" } else { "add" },
                        wb(cx, "foreground"),
                    ))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle_stage(sec_ix, &fs, cx);
                    })),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(16.))
                    .pl(px(6.))
                    .text_size(px(12.))
                    .text_color(color)
                    .child(letter),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.active_staged = Some(staged);
                cx.notify();
                // deleted files open too: their diff shows the removed lines
                cx.emit(ScmEvent::Open(open.clone()));
            }))
            .into_any_element()
    }

    /// Commit box + change groups of one repository.
    fn render_body(&self, ix: usize, indent: f32, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let sec = &self.sections[ix];
        let mut out = Vec::new();
        let commit_btn = div()
            .id(("scm-commit", ix))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(4.))
            .h(px(26.))
            .rounded(px(2.))
            .text_size(px(13.))
            .cursor_pointer()
            .bg(wb(cx, "button.background"))
            .text_color(wb(cx, "button.foreground"))
            .hover({
                let h = wb(cx, "button.hoverBackground");
                move |s| s.bg(h)
            })
            .child(ui::codicon(cx, "check", wb(cx, "button.foreground")))
            .child("Commit")
            .on_click(cx.listener(move |this, _, window, cx| this.commit(ix, window, cx)));
        out.push(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .pl(px(indent))
                .pr(px(12.))
                .py(px(6.))
                .child(
                    div()
                        .rounded(px(2.))
                        .border_1()
                        .border_color(wb(cx, "input.border"))
                        .bg(wb(cx, "input.background"))
                        .child(Input::new(&sec.message).appearance(false)),
                )
                .child(commit_btn)
                .children(sec.error.clone().map(|e| {
                    div()
                        .text_size(px(12.))
                        .text_color(wb(cx, "errorForeground"))
                        .child(e)
                }))
                .into_any_element(),
        );

        let staged: Vec<_> = sec.changes.iter().filter(|f| f.staged).cloned().collect();
        let unstaged: Vec<_> = sec.changes.iter().filter(|f| !f.staged).cloned().collect();
        let groups = [
            ("Staged Changes", true, sec.staged_open, staged),
            ("Changes", false, sec.changes_open, unstaged),
        ];
        for (title, is_staged, open, list) in groups {
            if is_staged && list.is_empty() {
                continue;
            }
            let group: SharedString = format!("scm-group-{ix}-{is_staged}").into();
            let all = (!list.is_empty()).then(|| {
                let (id, icon, tip) = if is_staged {
                    ("scm-unstage-all", "remove", "Unstage All Changes")
                } else {
                    ("scm-stage-all", "add", "Stage All Changes")
                };
                Self::header_button((id, ix), icon, tip, group.clone(), cx, move |this, cx| {
                    this.stage_all(ix, !is_staged, cx)
                })
            });
            out.push(
                ui::section_header(
                    cx,
                    (
                        if is_staged {
                            "scm-staged-h"
                        } else {
                            "scm-changes-h"
                        },
                        ix,
                    ),
                    title,
                    open,
                )
                .group(group)
                .pl(px(indent - 2.))
                .child(div().flex_1())
                .children(all)
                .child(ui::badge(cx, list.len()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let s = &mut this.sections[ix];
                    if is_staged {
                        s.staged_open = !s.staged_open;
                    } else {
                        s.changes_open = !s.changes_open;
                    }
                    cx.notify();
                }))
                .into_any_element(),
            );
            if open {
                for (i, f) in list.iter().enumerate() {
                    out.push(self.render_row(ix, i, f, indent + 20., cx));
                }
            }
        }
        out
    }

    fn render_repo_header(&self, ix: usize, open: bool, cx: &mut Context<Self>) -> AnyElement {
        let sec = &self.sections[ix];
        let fg = wb(cx, "sideBar.foreground");
        let hover = wb(cx, "list.hoverBackground");
        let group: SharedString = format!("scm-repo-{ix}").into();
        let stage = sec.changes.iter().any(|f| f.can_stage()).then(|| {
            Self::header_button(
                ("scm-repo-stage", ix),
                "add",
                "Stage All Changes",
                group.clone(),
                cx,
                move |this, cx| this.stage_all(ix, true, cx),
            )
        });
        let hide = Self::header_button(
            ("scm-repo-hide", ix),
            "eye-closed",
            "Hide Repository",
            group.clone(),
            cx,
            move |this, cx| this.set_hidden(ix, true, cx),
        );
        div()
            .id(("scm-repo", ix))
            .group(group)
            .flex()
            .items_center()
            .gap(px(4.))
            .h(px(22.))
            .pl(px(4.))
            .pr(px(12.))
            .text_size(px(13.))
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .child(ui::codicon(
                cx,
                if open {
                    "chevron-down"
                } else {
                    "chevron-right"
                },
                fg,
            ))
            .child(ui::codicon(cx, "repo", fg))
            .child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(sec.repo.name()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(wb(cx, "descriptionForeground"))
                    .child(sec.repo.branch().unwrap_or_default()),
            )
            .children(stage)
            .child(hide)
            .when(!sec.changes.is_empty(), |d| {
                d.child(ui::badge(cx, sec.changes.len()))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                let s = &mut this.sections[ix];
                let now = s.open.unwrap_or(!s.changes.is_empty());
                s.open = Some(!now);
                cx.notify();
            }))
            .into_any_element()
    }

    /// "Hidden (2)" and, unfolded, the hidden repositories: a click shows one again.
    fn render_hidden(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut hidden: Vec<usize> = (0..self.sections.len())
            .filter(|&i| self.is_hidden(&self.sections[i]))
            .collect();
        if hidden.is_empty() {
            return Vec::new();
        }
        hidden.sort_by_key(|&i| self.sections[i].repo.name().to_lowercase());
        let dim = wb(cx, "descriptionForeground");
        let hover = wb(cx, "list.hoverBackground");
        let row = |id: ElementId, indent: f32| {
            div()
                .id(id)
                .flex()
                .flex_none()
                .items_center()
                .gap(px(4.))
                .h(px(22.))
                .pl(px(indent))
                .pr(px(12.))
                .text_size(px(12.))
                .text_color(dim)
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
        };
        let chevron = if self.hidden_open {
            "chevron-down"
        } else {
            "chevron-right"
        };
        let mut out = vec![
            row("scm-hidden".into(), 4.)
                .child(ui::codicon(cx, chevron, dim))
                .child(format!("Hidden ({})", hidden.len()))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.hidden_open = !this.hidden_open;
                    cx.notify();
                }))
                .into_any_element(),
        ];
        if self.hidden_open {
            for ix in hidden {
                out.push(
                    row(("scm-hidden-repo", ix).into(), 24.)
                        .child(ui::codicon(cx, "repo", dim))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(self.sections[ix].repo.name()),
                        )
                        .child(ui::codicon(cx, "eye", dim))
                        .tooltip(|window, cx| {
                            gpui_component::tooltip::Tooltip::new("Show Repository")
                                .build(window, cx)
                        })
                        .on_click(cx.listener(move |this, _, _, cx| this.set_hidden(ix, false, cx)))
                        .into_any_element(),
                );
            }
        }
        out
    }
}

impl Render for ScmView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_hints(window, cx);
        if self.sections.is_empty() {
            return div()
                .p(px(12.))
                .text_size(px(13.))
                .text_color(wb(cx, "descriptionForeground"))
                .child("The folder currently open doesn't have a git repository.")
                .into_any_element();
        }
        let mut list = div()
            .id("scm-list")
            .flex()
            .flex_col()
            .size_full()
            .overflow_y_scroll();
        if self.sections.len() == 1 {
            for el in self.render_body(0, 12., cx) {
                list = list.child(el);
            }
        } else {
            // repositories with changes first, like VS Code's default sort
            let mut order: Vec<usize> = (0..self.sections.len())
                .filter(|&i| !self.is_hidden(&self.sections[i]))
                .collect();
            order.sort_by_key(|&i| {
                (
                    self.sections[i].changes.is_empty(),
                    self.sections[i].repo.name().to_lowercase(),
                )
            });
            for ix in order {
                let sec = &self.sections[ix];
                let open = sec.open.unwrap_or(!sec.changes.is_empty());
                list = list.child(self.render_repo_header(ix, open, cx));
                if open {
                    for el in self.render_body(ix, 24., cx) {
                        list = list.child(el);
                    }
                }
            }
            for el in self.render_hidden(cx) {
                list = list.child(el);
            }
        }
        list.into_any_element()
    }
}
