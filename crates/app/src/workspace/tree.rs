//! What the explorer asks for: moving, pasting and deleting files.

use super::*;

impl Workspace {
    pub(super) fn on_explorer_event(
        &mut self,
        ev: &ExplorerEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match ev {
            ExplorerEvent::Open(p) => self.open(p, window, cx),
            ExplorerEvent::Remove(root) => {
                let roots = self
                    .linked_roots(cx)
                    .into_iter()
                    .filter(|r| r != root)
                    .collect();
                self.set_linked(roots, window, cx);
            }
            ExplorerEvent::Create { path, dir } => {
                // "a/b/c.rs" creates the folders on the way; never overwrites
                let made = if *dir {
                    std::fs::create_dir_all(path)
                } else {
                    path.parent()
                        .map_or(Ok(()), std::fs::create_dir_all)
                        .and_then(|_| {
                            std::fs::OpenOptions::new()
                                .write(true)
                                .create_new(true)
                                .open(path)
                                .map(drop)
                        })
                };
                match made {
                    Ok(()) => {
                        self.refresh_trees(Some(path), cx);
                        if !*dir {
                            self.open(path, window, cx);
                        }
                    }
                    Err(e) => self.fs_error(
                        &format!("Unable to create {}", path.display()),
                        &e.to_string(),
                        window,
                        cx,
                    ),
                }
            }
            ExplorerEvent::Rename { from, to } => {
                let renamed = self.move_path(from, to, window, cx);
                self.refresh_trees(renamed.is_ok().then_some(to), cx);
                if let Err(e) = renamed {
                    self.fs_error(
                        &format!("Unable to rename {}", from.display()),
                        &e.to_string(),
                        window,
                        cx,
                    );
                }
            }
            ExplorerEvent::Paste { from, dir, cut } => {
                self.paste_files(from, dir, *cut, window, cx)
            }
            ExplorerEvent::AddToChat(path) => {
                let mention = crate::agent_input::mention_text(path, &self.root, None);
                self.show_agent(cx);
                self.agent
                    .update(cx, |a, cx| a.insert_text(format!("{mention} "), window, cx));
            }
            ExplorerEvent::Delete(path) => match trash::delete(path) {
                Ok(()) => {
                    // unsaved changes go with the file: saving would bring it back
                    self.close_files_under(path, false, cx);
                    self.refresh_trees(None, cx);
                    self.restore_focus(window, cx);
                }
                Err(e) => self.fs_error(
                    &format!("Unable to delete {}", path.display()),
                    &e.to_string(),
                    window,
                    cx,
                ),
            },
        }
        cx.notify();
    }

    /// Closes the editors of `path` (a file, or a folder with its files) and
    /// returns their paths, oldest first. `save`: write unsaved changes first.
    /// Moves a file or folder; its open editors are saved, closed and
    /// reopened under the new path.
    fn move_path(
        &mut self,
        from: &Path,
        to: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> std::io::Result<()> {
        let open = self.close_files_under(from, true, cx);
        let moved = std::fs::rename(from, to);
        for p in &open {
            let p = match (&moved, p.strip_prefix(from)) {
                (Ok(()), Ok(rel)) if rel.as_os_str().is_empty() => to.to_path_buf(),
                (Ok(()), Ok(rel)) => to.join(rel),
                _ => p.clone(),
            };
            self.open(&p, window, cx);
        }
        moved
    }

    /// Paste / drop into `dir`: moves (`cut`) or copies; a copy next to the
    /// original gets VS Code's "name copy" name, a move never overwrites.
    fn paste_files(
        &mut self,
        from: &[PathBuf],
        dir: &Path,
        cut: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut last = None;
        let mut errors = Vec::new();
        for src in from {
            let Some(name) = src.file_name() else {
                continue;
            };
            if dir.starts_with(src) {
                errors.push(format!(
                    "Cannot put '{}' inside itself.",
                    name.to_string_lossy()
                ));
                continue;
            }
            let res = if cut {
                let to = dir.join(name);
                if to == *src {
                    continue;
                }
                if std::fs::symlink_metadata(&to).is_ok() {
                    Err(std::io::Error::new(
                        std::io::ErrorKind::AlreadyExists,
                        format!(
                            "'{}' already exists in the destination folder.",
                            name.to_string_lossy()
                        ),
                    ))
                } else {
                    self.move_path(src, &to, window, cx).map(|_| to)
                }
            } else {
                let to = files::copy_target(dir, name);
                files::copy_recursive(src, &to).map(|_| to)
            };
            match res {
                Ok(to) => last = Some(to),
                Err(e) => errors.push(format!("{}: {e}", src.display())),
            }
        }
        self.refresh_trees(last.as_deref(), cx);
        if !errors.is_empty() {
            let what = if cut { "move" } else { "copy" };
            self.fs_error(&format!("Unable to {what}"), &errors.join("\n"), window, cx);
        }
    }

    fn close_files_under(
        &mut self,
        path: &Path,
        save: bool,
        cx: &mut Context<Self>,
    ) -> Vec<PathBuf> {
        let mut closed = Vec::new();
        let mut ix = 0;
        while ix < self.files.len() {
            if !self.files[ix].path.starts_with(path) {
                ix += 1;
                continue;
            }
            if save {
                self.save_file(ix, cx);
            }
            let f = self.files.remove(ix); // dropping it cancels a pending autosave
            self.lsp.update(cx, |m, _| m.close(&f.path));
            closed.push(f.path);
        }
        if !closed.is_empty() {
            cx.defer(crate::session::save);
        }
        closed
    }

    /// Re-reads the trees after a change made here, selecting `reveal`.
    fn refresh_trees(&mut self, reveal: Option<&Path>, cx: &mut Context<Self>) {
        let trees = std::iter::once(self.explorer.clone())
            .chain(self.linked.iter().map(|(e, _)| e.clone()));
        for tree in trees.collect::<Vec<_>>() {
            tree.update(cx, |e, cx| {
                e.refresh(cx);
                if let Some(p) = reveal.filter(|p| p.starts_with(e.root())) {
                    e.reveal(p, cx);
                }
            });
        }
        self.refresh_git(cx);
    }

    fn fs_error(&self, message: &str, detail: &str, window: &mut Window, cx: &mut Context<Self>) {
        drop(window.prompt(PromptLevel::Critical, message, Some(detail), &["OK"], cx));
    }
}
