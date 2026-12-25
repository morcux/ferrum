//! Completing `/commands` and `@files` in the input.

use super::*;

/// `/command` or `@file` suggestions shown above the input.
pub(super) struct Completion {
    pub(super) kind: TokenKind,
    /// byte offset of the `/` or `@`
    pub(super) start: usize,
    pub(super) rows: Vec<CompletionRow>,
    pub(super) selected: usize,
}

pub(super) struct CompletionRow {
    pub(super) insert: String,
    pub(super) label: String,
    pub(super) detail: String,
}

const MAX_COMPLETIONS: usize = 50;

impl AgentPanel {
    /// Shows `/command` / `@file` suggestions for the token at the cursor.
    pub(super) fn update_completion(&mut self, cx: &mut Context<Self>) {
        let (text, cursor) = {
            let s = self.input.read(cx);
            (s.value().to_string(), s.cursor())
        };
        let Some((kind, start, query)) = ai::token_at(&text, cursor) else {
            if self.completion.take().is_some() {
                cx.notify();
            }
            return;
        };
        let rows = match kind {
            TokenKind::Slash => self.slash_rows(&query),
            TokenKind::Mention => self.mention_rows(&query, cx),
        };
        let selected = self
            .completion
            .as_ref()
            .filter(|c| c.kind == kind && c.start == start)
            .map_or(0, |c| c.selected.min(rows.len().saturating_sub(1)));
        self.completion = Some(Completion {
            kind,
            start,
            rows,
            selected,
        });
        cx.notify();
    }

    fn slash_rows(&self, q: &str) -> Vec<CompletionRow> {
        let mut scored: Vec<(i64, &AvailableCommand)> = self
            .slash_commands
            .iter()
            .filter_map(|c| {
                if q.is_empty() {
                    Some((0, c))
                } else {
                    crate::fuzzy::score(q, &c.name).map(|(s, _)| (s, c))
                }
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
        scored
            .into_iter()
            .take(MAX_COMPLETIONS)
            .map(|(_, c)| CompletionRow {
                insert: format!("/{} ", c.name),
                label: format!("/{}", c.name),
                detail: c.description.clone(),
            })
            .collect()
    }

    fn mention_rows(&mut self, q: &str, cx: &mut Context<Self>) -> Vec<CompletionRow> {
        let Some(index) = self.file_index.clone() else {
            if !self.indexing {
                self.indexing = true;
                let root = self.cwd.clone();
                cx.spawn(async move |this, cx| {
                    let files = cx
                        .background_executor()
                        .spawn(async move { crate::quick_open::index_files(&root) })
                        .await;
                    let _ = this.update(cx, |this, cx| {
                        this.file_index = Some(Arc::new(files));
                        this.indexing = false;
                        this.update_completion(cx);
                    });
                })
                .detach();
            }
            return Vec::new();
        };
        let mut scored: Vec<(i64, &String)> = if q.is_empty() {
            index.iter().map(|r| (0, r)).collect()
        } else {
            index
                .iter()
                .filter_map(|r| crate::fuzzy::score(q, r).map(|(s, _)| (s, r)))
                .collect()
        };
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.len().cmp(&b.1.len())));
        scored
            .into_iter()
            .take(MAX_COMPLETIONS)
            .map(|(_, rel)| {
                let (dir, name) = rel.rsplit_once('/').unwrap_or(("", rel));
                CompletionRow {
                    insert: format!("@{rel} "),
                    label: name.to_string(),
                    detail: dir.to_string(),
                }
            })
            .collect()
    }

    pub(super) fn move_completion(&mut self, delta: isize, cx: &mut Context<Self>) {
        if let Some(c) = &mut self.completion {
            let n = c.rows.len() as isize;
            if n > 0 {
                c.selected = (c.selected as isize + delta).rem_euclid(n) as usize;
            }
        }
        cx.notify();
    }

    pub(super) fn accept_completion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(c) = self.completion.take() else {
            return;
        };
        let Some(row) = c.rows.get(c.selected) else {
            return;
        };
        let insert = row.insert.clone();
        let cursor = self.input.read(cx).cursor();
        self.input.update(cx, |s, cx| {
            s.set_selected_range(c.start..cursor, cx);
            s.replace(insert, window, cx);
        });
        cx.notify();
    }
}
