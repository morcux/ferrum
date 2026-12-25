//! Saving, autosave and the steps run on save (formatters, organize imports).

use super::*;

/// Byte ranges and what replaces them.
type TextEdits = Vec<(std::ops::Range<usize>, String)>;

impl Workspace {
    pub(super) fn schedule_autosave(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(delay) = self.autosave_delay else {
            return;
        };
        let path = self.files[ix].path.clone();
        self.files[ix].autosave = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let Ok(handle) = this.read_with(cx, |this, _| this.window_handle) else {
                return;
            };
            let _ = cx.update_window(handle, |_, window, cx| {
                let _ = this.update(cx, |this, cx| {
                    if let Some(ix) = this.files.iter().position(|f| f.path == path) {
                        this.before_save(ix, true, window, cx);
                        this.save_file(ix, cx);
                    }
                });
            });
        }));
    }

    /// VS Code's save participants (`files.trimTrailingWhitespace`,
    /// `files.trimFinalNewlines`, `files.insertFinalNewline`), applied to the
    /// buffer like an edit so the cursor and the view stay put. Auto save
    /// leaves the cursor's line alone.
    pub(super) fn before_save(
        &mut self,
        ix: usize,
        auto: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(f) = self.files.get(ix) else { return };
        let lang = assets(cx).language_id(&f.path);
        let opts = crate::save_participants::Options::from_settings(
            vscode_theme::workbench(cx).settings(),
            lang.as_deref(),
        );
        if !opts.any() {
            return;
        }
        let editor = f.editor.clone();
        let (old, cursor_line) = {
            let s = editor.read(cx);
            let text = s.value().to_string();
            let c = s.cursor().min(text.len());
            let line = text[..c].matches('\n').count();
            (text, auto.then_some(line))
        };
        let new = crate::save_participants::apply(&old, opts, cursor_line);
        if new != old {
            let path = f.path.clone();
            self.apply_replacements(&path, &old, vec![(0..old.len(), new)], window, cx);
        }
    }

    pub(super) fn save_file(&mut self, ix: usize, cx: &mut Context<Self>) {
        let f = &mut self.files[ix];
        let text = f.editor.read(cx).value().to_string();
        if text != f.saved && std::fs::write(&f.path, &text).is_ok() {
            f.saved = text;
            f.dirty = false;
            let path = f.path.clone();
            self.lsp.update(cx, |m, _| m.save(&path));
            if let Some(root) =
                crate::repos::repo_for(&self.repos, &path).map(|r| r.root().to_path_buf())
            {
                self.refresh_repo(&root, cx);
            }
        }
    }

    /// Save (from the palette; the key itself goes through `on_keystroke`):
    /// runs the user's keybindings.json chain for ⌘S in this language (e.g.
    /// ruff organize imports -> ruff format -> save), else a plain save.
    pub(super) fn on_save(&mut self, _: &Save, window: &mut Window, cx: &mut Context<Self>) {
        let Some(f) = self.files.last() else { return };
        let path = f.path.clone();
        let key = Keystroke::parse(if cfg!(target_os = "macos") {
            "cmd-s"
        } else {
            "ctrl-s"
        })
        .unwrap();
        match self
            .user_steps(&key, true, window, cx)
            .filter(|s| s.contains(&crate::formatter::Step::Save))
        {
            Some(steps) => self.run_steps(path, steps, window, cx),
            None => {
                let ix = self.files.len() - 1;
                self.before_save(ix, false, window, cx);
                self.save_file(ix, cx);
            }
        }
    }

    /// The steps keybindings.json binds to this key in the current context
    /// (`in_editor`: treat the editor as focused). Bindings whose commands
    /// ferrum doesn't have are passed over, so the key keeps its meaning.
    pub(super) fn user_steps(
        &self,
        key: &Keystroke,
        in_editor: bool,
        window: &Window,
        cx: &App,
    ) -> Option<Vec<crate::formatter::Step>> {
        if self.keybindings.is_empty() {
            return None;
        }
        let active = self.active();
        let when = crate::keymap::WhenContext {
            editor_focus: in_editor
                || active.is_some_and(|f| f.editor.read(cx).focus_handle(cx).is_focused(window)),
            terminal_focus: self.terminal.read(cx).has_focus(window, cx),
            lang: active
                .and_then(|f| assets(cx).language_id(&f.path))
                .unwrap_or_default(),
            filename: active
                .and_then(|f| f.path.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            vim_mode: self.vim.as_ref().map(|v| match v.engine.mode() {
                vim::Mode::Normal => "Normal",
                vim::Mode::Insert => "Insert",
                vim::Mode::Visual => "Visual",
                vim::Mode::VisualLine => "VisualLine",
            }),
        };
        crate::keymap::matching(&self.keybindings, key, &when).find_map(|b| {
            let ids: Vec<&'static str> = self.commands().iter().map(|c| c.id).collect();
            let steps: Vec<_> = b
                .commands
                .iter()
                .filter_map(|id| crate::formatter::step_for(id, |id| ids.contains(&id)))
                .collect();
            (!steps.is_empty()).then_some(steps)
        })
    }

    pub(super) fn run_steps(
        &mut self,
        path: PathBuf,
        steps: Vec<crate::formatter::Step>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::formatter::Step;
        cx.spawn_in(window, async move |this, cx| {
            for step in steps {
                if step == Step::Save {
                    let _ = this.update_in(cx, |this, window, cx| {
                        if let Some(ix) = this.files.iter().position(|f| f.path == path) {
                            this.before_save(ix, false, window, cx);
                            this.save_file(ix, cx);
                        }
                    });
                    continue;
                }
                if let Step::Command(id) = &step {
                    let _ = this.update_in(cx, |this, window, cx| this.run_command(id, window, cx));
                    continue;
                }
                let Ok(Some(task)) = this.update(cx, |this, cx| this.edits_task(&path, &step, cx))
                else {
                    continue;
                };
                match task.await {
                    Ok((snapshot, reps)) => {
                        let _ = this.update_in(cx, |this, window, cx| {
                            this.apply_replacements(&path, &snapshot, reps, window, cx)
                        });
                    }
                    Err(e) => eprintln!("[format] {e:#}"),
                }
            }
        })
        .detach();
    }

    /// Computes edits for a format / organize-imports step against the
    /// current buffer. Returns (buffer snapshot, replacements).
    fn edits_task(
        &self,
        path: &Path,
        step: &crate::formatter::Step,
        cx: &mut Context<Self>,
    ) -> Option<Task<anyhow::Result<(String, TextEdits)>>> {
        use crate::formatter::{self as fmt, Formatter, Step};
        let file = self.files.iter().find(|f| f.path == path)?;
        let text = file.editor.read(cx).value().to_string();
        let servers = self.lsp.read(cx).servers_for(path);
        let lang = assets(cx).language_id(path).unwrap_or_default();
        let settings = vscode_theme::workbench(cx).settings().clone();
        let path = path.to_path_buf();
        match step {
            Step::OrganizeImports { server, kind } => {
                let s = fmt::pick(&servers, *server, |c| c.code_action_provider.is_some())?.clone();
                let kind = *kind;
                Some(cx.background_executor().spawn(async move {
                    let edits = fmt::organize_imports(&s, &path, kind, &text).await?;
                    let reps = fmt::to_replacements(&text, &edits);
                    Ok((text, reps))
                }))
            }
            Step::Format { server } => {
                let formatter = server
                    .map(Formatter::Lsp)
                    .or_else(|| fmt::default_formatter(&settings, &lang));
                if formatter == Some(Formatter::Prettier) {
                    return Some(cx.background_executor().spawn(async move {
                        let new = fmt::prettier(&path, &text)?;
                        let reps = fmt::diff_replacement(&text, &new).into_iter().collect();
                        Ok((text, reps))
                    }));
                }
                let named = match formatter {
                    Some(Formatter::Lsp(n)) => fmt::pick(&servers, Some(n), |_| true),
                    _ => None,
                };
                let s = named
                    .or_else(|| {
                        fmt::pick(&servers, None, |c| c.document_formatting_provider.is_some())
                    })?
                    .clone();
                let mut options = fmt::formatting_options(&settings);
                options.tab_size = file.indent.tab_size as u32;
                options.insert_spaces = !file.indent.hard_tabs;
                Some(cx.background_executor().spawn(async move {
                    let edits = fmt::lsp_format(&s, &path, options).await?;
                    let reps = fmt::to_replacements(&text, &edits);
                    Ok((text, reps))
                }))
            }
            Step::Save | Step::Command(_) => None,
        }
    }

    pub(super) fn apply_replacements(
        &mut self,
        path: &Path,
        snapshot: &str,
        reps: Vec<(std::ops::Range<usize>, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(file) = self.files.iter().find(|f| f.path == path) else {
            return;
        };
        let editor = file.editor.clone();
        if reps.is_empty() || editor.read(cx).value().as_ref() != snapshot {
            return; // buffer changed while the server was working
        }
        // The result as a line diff (a formatter usually sends the whole
        // document back): like VS Code, unchanged lines keep their place, so
        // the cursor stays by its code and the view doesn't jump.
        let mut new = snapshot.to_string();
        let mut reps = reps;
        reps.sort_by(|a, b| b.0.start.cmp(&a.0.start).then(b.0.end.cmp(&a.0.end)));
        for (range, text) in reps {
            if range.end <= new.len()
                && new.is_char_boundary(range.start)
                && new.is_char_boundary(range.end)
            {
                new.replace_range(range, &text);
            }
        }
        let edits = crate::formatter::text_edits(snapshot, &new);
        if edits.is_empty() {
            return;
        }
        editor.update(cx, |s, cx| s.apply_external_edits(edits, window, cx));
        if self
            .vim
            .as_ref()
            .is_some_and(|v| v.engine.mode() == vim::Mode::Normal)
        {
            let c = editor.read(cx).selected_range().start;
            crate::vim_mode::apply(&editor, vec![vim::Effect::Cursor(c)], window, cx);
        }
        // apply_external_edits emits no Change: do what typing would
        if let Some(ix) = self.files.iter().position(|f| f.path == path) {
            self.update_gutter(ix, cx);
            self.schedule_autosave(ix, cx);
        }
        self.lsp.update(cx, |m, cx| m.change(path, &new, cx));
        cx.notify();
    }

    pub(super) fn run_editor_step(
        &mut self,
        step: crate::formatter::Step,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(f) = self.files.last() {
            let path = f.path.clone();
            self.run_steps(path, vec![step], window, cx);
        }
    }
}
