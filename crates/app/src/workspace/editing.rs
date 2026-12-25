//! Editor decorations and commands: brackets, block cursor, comments, problems.

use super::*;

pub(super) fn line_starts(text: &str) -> Vec<usize> {
    std::iter::once(0)
        .chain(text.match_indices('\n').map(|(i, _)| i + 1))
        .collect()
}

impl Workspace {
    /// Draws vim's cursor for the mode: a solid block over the character in
    /// normal mode, the editor's thin caret in insert mode (and without vim).
    /// Visual modes show the selection itself.
    pub(super) fn sync_block_cursor(&self, editor: &Entity<EditorState>, cx: &mut App) {
        let Some(file) = self.files.iter().find(|f| &f.editor == editor) else {
            return;
        };
        let normal = self
            .vim
            .as_ref()
            .is_some_and(|v| v.engine.mode() == vim::Mode::Normal);
        let cell = normal.then(|| {
            let s = editor.read(cx);
            let p = s.selected_range().start;
            // the line break counts: an empty line gets a one-space block;
            // at the end of the document (the empty last line) there is no
            // character, and the empty cell is drawn one space wide there
            let len = s
                .value()
                .get(p..)
                .and_then(|t| t.chars().next())
                .map_or(0, char::len_utf8);
            p..p + len
        });
        let Some(cell) = cell else {
            file.block_drawn.borrow_mut().take();
            if !file.block_cursor.get_ranges(cx).is_empty()
                || !file.block_text.get_ranges(cx).is_empty()
            {
                file.block_cursor.clear(cx);
                file.block_text.clear(cx);
            }
            return;
        };
        // the editor's own caret and background colors, so the block matches the caret
        let (caret, background) = {
            use gpui_component::ActiveTheme as _;
            (cx.theme().caret, wb(cx, "editor.background"))
        };
        let current = (
            file.block_cursor.get_ranges(cx),
            file.block_text.get_ranges(cx),
        );
        let unchanged = file.block_drawn.borrow().as_ref().is_some_and(|d| {
            d.cell == cell && d.caret == caret && d.background == background && d.ranges == current
        });
        if unchanged {
            return;
        }
        file.block_cursor.set(
            vec![
                RangeDecoration::new(cell.clone())
                    .with_style(RangeDecorationStyle::Fill)
                    .with_color(caret),
            ],
            cx,
        );
        let style = HighlightStyle {
            color: Some(background),
            ..Default::default()
        };
        // no character to recolor in an empty cell
        let text = if cell.is_empty() {
            vec![]
        } else {
            vec![TextDecoration::new(cell.clone(), style)]
        };
        file.block_text.set(text, cx);
        let ranges = (
            file.block_cursor.get_ranges(cx),
            file.block_text.get_ranges(cx),
        );
        *file.block_drawn.borrow_mut() = Some(BlockDrawn {
            cell,
            caret,
            background,
            ranges,
        });
    }

