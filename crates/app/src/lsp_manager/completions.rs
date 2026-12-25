//! The completion menu.

use super::*;

type IsTrigger = Rc<dyn Fn(char, &mut App) -> bool>;

/// Closes the completion menu once the caret leaves the word it was opened
/// for. Typing over an auto-closed `)` only moves the caret, which the editor
/// does not treat as an edit, so the menu stayed up and Enter took its item.
pub fn close_stale_completions(editor: &Entity<EditorState>, is_trigger: IsTrigger, cx: &mut App) {
    cx.observe(editor, move |editor, cx| {
        let stale = {
            let e = editor.read(cx);
            if !e.completion_menu_state().open {
                return;
            }
            let prev = e.text().chars_at(e.cursor()).reversed().next();
            match prev {
                Some(c) if is_word_char(c) => false,
                Some(c) => !is_trigger(c, cx),
                None => false,
            }
        };
        if stale {
            editor.update(cx, |e, cx| e.dismiss_completion_overlay(cx));
        }
    })
    .detach();
}

fn is_trigger_char(caps: &lt::ServerCapabilities, c: char) -> bool {
    let mut buf = [0; 4];
    let c: &str = c.encode_utf8(&mut buf);
    caps.completion_provider
        .as_ref()
        .and_then(|p| p.trigger_characters.as_ref())
        .is_some_and(|t| t.iter().any(|t| t == c))
}

pub(super) fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The identifier prefix that ends at `offset`.
fn word_before(text: &Rope, offset: usize) -> String {
    let rev: String = text
        .chars_at(offset)
        .reversed()
        .take_while(|c| is_word_char(*c))
        .collect();
    rev.chars().rev().collect()
}

/// Highlights the typed word in a completion label. The editor's query runs
/// from where the menu opened (`app.i`), so only its trailing word counts.
pub(super) fn highlight_completion(
    query: &str,
    item: &lt::CompletionItem,
) -> Vec<std::ops::Range<usize>> {
    let word_len: usize = query
        .chars()
        .rev()
        .take_while(|c| is_word_char(*c))
        .map(char::len_utf8)
        .sum();
    let mut want = query[query.len() - word_len..]
        .chars()
        .flat_map(char::to_lowercase)
        .peekable();
    let mut out = Vec::new();
    for (i, c) in item.label.char_indices() {
        let Some(&w) = want.peek() else { break };
        if c.to_lowercase().eq(std::iter::once(w)) {
            out.push(i..i + c.len_utf8());
            want.next();
        }
    }
    if want.peek().is_some() {
        Vec::new()
    } else {
        out
    }
}

impl CompletionProvider for Provider {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        trigger: lt::CompletionContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<lt::CompletionResponse>> {
        // The editor reports its whole query as the "trigger character";
        // servers want the one character, or `Invoked` while typing a word.
        let typed = text
            .chars_at(offset)
            .reversed()
            .next()
            .filter(|c| !is_word_char(*c));
        let trigger = match (trigger.trigger_kind, typed) {
            (lt::CompletionTriggerKind::TRIGGER_CHARACTER, Some(c)) => lt::CompletionContext {
                trigger_kind: lt::CompletionTriggerKind::TRIGGER_CHARACTER,
                trigger_character: Some(c.to_string()),
            },
            _ => lt::CompletionContext {
                trigger_kind: lt::CompletionTriggerKind::INVOKED,
                trigger_character: None,
            },
        };
        let servers = self.servers(cx, |c| {
            match (
                c.completion_provider.is_some(),
                &trigger.trigger_character,
                typed,
            ) {
                (false, ..) => false,
                (true, Some(_), Some(ch)) => is_trigger_char(c, ch),
                _ => true,
            }
        });
        let pos = self.position(text, offset);
        // The editor's fallback replaces everything typed since the menu
        // opened (`app.i`, not just `i`), so pin every item to the word at
        // the caret, as the LSP spec says for items without a `textEdit`.
        let word = word_before(text, offset);
        let end = pos.position;
        let start = lt::Position::new(
            end.line,
            end.character
                .saturating_sub(word.encode_utf16().count() as u32),
        );
        let word_range = lt::Range::new(start, end);
        cx.background_executor().spawn(async move {
            let mut items = Vec::new();
            for s in &servers {
                let params = lt::CompletionParams {
                    text_document_position: pos.clone(),
                    work_done_progress_params: Default::default(),
                    partial_result_params: Default::default(),
                    context: Some(trigger.clone()),
                };
                match s.request::<lt::request::Completion>(params).await {
                    Ok(Some(lt::CompletionResponse::Array(v))) => items.extend(v),
                    Ok(Some(lt::CompletionResponse::List(l))) => items.extend(l.items),
                    _ => {}
                }
            }
            for item in &mut items {
                if item.text_edit.is_none() {
                    let new_text = item
                        .insert_text
                        .clone()
                        .unwrap_or_else(|| item.label.clone());
                    item.text_edit = Some(lt::CompletionTextEdit::Edit(lt::TextEdit {
                        range: word_range,
                        new_text,
                    }));
                }
            }
            Ok(lt::CompletionResponse::Array(items))
        })
    }

    /// Like VS Code: identifier characters, plus whatever the file's servers
    /// declare (`.` for Python, `:` only where the language uses `::`).
    fn is_completion_trigger(&self, _offset: usize, new_text: &str, cx: &mut App) -> bool {
        let Some(c) = new_text.chars().last() else {
            return false;
        };
        is_word_char(c) || !self.servers(cx, |caps| is_trigger_char(caps, c)).is_empty()
    }
}
