//! Past conversations: the list, its search, and resuming one.

use super::*;

/// "2026-12-06T10:00:00.000Z" -> "3h ago" (falls back to the date).
fn relative_time(iso: &str) -> String {
    let parse = |s: &str| -> Option<i64> {
        let d: Vec<i64> = s
            .get(..19)?
            .split(['-', 'T', ':'])
            .map(|p| p.parse().ok())
            .collect::<Option<_>>()?;
        let (y, m, day, h, mi, sec) = (d[0], d[1], d[2], d[3], d[4], d[5]);
        let y2 = if m <= 2 { y - 1 } else { y };
        let era = y2.div_euclid(400);
        let yoe = y2 - era * 400;
        let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        Some((era * 146097 + doe - 719468) * 86400 + h * 3600 + mi * 60 + sec)
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    match parse(iso) {
        Some(t) => {
            let ago = (now - t).max(0);
            match ago {
                0..60 => "now".into(),
                60..3600 => format!("{}m", ago / 60),
                3600..86400 => format!("{}h", ago / 3600),
                86400..604800 => format!("{}d", ago / 86400),
                _ => iso.get(..10).unwrap_or(iso).to_string(),
            }
        }
        None => iso.to_string(),
    }
}

impl AgentPanel {
    pub fn toggle_history(&mut self, cx: &mut Context<Self>) {
        self.show_history = !self.show_history;
        self.history_focus = true;
        if self.show_history {
            self.sessions_loading = true;
            self.send(AgentCommand::ListSessions, cx);
        }
        cx.notify();
    }

    /// The search box text, as it is matched.
    pub(super) fn history_needle(&self, cx: &App) -> String {
        self.history_query.read(cx).value().trim().to_lowercase()
    }

    /// Past conversations for query `q`: first the ones whose title has all
    /// its words, then the ones whose text has it (with the text around it).
    pub(super) fn history_matches(&self, q: &str) -> Vec<(&SessionInfo, Option<&String>)> {
        let words: Vec<&str> = q.split_whitespace().collect();
        let mut found: Vec<_> = self
            .sessions
            .iter()
            .filter_map(|s| {
                let title = s.title.as_deref().unwrap_or("").to_lowercase();
                if words.iter().all(|w| title.contains(w)) {
                    Some((s, None))
                } else {
                    let hit = self.history_hits.get(&s.session_id.to_string())?;
                    Some((s, Some(hit)))
                }
            })
            .collect();
        // stable: each group stays newest first
        found.sort_by_key(|(_, hit)| hit.is_some());
        found
    }

    /// Reads the transcripts for the search box text, one at a time off the
    /// main thread; a newer query drops the search in flight.
    pub(super) fn search_history(&mut self, cx: &mut Context<Self>) {
        let q = self.history_needle(cx);
        self.history_hits.clear();
        self._history_search = None;
        self.history_searching = q.chars().count() >= 2 && !self.sessions.is_empty();
        if self.history_searching {
            let sessions: Vec<(String, PathBuf)> = self
                .sessions
                .iter()
                .map(|s| {
                    let cwd = if s.cwd.as_os_str().is_empty() {
                        self.cwd.clone()
                    } else {
                        s.cwd.clone()
                    };
                    (s.session_id.to_string(), cwd)
                })
                .collect();
            self._history_search = Some(cx.spawn(async move |this, cx| {
                // wait for a pause in typing
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(150))
                    .await;
                for (id, cwd) in sessions {
                    let q = q.clone();
                    let sid = id.clone();
                    let hit = cx
                        .background_executor()
                        .spawn(async move {
                            let path = crate::transcript::path_for(&cwd, &sid)?;
                            crate::transcript::find(&path, &q)
                        })
                        .await;
                    if let Some(hit) = hit {
                        let ok = this.update(cx, |this, cx| {
                            this.history_hits.insert(id, hit);
                            cx.notify();
                        });
                        if ok.is_err() {
                            return;
                        }
                    }
                }
                let _ = this.update(cx, |this, cx| {
                    this.history_searching = false;
                    cx.notify();
                });
            }));
        }
        cx.notify();
    }

    /// Shows conversation `id` unless it's already the open one.
    pub fn open_session(&mut self, id: String, cx: &mut Context<Self>) {
        if self.session.as_ref().is_some_and(|s| s.to_string() == id)
            || self.resuming.as_ref().is_some_and(|(r, _)| *r == id)
        {
            self.show_history = false;
            cx.notify();
            return;
        }
        let title = self
            .sessions
            .iter()
            .find(|s| s.session_id.to_string() == id)
            .and_then(|s| s.title.clone());
        self.resume(id, title, cx);
    }

    /// Reopens a conversation saved in the window session.
    pub fn resume(&mut self, id: String, title: Option<String>, cx: &mut Context<Self>) {
        self.resuming = Some((id.clone(), title.clone()));
        let mut info = SessionInfo::new(id, self.cwd.clone());
        info.title = title;
        self.load(&info, cx);
    }

    pub(super) fn load(&mut self, info: &SessionInfo, cx: &mut Context<Self>) {
        if self.busy {
            self.show_history = false;
            cx.emit(PanelEvent::OpenElsewhere(
                info.session_id.to_string(),
                info.title.clone(),
            ));
            cx.notify();
            return;
        }
        self.clear_items();
        self.tasks.clear();
        self.backgrounding.clear();
        self.session = None;
        self.title = info.title.clone();
        self.history_focus = self.show_history;
        self.show_history = false;
        self.status = "Loading conversation…".into();

        // Show the transcript right away (parsed off the main thread); the
        // agent resumes the session in the background for follow-ups.
        let cwd = if info.cwd.as_os_str().is_empty() {
            self.cwd.clone()
        } else {
            info.cwd.clone()
        };
        if let Some(path) = crate::transcript::path_for(&cwd, &info.session_id.to_string()) {
            self.replaying = true;
            let id = info.session_id.clone();
            cx.spawn(async move |this, cx| {
                let parsed = cx
                    .background_executor()
                    .spawn(async move { crate::transcript::load(&path, &cwd) })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    match parsed {
                        Ok(items) => {
                            this.items = items.into_iter().map(Item::from).collect();
                            this.list.reset(this.items.len());
                            this.list.scroll_to_end();
                            if this.session.as_ref() != Some(&id) {
                                this.status = "Connecting to Claude…".into();
                            }
                        }
                        Err(e) => this
                            .items
                            .push(Item::Error(format!("Couldn't read transcript: {e}"))),
                    }
                    this.sync_list();
                    cx.notify();
                });
            })
            .detach();
        } else {
            self.busy = true;
        }
        self.send(AgentCommand::LoadSession(info.session_id.clone()), cx);
        cx.notify();
    }

    pub(super) fn render_history(&self, cx: &mut Context<Self>) -> AnyElement {
        let secondary = wb(cx, "descriptionForeground");
        let hover = wb(cx, "list.hoverBackground");
        let active_bg = wb(cx, "list.activeSelectionBackground");
        let q = self.history_needle(cx);
        let matches = self.history_matches(&q);
        let search = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .h(px(28.))
            .mx(px(8.))
            .mt(px(8.))
            .pl(px(8.))
            .rounded(px(6.))
            .border_1()
            .border_color(input_border(cx))
            .bg(wb(cx, "input.background"))
            .child(ui::codicon(cx, "search", secondary))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&self.history_query).appearance(false)),
            );
        let mut list = div()
            .id("history")
            .flex()
            .flex_col()
            .gap(px(2.))
            .p(px(8.))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        let note = if self.sessions_loading {
            Some("Loading…")
        } else if self.sessions.is_empty() {
            Some("No previous conversations in this workspace")
        } else if self.history_searching {
            Some("Searching in conversations…")
        } else if matches.is_empty() {
            Some("No conversations match")
        } else {
            None
        };
        list = list.child(
            div()
                .px(px(8.))
                .pb(px(4.))
                .text_size(px(11.))
                .text_color(secondary)
                .child(if q.is_empty() {
                    "Past conversations"
                } else {
                    "Matching conversations"
                }),
        );
        for (i, (s, excerpt)) in matches.into_iter().enumerate() {
            let info = s.clone();
            let current = self.session.as_ref() == Some(&s.session_id);
            let title = s
                .title
                .clone()
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| "Untitled".into());
            list = list.child(
                div()
                    .id(("session", i))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(8.))
                    .min_h(px(28.))
                    .px(px(8.))
                    .when(excerpt.is_some(), |d| d.py(px(4.)))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(move |st| st.bg(hover))
                    .when(current, |d| d.bg(active_bg))
                    .child(ui::codicon(cx, "comment-discussion", secondary))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().child(title))
                            .children(excerpt.map(|e| {
                                div()
                                    .truncate()
                                    .text_size(px(11.))
                                    .text_color(secondary)
                                    .child(e.clone())
                            })),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.))
                            .text_color(secondary)
                            .child(
                                s.updated_at
                                    .as_deref()
                                    .map(relative_time)
                                    .unwrap_or_default(),
                            ),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.load(&info, cx))),
            );
        }
        if let Some(note) = note {
            list = list.child(div().px(px(8.)).text_color(secondary).child(note));
        }
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(search)
            .child(list)
            .into_any_element()
    }
}
