//! Claude's questions and permission requests.

use super::*;

impl AgentPanel {
    pub(super) fn answer(
        &mut self,
        ix: usize,
        choice: Option<(PermissionOptionId, String)>,
        cx: &mut Context<Self>,
    ) {
        if let Some(Item::Permission {
            reply, answered, ..
        }) = self.items.get_mut(ix)
            && let Some(tx) = reply.take()
        {
            *answered = Some(choice.as_ref().map_or("Cancelled".into(), |c| c.1.clone()));
            let _ = tx.send(choice.map(|c| c.0));
            self.status = "Thinking…".into();
            self.mark(ix);
            self.sync_list();
            cx.notify();
        }
    }

    /// A one-line text box for a form field ("Other…" under a question).
    pub(super) fn text_box(
        &self,
        field: &ai::FormField,
        cx: &mut Context<Self>,
    ) -> Option<Entity<InputState>> {
        let placeholder = if field.options.is_empty() {
            "Type your answer…"
        } else {
            "Other…"
        };
        self.window
            .update(cx, |_, window, cx| {
                cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
            })
            .ok()
    }

    pub(super) fn toggle_pick(&mut self, ix: usize, fi: usize, oi: usize, cx: &mut Context<Self>) {
        if let Some(Item::Question {
            fields,
            picks,
            answered: None,
            ..
        }) = self.items.get_mut(ix)
        {
            let multi = fields.get(fi).is_some_and(|f| f.multi);
            if let Some(p) = picks.get_mut(fi) {
                if multi {
                    if let Some(pos) = p.iter().position(|&x| x == oi) {
                        p.remove(pos);
                    } else {
                        p.push(oi);
                        p.sort_unstable();
                    }
                } else {
                    *p = vec![oi];
                }
            }
            self.mark(ix);
            self.sync_list();
            cx.notify();
        }
    }

    /// Sends the form: `skip` declines (Claude goes on without an answer).
    pub(super) fn answer_question(&mut self, ix: usize, skip: bool, cx: &mut Context<Self>) {
        let Some(Item::Question {
            fields,
            picks,
            texts,
            reply,
            answered,
            ..
        }) = self.items.get_mut(ix)
        else {
            return;
        };
        let Some(tx) = reply.take() else { return };
        let typed: Vec<String> = texts
            .iter()
            .map(|t| {
                t.as_ref()
                    .map(|t| t.read(cx).value().to_string())
                    .unwrap_or_default()
            })
            .collect();
        let (answer, summary) = if skip {
            (
                serde_json::json!({ "action": "decline" }),
                "Skipped".to_string(),
            )
        } else {
            (
                ai::form_answer(fields, picks, &typed),
                ai::form_summary(fields, picks, &typed),
            )
        };
        let _ = tx.send(answer);
        *answered = Some(summary);
        self.status = "Thinking…".into();
        self.mark(ix);
        self.sync_list();
        cx.notify();
    }
}