    /// ⌘/: toggles line comments on the selected lines (VS Code's Toggle Line Comment).
    pub(super) fn toggle_line_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(file) = self.files.last() else {
            return;
        };
        let editor = file.editor.clone();
        if !editor.read(cx).focus_handle(cx).is_focused(window) {
            return;
        }
        let Some(style) = assets(cx)
            .language_id(&file.path)
            .and_then(|l| crate::comment::style(&l))
        else {
            return;
        };
        let (text, sel) = {
            let s = editor.read(cx);
            (s.value().to_string(), s.selected_range())
        };
        let Some(edit) = crate::comment::toggle(&text, sel.start..sel.end, style) else {
            return;
        };
        // out of visual mode, as after any vim operator on a selection
        let vim_block = self
            .vim
            .as_mut()
            .filter(|v| v.engine.mode() != vim::Mode::Insert)
            .map(|v| v.engine.reset())
            .is_some();
        editor.update(cx, |s, cx| {
            s.set_selected_range(edit.range, cx);
            s.replace(edit.text, window, cx);
            s.set_selected_range(edit.selection.clone(), cx);
        });
        if vim_block {
            crate::vim_mode::apply(
                &editor,
                vec![vim::Effect::Cursor(edit.selection.start)],
                window,
                cx,
            );
        }
        self.sync_block_cursor(&editor, cx);
        cx.notify();
    }

    /// Recompute git gutter marks for a file from its (possibly unsaved) buffer.
    /// Bracket pair colorization, once edits pause (the syntax tree is
    /// current by then, so brackets in strings and comments are skipped).
    pub(super) fn schedule_brackets(&mut self, ix: usize, cx: &mut Context<Self>) {
        let path = self.files[ix].path.clone();
        self.files[ix].brackets_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(60))
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(f) = this.files.iter().find(|f| f.path == path) else {
                    return;
                };
                let settings = vscode_theme::workbench(cx).settings();
                let enabled = settings
                    .get("editor.bracketPairColorization.enabled")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                if !enabled {
                    f.brackets.clear(cx);
                    return;
                }
                let colors = [
                    wb(cx, "editorBracketHighlight.foreground1"),
                    wb(cx, "editorBracketHighlight.foreground2"),
                    wb(cx, "editorBracketHighlight.foreground3"),
                ];
                let unexpected = wb(cx, "editorBracketHighlight.unexpectedBracket.foreground");
                let decorations: Vec<TextDecoration> = {
                    let s = f.editor.read(cx);
                    let text = s.value().to_string();
                    crate::brackets::colorize(&text, |i| {
                        matches!(
                            s.syntax_context_at(i),
                            gpui_component::input::SyntaxContext::Code
                        )
                    })
                    .into_iter()
                    .map(|(range, c)| {
                        let color = match c {
                            crate::brackets::Color::Level(d) => colors[d % colors.len()],
                            crate::brackets::Color::Unexpected => unexpected,
                        };
                        TextDecoration::new(
                            range,
                            HighlightStyle {
                                color: Some(color),
                                ..Default::default()
                            },
                        )
                    })
                    .collect()
                };
                f.brackets.set(decorations, cx);
            });
        }));
    }

    pub(super) fn peek_references_at(
        &mut self,
        path: &Path,
        pos: lsp::lsp_types::Position,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active().map(|f| f.path.as_path()) != Some(path) {
            self.open(path, window, cx);
        }
        if let Some(f) = self.active() {
            let text = f.editor.read(cx).value().to_string();
            let off = crate::formatter::offset_of(&text, pos);
            let e = f.editor.clone();
            if self
                .vim
                .as_ref()
                .is_some_and(|v| v.engine.mode() == vim::Mode::Normal)
            {
                crate::vim_mode::apply(&e, vec![vim::Effect::Cursor(off)], window, cx);
            } else {
                e.update(cx, |s, cx| s.set_selected_range(off..off, cx));
            }
        }
        self.peek_references(window, cx);
    }

    /// ⇧F12: references of the symbol under the cursor, in a peek panel.
    pub(super) fn peek_references(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(f) = self.files.last() else { return };
        let path = f.path.clone();
        let text = f.editor.read(cx).value().to_string();
        let offset = f.editor.read(cx).selected_range().start.min(text.len());
        // the identifier under the cursor, for the title
        let is_word = |c: char| c.is_alphanumeric() || c == '_';
        let start = text[..offset]
            .char_indices()
            .rev()
            .take_while(|(_, c)| is_word(*c))
            .last()
            .map_or(offset, |(i, _)| i);
        let end = text[offset..]
            .char_indices()
            .find(|(_, c)| !is_word(*c))
            .map_or(text.len(), |(i, _)| offset + i);
        let symbol = text[start..end].to_string();
        let pos = crate::formatter::utf16_position(&text, offset);
        let task = self.lsp.read(cx).references(&path, pos, cx);
        cx.spawn_in(window, async move |this, cx| {
            let locations = task.await.unwrap_or_default();
            let _ = this.update_in(cx, |this, window, cx| {
                if locations.is_empty() {
                    this.lsp.update(cx, |m, cx| {
                        m.status = Some(format!("No references found for '{symbol}'"));
                        cx.emit(LspEvent::Status);
                    });
                    return;
                }
                let buffers: Vec<(PathBuf, String)> = this
                    .files
                    .iter()
                    .map(|f| (f.path.clone(), f.editor.read(cx).value().to_string()))
                    .collect();
                let root = this.root.clone();
                let peek = cx
                    .new(|cx| ReferencesPeek::new(&root, symbol, locations, &buffers, window, cx));
                let sub =
                    cx.subscribe_in(
                        &peek,
                        window,
                        |this, _, ev: &PeekEvent, window, cx| match ev {
                            PeekEvent::Open(p, pos) => {
                                let (p, pos) = (p.clone(), *pos);
                                this.peek = None;
                                this.open_at(&p, pos, window, cx);
                            }
                            PeekEvent::Close => {
                                this.peek = None;
                                this.restore_focus(window, cx);
                                cx.notify();
                            }
                        },
                    );
                peek.update(cx, |p, cx| p.focus(window, cx));
                this.peek = Some((peek, sub));
                cx.notify();
            });
        })
        .detach();
    }

    /// F8 / ⇧F8: jump to the next/previous diagnostic in the file (wrapping).
    pub(super) fn goto_problem(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(f) = self.files.last() else { return };
        let editor = f.editor.clone();
        let text = editor.read(cx).value().to_string();
        let mut starts: Vec<usize> = self
            .lsp
            .read(cx)
            .diagnostics_for(&f.path)
            .iter()
            .map(|d| crate::formatter::offset_of(&text, d.range.start))
            .collect();
        if starts.is_empty() {
            return;
        }
        starts.sort_unstable();
        starts.dedup();
        let cur = editor.read(cx).selected_range().start;
        let target = if forward {
            starts
                .iter()
                .copied()
                .find(|&o| o > cur)
                .unwrap_or(starts[0])
        } else {
            starts
                .iter()
                .rev()
                .copied()
                .find(|&o| o < cur)
                .unwrap_or(*starts.last().unwrap())
        };
        if self
            .vim
            .as_ref()
            .is_some_and(|v| v.engine.mode() == vim::Mode::Normal)
        {
            crate::vim_mode::apply(&editor, vec![vim::Effect::Cursor(target)], window, cx);
        } else {
            editor.update(cx, |s, cx| s.set_selected_range(target..target, cx));
        }
        editor.update(cx, |s, cx| s.focus(window, cx));
        self.show_source(window, cx);
    }

    /// Pushes this file's diagnostics into its editor and refreshes counts.
    pub(super) fn apply_diagnostics(&mut self, path: &Path, cx: &mut Context<Self>) {
        let diags = self.lsp.read(cx).diagnostics_for(path);
        if let Some(f) = self.files.iter().find(|f| f.path == path) {
            let text = f.editor.read(cx).value().to_string();
            let wbc = vscode_theme::workbench(cx);
            let ruler: Vec<OverviewRulerDecoration> = diags
                .iter()
                .map(|d| {
                    let key = match d.severity {
                        Some(lsp::lsp_types::DiagnosticSeverity::WARNING) => {
                            "editorOverviewRuler.warningForeground"
                        }
                        Some(lsp::lsp_types::DiagnosticSeverity::INFORMATION)
                        | Some(lsp::lsp_types::DiagnosticSeverity::HINT) => {
                            "editorOverviewRuler.infoForeground"
                        }
                        _ => "editorOverviewRuler.errorForeground",
                    };
                    let a = crate::formatter::offset_of(&text, d.range.start);
                    let b = crate::formatter::offset_of(&text, d.range.end).max(a);
                    OverviewRulerDecoration::new(a..b)
                        .with_lane(OverviewRulerLane::Right)
                        .with_color(wbc.color(key))
                })
                .collect();
            f.problem_ruler.set(ruler, cx);
            f.editor.update(cx, |s, cx| {
                if let Some(set) = s.diagnostics_mut() {
                    set.clear();
                    set.extend(diags);
                }
                cx.notify();
            });
        }
        let problems = self.lsp.read(cx).problem_counts();
        self.explorer
            .update(cx, |e, cx| e.set_problems(problems, cx));
        cx.notify();
    }

    pub(super) fn fix_diagnostic(
        &mut self,
        editor: &Entity<EditorState>,
        d: &gpui_component::highlighter::DiagnosticEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(f) = self.files.iter().find(|f| f.editor == *editor) else {
            return;
        };
        let path = f.path.clone();
        let total = f.editor.read(cx).value().lines().count().max(1);
        let (first, last) = (
            d.diagnostic.range.start.line as usize + 1,
            d.diagnostic.range.end.line as usize + 1,
        );
        let context = (first.saturating_sub(5).max(1), (last + 5).min(total));
        let mention = crate::agent_input::mention_text(&path, &self.root, Some(context));
        let line = if first == last {
            format!("line {first}")
        } else {
            format!("lines {first}-{last}")
        };
        let source = d
            .source
            .as_ref()
            .map(|s| format!(" ({s})"))
            .unwrap_or_default();
        let text = format!(
            "Fix this problem{source} at {line}: {}\n{mention}",
            d.message
        );
        self.show_agent(cx);
        self.agent.update(cx, |a, cx| a.send_text(text, window, cx));
    }
}
