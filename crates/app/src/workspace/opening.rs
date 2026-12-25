//! Opening, previewing, reloading and closing files.

use super::*;

impl Workspace {
    pub(super) fn open(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        self.diff = None;
        self.sync_scm_active(cx);
        self.peek = None;
        self.image = None;
        self.doc = None;
        self.time = None;
        cx.defer(crate::session::save);
        self.state.touch_file(&self.root, path);
        self.state.save();
        if let Some(view) = crate::image_view::ImageView::load(path, cx) {
            let view = cx.new(|_| view);
            let name = view.read(cx).name();
            let h = view.read(cx).focus_handle();
            window.focus(&h, cx);
            self.image = Some((view, name));
            cx.notify();
            return;
        }
        if let Some(ix) = self.files.iter().position(|t| t.path == path) {
            let f = self.files.remove(ix);
            self.files.push(f);
            self.restore_focus(window, cx);
            cx.notify();
            return;
        }
        if let Some(kind) = crate::doc::kind_of(path) {
            self.open_doc(path, kind, window, cx);
            return;
        }
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            // not UTF-8
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                let kind = if is_csv(path) { Kind::Csv } else { Kind::Other };
                self.open_doc(path, kind, window, cx);
                return;
            }
            Err(_) => return,
        };
        let lang = files::language_for(path);
        // editor.wordWrap: VS Code default "off" -> long lines scroll horizontally
        let wrap = !matches!(
            vscode_theme::workbench(cx)
                .setting_str("editor.wordWrap")
                .unwrap_or("off"),
            "off"
        );
        let lang_id = assets(cx).language_id(path).unwrap_or_default();
        let indent =
            crate::indent::resolve(vscode_theme::workbench(cx).settings(), &lang_id, &text);
        let editor = cx.new(|cx| {
            let mut s = EditorState::new(window, cx)
                // ⌘F find / ⌥⌘F replace in this file (the editor's find widget)
                .searchable(true)
                .language(lang)
                .soft_wrap(wrap)
                .tab_size(TabSize {
                    tab_size: indent.tab_size,
                    hard_tabs: indent.hard_tabs,
                });
            s.set_value(text.clone(), window, cx);
            s
        });
        let gutter = editor.update(cx, |s, cx| {
            s.create_gutter_decorations_collection(vec![], cx)
        });
        let git_ruler = editor.update(cx, |s, cx| {
            s.create_overview_ruler_decorations_collection(vec![], cx)
        });
        let problem_ruler = editor.update(cx, |s, cx| {
            s.create_overview_ruler_decorations_collection(vec![], cx)
        });
        let block_cursor = editor.update(cx, |s, cx| {
            s.create_range_decorations_collection(vec![], cx)
        });
        // before the block cursor's: its recoloring of the character under it wins
        let brackets = editor.update(cx, |s, cx| s.create_decorations_collection(vec![], cx));
        let block_text = editor.update(cx, |s, cx| s.create_decorations_collection(vec![], cx));

        // Language servers (same ids as VS Code: "python", "go", ...)
        if let Some(lang_id) = assets(cx).language_id(path) {
            let repo_root =
                crate::repos::repo_for(&self.repos, path).map(|r| r.root().to_path_buf());
            self.lsp.update(cx, |m, cx| {
                m.open(path, &lang_id, &text, repo_root.as_deref(), cx)
            });
            let weak = cx.entity().downgrade();
            let open_location: OpenLocation = Rc::new(move |p, pos, window, cx| {
                let _ = weak.update(cx, |this, cx| this.open_at(&p, pos, window, cx));
            });
            let weak = cx.entity().downgrade();
            let peek_refs: OpenLocation = Rc::new(move |p, pos, window, cx| {
                let _ = weak.update(cx, |this, cx| this.peek_references_at(&p, pos, window, cx));
            });
            LspManager::attach(&self.lsp, &editor, path, open_location, peek_refs, cx);
        }

        let subs = vec![
            cx.subscribe_in(&editor, window, |this, editor, ev: &InputEvent, _, cx| {
                if let InputEvent::Change = ev
                    && let Some(ix) = this.files.iter().position(|t| &t.editor == editor)
                {
                    this.update_gutter(ix, cx);
                    this.schedule_autosave(ix, cx);
                    let path = this.files[ix].path.clone();
                    let text = editor.read(cx).value().to_string();
                    this.lsp.update(cx, |m, cx| m.change(&path, &text, cx));
                }
            }),
            // Re-render the status bar (Ln/Col) when the cursor moves, and move
            // vim's block cursor along (mouse clicks, go to definition, ...).
            cx.observe(&editor, |this, editor, cx| {
                this.sync_block_cursor(&editor, cx);
                cx.notify()
            }),
        ];
        self.files.push(OpenFile {
            path: path.to_path_buf(),
            editor: editor.clone(),
            gutter,
            git_ruler,
            problem_ruler,
            block_cursor,
            block_text,
            block_drawn: Default::default(),
            brackets,
            brackets_task: None,
            indent,
            saved: text,
            dirty: false,
            autosave: None,
            preview: None,
            previewing: false,
            _subs: subs,
        });
        let ix = self.files.len() - 1;
        self.update_gutter(ix, cx);
        self.apply_diagnostics(path, cx);
        editor.update(cx, |s, cx| s.focus(window, cx));
        if let Some(v) = &mut self.vim {
            v.engine.reset();
            crate::vim_mode::apply(&editor, vec![vim::Effect::Cursor(0)], window, cx);
        }
        self.sync_block_cursor(&editor, cx);
        if (is_markdown(path) && self.state.markdown_preview())
            || (is_csv(path) && self.state.csv_preview())
        {
            self.set_preview(true, window, cx);
        }
        cx.notify();
    }

    fn open_doc(&mut self, path: &Path, kind: Kind, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.root.clone();
        let view = cx.new(|cx| DocView::new(path, root, kind, window, cx));
        let sub = cx.subscribe_in(&view, window, |this, _, ev: &MarkdownEvent, window, cx| {
            this.on_preview_link(ev, window, cx)
        });
        let h = view.read(cx).focus_handle(cx);
        window.focus(&h, cx);
        self.doc = Some((view, sub));
        cx.notify();
    }

    fn on_preview_link(&mut self, ev: &MarkdownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let MarkdownEvent::Open(path, line) = ev;
        match line {
            Some(line) => {
                let pos = lsp::lsp_types::Position::new(line.saturating_sub(1), 0);
                self.open_at(path, pos, window, cx);
            }
            None => {
                self.open(path, window, cx);
                self.explorer.update(cx, |e, cx| e.reveal(path, cx));
            }
        }
    }

    /// Shows the active Markdown or CSV file rendered, or its source.
    fn set_preview(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.root.clone();
        let Some(f) = self.files.last_mut().filter(|f| has_preview(&f.path)) else {
            return;
        };
        f.previewing = on;
        if on && f.preview.is_none() {
            let (path, editor) = (f.path.clone(), f.editor.clone());
            f.preview = Some(if is_csv(&path) {
                Preview::Table(cx.new(|cx| TableView::for_editor(&path, editor, window, cx)))
            } else {
                let view = cx.new(|cx| MarkdownView::new(path, root, editor, cx));
                let sub =
                    cx.subscribe_in(&view, window, |this, _, ev: &MarkdownEvent, window, cx| {
                        this.on_preview_link(ev, window, cx)
                    });
                Preview::Markdown(view, sub)
            });
        }
        self.restore_focus(window, cx);
        cx.notify();
    }

    /// ⇧⌘V: preview <-> source. Files of this type opened later start the same way.
    pub(super) fn toggle_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // a diff, an image or a document covers the file: nothing to switch
        if self.time.is_some() || self.diff.is_some() || self.image.is_some() || self.doc.is_some()
        {
            return;
        }
        let Some(f) = self.active().filter(|f| has_preview(&f.path)) else {
            return;
        };
        let (on, csv) = (!f.previewing, is_csv(&f.path));
        self.peek = None;
        if csv {
            self.state.set_csv_preview(on);
        } else {
            self.state.set_markdown_preview(on);
        }
        self.state.save();
        self.set_preview(on, window, cx);
    }

    /// Going to a place in the text needs the source on screen.
    pub(super) fn show_source(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active().is_some_and(|f| f.previewing) {
            self.set_preview(false, window, cx);
        }
    }

    pub(super) fn reload_from_disk(
        &mut self,
        paths: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.lsp.update(cx, |m, _| m.files_changed(paths));
        for ix in 0..self.files.len() {
            if paths.contains(&self.files[ix].path) && !self.files[ix].dirty {
                self.schedule_brackets(ix, cx);
            }
        }
        for f in &mut self.files {
            if !paths.iter().any(|p| p == &f.path) || f.dirty {
                continue; // never clobber unsaved edits
            }
            // unchanged (e.g. our own save echoed by the watcher): nothing to do
            if let Ok(text) = std::fs::read_to_string(&f.path)
                && text != f.saved
            {
                // like VS Code: only the changed lines are replaced (one undo
                // step), the cursor and the lines on screen stay put
                let old = f.editor.read(cx).value().to_string();
                let edits = crate::formatter::text_edits(&old, &text);
                f.editor
                    .update(cx, |s, cx| s.apply_external_edits(edits, window, cx));
                // no Change event: tell the language servers ourselves, or
                // they keep checking the old text
                self.lsp.update(cx, |m, cx| m.change(&f.path, &text, cx));
                f.saved = text;
            }
        }
        if let Some((view, _)) = &self.doc
            && paths.contains(&view.read(cx).path)
        {
            view.update(cx, |v, cx| v.reload(window, cx));
        }
        self.explorer.update(cx, |e, cx| e.refresh(cx));
        self.refresh_git(cx);
    }

    /// Opens a file and puts the cursor at an LSP position (Go to Definition).
    pub(super) fn open_at(
        &mut self,
        path: &Path,
        pos: lsp::lsp_types::Position,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open(path, window, cx);
        self.show_source(window, cx);
        // (a document has no place to go to, and covers another file)
        if let Some(f) = self.files.last().filter(|f| f.path == path) {
            let e = f.editor.clone();
            e.update(cx, |s, cx| s.set_cursor_position(pos, window, cx));
        }
        self.explorer.update(cx, |e, cx| e.reveal(path, cx));
    }

    pub(super) fn on_close(
        &mut self,
        _: &CloseEditor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.terminal_visible && self.terminal.read(cx).has_focus(window, cx) {
            self.terminal.update(cx, |t, cx| t.kill_active(window, cx));
            cx.notify();
            return;
        }
        if self.time.is_some() {
            self.hide_time(window, cx);
            return;
        }
        if self.diff.take().is_some() || self.image.take().is_some() || self.doc.take().is_some() {
            self.sync_scm_active(cx);
            self.restore_focus(window, cx);
            cx.notify();
            return;
        }
        if let Some(ix) = self.files.len().checked_sub(1) {
            self.save_file(ix, cx);
            if let Some(f) = self.files.pop() {
                self.lsp.update(cx, |m, _| m.close(&f.path));
            }
            cx.defer(crate::session::save);
            self.restore_focus(window, cx);
            cx.notify();
        } else {
            // VS Code: ⌘W with no editor open closes the window (only this one)
            window.remove_window();
        }
    }

    /// ⇧⌘W: closes this window (other ferrum windows stay).
    pub(super) fn on_close_window(
        &mut self,
        _: &CloseWindow,
        window: &mut Window,
        _: &mut Context<Self>,
    ) {
        window.remove_window();
    }

    /// Key bindings live on the workspace, so focus must always be inside it:
    /// the active editor, or the workspace itself when no file is open.
    pub(super) fn restore_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(view) = &self.time {
            let h = view.read(cx).focus_handle();
            window.focus(&h, cx);
            return;
        }
        if let Some((view, _)) = &self.image {
            let h = view.read(cx).focus_handle();
            window.focus(&h, cx);
            return;
        }
        if let Some((view, _)) = &self.diff {
            view.update(cx, |v, cx| v.focus(window, cx));
            return;
        }
        if let Some((view, _)) = &self.doc {
            let h = view.read(cx).focus_handle(cx);
            window.focus(&h, cx);
            return;
        }
        match self.active() {
            Some(OpenFile {
                previewing: true,
                preview: Some(preview),
                ..
            }) => {
                let h = preview.focus_handle(cx);
                window.focus(&h, cx);
            }
            Some(f) => {
                let e = f.editor.clone();
                e.update(cx, |s, cx| s.focus(window, cx));
            }
            None => window.focus(&self.focus, cx),
        }
    }

    /// The file shown in the editor area (an editor, image or diff).
    pub(super) fn active_path(&self, cx: &App) -> Option<PathBuf> {
        if self.time.is_some() {
            return None;
        }
        if let Some((view, _)) = &self.diff {
            return Some(view.read(cx).path.clone());
        }
        if let Some((view, _)) = &self.image {
            return Some(view.read(cx).path.clone());
        }
        if let Some((view, _)) = &self.doc {
            return Some(view.read(cx).path.clone());
        }
        self.active().map(|f| f.path.clone())
    }

    pub(super) fn reopen_closed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let open: Vec<PathBuf> = self.files.iter().map(|f| f.path.clone()).collect();
        if let Some(p) = self
            .state
            .file_history(&self.root)
            .into_iter()
            .find(|p| !open.contains(p) && p.is_file())
        {
            self.open(&p, window, cx);
        }
    }
}
