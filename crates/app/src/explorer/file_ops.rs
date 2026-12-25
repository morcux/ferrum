//! Creating, renaming, deleting, copying and moving files.

use super::*;

impl Explorer {
    /// Where a new entry goes: the selected folder, the folder of the selected
    /// file, or the root.
    fn target_dir(&self) -> PathBuf {
        let Some(sel) = self.selected.as_ref().filter(|p| p.starts_with(&self.root)) else {
            return self.root.clone();
        };
        if sel.is_dir() {
            sel.clone()
        } else {
            sel.parent().map_or(self.root.clone(), Path::to_path_buf)
        }
    }

    pub(super) fn start_edit(
        &mut self,
        kind: EditKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (dir, name) = match &kind {
            EditKind::Rename(path) => {
                let Some(parent) = path.parent() else { return };
                (
                    parent.to_path_buf(),
                    path.file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                )
            }
            _ => {
                let dir = self.target_dir();
                if dir != self.root {
                    self.expanded.insert(dir.clone());
                }
                (dir, String::new())
            }
        };
        self.root_open = true;
        let input = cx.new(|cx| {
            let mut s = InputState::new(window, cx);
            // rename: the name without its extension is selected, as in VS Code
            let stem = name.rfind('.').filter(|i| *i > 0).unwrap_or(name.len());
            s.set_value(name, window, cx);
            s.set_selected_range(0..stem, cx);
            s
        });
        let sub = cx.subscribe_in(
            &input,
            window,
            |this, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::PressEnter { .. } => this.commit_edit(window, cx),
                InputEvent::Change => {
                    if let Some(e) = &mut this.edit {
                        e.error = None;
                        cx.notify();
                    }
                }
                // clicking elsewhere drops the name being typed
                InputEvent::Blur => this.cancel_edit(false, window, cx),
                InputEvent::Focus => {}
            },
        );
        input.update(cx, |s, cx| s.focus(window, cx));
        let scroll_to = match &kind {
            EditKind::Rename(path) => path.clone(),
            _ => dir.join("\0new"),
        };
        self.edit = Some(Edit {
            kind,
            dir,
            input,
            error: None,
            _sub: sub,
        });
        self.rebuild();
        if let Some(ix) = self.rows.iter().position(|r| r.entry.path == scroll_to) {
            self.scroll.scroll_to_item(ix, ScrollStrategy::Center);
        }
        cx.notify();
    }

    pub(super) fn cancel_edit(
        &mut self,
        refocus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.edit.take().is_some() {
            self.rebuild();
            if refocus {
                window.focus(&self.focus, cx);
            }
            cx.notify();
        }
    }

    fn commit_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = &mut self.edit else { return };
        let name = edit
            .input
            .read(cx)
            .value()
            .trim()
            .trim_matches('/')
            .to_string();
        let unchanged = matches!(&edit.kind, EditKind::Rename(p) if p.file_name().is_some_and(|n| n.to_string_lossy() == name));
        if name.is_empty() || unchanged {
            return self.cancel_edit(true, window, cx);
        }
        let path = edit.dir.join(&name);
        let escapes = Path::new(&name)
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)));
        if escapes || path.symlink_metadata().is_ok() {
            edit.error = Some(if escapes {
                format!("The name {name} is not valid as a file or folder name.")
            } else {
                format!("A file or folder {name} already exists at this location.")
            });
            return cx.notify();
        }
        let event = match &edit.kind {
            EditKind::NewFile => ExplorerEvent::Create {
                path: path.clone(),
                dir: false,
            },
            EditKind::NewFolder => ExplorerEvent::Create {
                path: path.clone(),
                dir: true,
            },
            EditKind::Rename(from) => ExplorerEvent::Rename {
                from: from.clone(),
                to: path.clone(),
            },
        };
        self.edit = None;
        self.selected = Some(path);
        window.focus(&self.focus, cx);
        cx.emit(event);
        self.rebuild();
        cx.notify();
    }

    pub(super) fn rename_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self
            .selected
            .clone()
            .filter(|p| p.starts_with(&self.root) && *p != self.root)
        {
            self.start_edit(EditKind::Rename(path), window, cx);
        }
    }

    /// Asks (unless `explorer.confirmDelete` is off), then moves to the Trash.
    pub(super) fn delete_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self
            .selected
            .clone()
            .filter(|p| p.starts_with(&self.root) && *p != self.root)
        else {
            return;
        };
        let confirm = crate::vscode_theme::workbench(cx)
            .settings()
            .get("explorer.confirmDelete")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true);
        if !confirm {
            cx.emit(ExplorerEvent::Delete(path));
            return;
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let message = if path.is_dir() {
            format!("Are you sure you want to delete '{name}' and its contents?")
        } else {
            format!("Are you sure you want to delete '{name}'?")
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            &message,
            Some("You can restore it from the Trash."),
            &["Move to Trash", "Cancel"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |_, cx| cx.emit(ExplorerEvent::Delete(path)));
            }
        })
        .detach();
    }

    /// ⌘C / ⌘X: remembers the file for ⌘V and puts its path on the clipboard.
    pub(super) fn copy_selected(&mut self, cut: bool, cx: &mut Context<Self>) {
        let Some(path) = self.selected_entry() else {
            return;
        };
        let text = path.display().to_string();
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        cx.set_global(FileClipboard {
            paths: vec![path],
            cut,
            text,
        });
    }

    /// ⌘V: the files copied here, else files copied in Finder.
    pub(super) fn paste(&mut self, cx: &mut Context<Self>) {
        let dir = self.target_dir();
        let system = cx.read_from_clipboard();
        let ours = cx.try_global::<FileClipboard>().filter(|c| {
            system
                .as_ref()
                .and_then(|i| i.text())
                .is_some_and(|t| t == c.text)
        });
        if let Some(c) = ours {
            let (from, cut) = (c.paths.clone(), c.cut);
            if cut {
                // a cut file moves once; pasting again would find it gone
                cx.remove_global::<FileClipboard>();
            }
            cx.emit(ExplorerEvent::Paste { from, dir, cut });
            return;
        }
        let from: Vec<PathBuf> = system
            .iter()
            .flat_map(|i| i.entries().iter())
            .filter_map(|e| match e {
                ClipboardEntry::ExternalPaths(p) => Some(p.paths().to_vec()),
                _ => None,
            })
            .flatten()
            .collect();
        if !from.is_empty() {
            cx.emit(ExplorerEvent::Paste {
                from,
                dir,
                cut: false,
            });
        }
    }

    /// A drop on a folder row (or a file's folder, or the empty space).
    pub(super) fn drop_paths(
        &mut self,
        dir: PathBuf,
        paths: Vec<PathBuf>,
        cut: bool,
        cx: &mut Context<Self>,
    ) {
        // dropping where it already is does nothing
        let from: Vec<PathBuf> = paths
            .into_iter()
            .filter(|p| !(cut && p.parent() == Some(dir.as_path())) && *p != dir)
            .collect();
        if from.is_empty() {
            return;
        }
        self.selected = Some(dir.clone());
        if !self.expanded.contains(&dir) && dir != self.root {
            self.toggle(&dir);
        }
        cx.emit(ExplorerEvent::Paste { from, dir, cut });
        cx.notify();
    }
}
