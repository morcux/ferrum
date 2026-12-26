//! Git integration for the editor: repo discovery, changed-files list (SCM
//! panel), and line diffs vs HEAD — including against an unsaved buffer, so
//! gutter markers update while typing.

use std::path::{Path, PathBuf};

use anyhow::Result;
use git2::{DiffOptions, Patch, Repository, Status, StatusOptions};

pub struct Repo {
    inner: Repository,
    root: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Added,
    Modified,
    Deleted,
    Renamed,
    TypeChange,
    Untracked,
    Conflicted,
}

/// One row in the SCM panel. A file can appear twice: staged and unstaged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileStatus {
    pub path: PathBuf,
    pub kind: ChangeKind,
    pub staged: bool,
}

impl FileStatus {
    /// Whether "stage all" takes this one: not a conflict (staging would mark
    /// it resolved) and not another repository inside this one (`inner/`).
    pub fn can_stage(&self) -> bool {
        !self.staged
            && self.kind != ChangeKind::Conflicted
            && !self.path.to_string_lossy().ends_with('/')
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    Context,
    Added,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: LineKind,
    /// 1-based line numbers; None on the side where the line doesn't exist.
    pub old_no: Option<u32>,
    pub new_no: Option<u32>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
    pub lines: Vec<DiffLine>,
}

/// Gutter marker for a range of lines in the *current* buffer (1-based, inclusive).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GutterMark {
    Added {
        start: u32,
        end: u32,
    },
    Modified {
        start: u32,
        end: u32,
    },
    /// Lines were removed just after `after` (0 = top of file).
    Removed {
        after: u32,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct BlameLine {
    pub sha: String,
    pub author: String,
    pub time: i64,
    pub summary: String,
}

impl Repo {
    /// Finds the repo containing `path` (walks up). Ok(None) if not in a repo.
    pub fn discover(path: impl AsRef<Path>) -> Result<Option<Self>> {
        match Repository::discover(path) {
            Ok(inner) => {
                let root = inner
                    .workdir()
                    .ok_or_else(|| anyhow::anyhow!("bare repositories are not supported"))?
                    .to_path_buf();
                Ok(Some(Self { inner, root }))
            }
            Err(e) if e.code() == git2::ErrorCode::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Like VS Code's repository detection: the repo containing `root` (if
    /// any) plus repos in subfolders up to `max_depth` levels deep, skipping
    /// `ignored` folder names. Sorted by path, deduplicated.
    pub fn discover_all(root: &Path, max_depth: usize, ignored: &[String]) -> Vec<Repo> {
        let mut found: Vec<Repo> = Vec::new();
        if let Ok(Some(r)) = Self::discover(root) {
            found.push(r);
        }
        fn scan(dir: &Path, depth: usize, max: usize, ignored: &[String], out: &mut Vec<Repo>) {
            if depth >= max {
                return;
            }
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            let mut dirs: Vec<PathBuf> = entries
                .flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .map(|e| e.path())
                .filter(|p| {
                    let name = p
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    name != ".git" && !ignored.contains(&name)
                })
                .collect();
            dirs.sort();
            for d in dirs {
                if d.join(".git").exists()
                    && let Ok(inner) = Repository::open(&d)
                    && let Some(wd) = inner.workdir()
                {
                    let root = wd.to_path_buf();
                    out.push(Repo { inner, root });
                }
                scan(&d, depth + 1, max, ignored, out);
            }
        }
        scan(root, 0, max_depth, ignored, &mut found);
        let mut seen = std::collections::HashSet::new();
        found.retain(|r| seen.insert(r.root.clone()));
        found.sort_by(|a, b| a.root.cmp(&b.root));
        found
    }

    /// Display name (folder name), like VS Code's repository label.
    pub fn name(&self) -> String {
        self.root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Current branch name, or short commit id when detached. None on an unborn branch.
    pub fn branch(&self) -> Option<String> {
        let head = self.inner.head().ok()?;
        if head.is_branch() {
            head.shorthand().ok().map(str::to_owned)
        } else {
            head.target().map(|oid| oid.to_string()[..7].to_owned())
        }
    }

    /// Changed files for the SCM panel.
    pub fn status(&self) -> Result<Vec<FileStatus>> {
        let mut opts = StatusOptions::new();
        opts.include_untracked(true)
            .recurse_untracked_dirs(true)
            .renames_head_to_index(true)
            .exclude_submodules(true);
        let statuses = self.inner.statuses(Some(&mut opts))?;

        let mut out = Vec::new();
        for e in statuses.iter() {
            let s = e.status();
            let path = PathBuf::from(String::from_utf8_lossy(e.path_bytes()).into_owned());
            let mut push = |kind, staged| {
                out.push(FileStatus {
                    path: path.clone(),
                    kind,
                    staged,
                })
            };

            if s.contains(Status::CONFLICTED) {
                let resolved = self.conflict_resolved(&path);
                push(
                    if resolved {
                        ChangeKind::Modified
                    } else {
                        ChangeKind::Conflicted
                    },
                    false,
                );
                continue;
            }
            if let Some(k) = index_kind(s) {
                push(k, true);
            }
            if let Some(k) = worktree_kind(s) {
                push(k, false);
            }
        }
        out.sort_by(|a, b| b.staged.cmp(&a.staged).then(a.path.cmp(&b.path)));
        Ok(out)
    }

    /// Whether a conflicted file was already merged by hand (or by Claude) and
    /// only `git add` is missing: no conflict markers are left in it. Where git
    /// writes no markers (one side deleted the file, binary files, the `merge`
    /// attribute), nothing tells, so it stays a conflict.
    fn conflict_resolved(&self, rel: &Path) -> bool {
        let both_sides = self
            .inner
            .index()
            .and_then(|index| index.conflict_get(rel))
            .is_ok_and(|c| c.our.is_some() && c.their.is_some());
        let default_merge = matches!(
            self.inner
                .get_attr_bytes(rel, "merge", git2::AttrCheckFlags::default())
                .map(git2::AttrValue::from_bytes),
            Ok(git2::AttrValue::Unspecified | git2::AttrValue::True)
        );
        both_sides
            && default_merge
            && std::fs::read(self.root.join(rel)).is_ok_and(|text| {
                !text.contains(&0)
                    && !text
                        .split(|b| *b == b'\n')
                        .any(|l| l.starts_with(b"<<<<<<<") || l.starts_with(b">>>>>>>"))
            })
    }

    /// File content at HEAD. None if the file is new or there is no HEAD yet.
    pub fn head_text(&self, rel_path: impl AsRef<Path>) -> Result<Option<String>> {
        Ok(self
            .head_blob(rel_path.as_ref())?
            .map(|b| String::from_utf8_lossy(b.content()).into_owned()))
    }

    /// Who last changed each line of `rel_path` (`current`: the unsaved buffer).
    /// Index 0 is line 1; `None` for lines that are not committed yet.
    pub fn blame(
        &self,
        rel_path: impl AsRef<Path>,
        current: Option<&str>,
    ) -> Result<Vec<Option<std::sync::Arc<BlameLine>>>> {
        let rel = rel_path.as_ref();
        let file = match self.inner.blame_file(rel, None) {
            Ok(b) => b,
            Err(e) if e.code() == git2::ErrorCode::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };
        let blame = match current {
            Some(text) => file.blame_buffer(text.as_bytes())?,
            None => file,
        };
        let mut commits: std::collections::HashMap<git2::Oid, std::sync::Arc<BlameLine>> =
            Default::default();
        let mut out = Vec::new();
        for hunk in blame.iter() {
            let id = hunk.final_commit_id();
            let info = if id.is_zero() {
                None
            } else if let Some(c) = commits.get(&id) {
                Some(c.clone())
            } else {
                let c = self.inner.find_commit(id)?;
                let line = std::sync::Arc::new(BlameLine {
                    sha: id.to_string(),
                    author: c.author().name().unwrap_or_default().to_string(),
                    time: c.time().seconds(),
                    summary: c.summary().ok().flatten().unwrap_or_default().to_string(),
                });
                commits.insert(id, line.clone());
                Some(line)
            };
            for _ in 0..hunk.lines_in_hunk() {
                out.push(info.clone());
            }
        }
        Ok(out)
    }

    /// Diff HEAD version of `rel_path` against `current` (e.g. the editor buffer).
    pub fn diff_buffer(&self, rel_path: impl AsRef<Path>, current: &str) -> Result<Vec<Hunk>> {
        let rel = rel_path.as_ref();
        let blob = self.head_blob(rel)?;
        let mut opts = DiffOptions::new();
        opts.context_lines(3);
        let patch = match &blob {
            Some(b) => Patch::from_blob_and_buffer(
                b,
                Some(rel),
                current.as_bytes(),
                Some(rel),
                Some(&mut opts),
            )?,
            // New file: diff against empty.
            None => Patch::from_buffers(
                b"",
                Some(rel),
                current.as_bytes(),
                Some(rel),
                Some(&mut opts),
            )?,
        };
        collect_hunks(&patch)
    }

    /// Unified patch (with `diff --git` headers) of HEAD vs `current`.
    /// `context` lines around changes; pass a large value for the full file.
    pub fn patch_for_buffer(
        &self,
        rel_path: impl AsRef<Path>,
        current: &str,
        context: u32,
    ) -> Result<String> {
        let rel = rel_path.as_ref();
        let blob = self.head_blob(rel)?;
        let mut opts = DiffOptions::new();
        opts.context_lines(context);
        let mut patch = match &blob {
            Some(b) => Patch::from_blob_and_buffer(
                b,
                Some(rel),
                current.as_bytes(),
                Some(rel),
                Some(&mut opts),
            )?,
            None => Patch::from_buffers(
                b"",
                Some(rel),
                current.as_bytes(),
                Some(rel),
                Some(&mut opts),
            )?,
        };
        let buf = patch.to_buf()?;
        Ok(String::from_utf8_lossy(&buf).into_owned())
    }

    /// Diff HEAD against the file on disk.
    pub fn diff_file(&self, rel_path: impl AsRef<Path>) -> Result<Vec<Hunk>> {
        let rel = rel_path.as_ref();
        let current = std::fs::read_to_string(self.root.join(rel)).unwrap_or_default();
        self.diff_buffer(rel, &current)
    }

    /// Whether a path (relative to root) is ignored by .gitignore & co.
    pub fn is_ignored(&self, rel_path: impl AsRef<Path>) -> bool {
        self.inner
            .is_path_ignored(rel_path.as_ref())
            .unwrap_or(false)
    }

    /// The index as it is on disk now. libgit2 keeps its own copy in memory,
    /// and writing an old one would undo what Claude or a terminal staged.
    fn fresh_index(&self) -> Result<git2::Index> {
        let mut index = self.inner.index()?;
        index.read(true)?;
        Ok(index)
    }

    /// `git add <path>` (also stages deletions).
    pub fn stage(&self, rel_path: impl AsRef<Path>) -> Result<()> {
        self.stage_files(&[rel_path.as_ref()])
    }

    /// `git add <paths>` in one index write (also stages deletions).
    pub fn stage_files(&self, rel_paths: &[impl AsRef<Path>]) -> Result<()> {
        let mut index = self.fresh_index()?;
        // a dangling symlink is still a file to add
        let (add, remove): (Vec<&Path>, Vec<&Path>) = rel_paths
            .iter()
            .map(AsRef::as_ref)
            .partition(|p| self.root.join(p).symlink_metadata().is_ok());
        // removals first: a deleted file may have become a folder
        for p in remove {
            index.remove_path(p)?;
        }
        for p in add {
            index.add_path(p)?;
        }
        index.write()?;
        Ok(())
    }

    /// `git reset`: nothing stays staged, the files are not touched.
    pub fn unstage_all(&self) -> Result<()> {
        match self.inner.head().ok().and_then(|h| h.peel_to_commit().ok()) {
            Some(commit) => {
                self.fresh_index()?;
                self.inner.reset_default(Some(commit.as_object()), ["*"])?
            }
            None => {
                let mut index = self.fresh_index()?;
                index.clear()?;
                index.write()?;
            }
        }
        Ok(())
    }

    /// `git restore --staged <path>`.
    pub fn unstage(&self, rel_path: impl AsRef<Path>) -> Result<()> {
        let rel = rel_path.as_ref();
        match self.inner.head().ok().and_then(|h| h.peel_to_commit().ok()) {
            Some(commit) => {
                self.fresh_index()?;
                self.inner.reset_default(Some(commit.as_object()), [rel])?
            }
            None => {
                let mut index = self.fresh_index()?;
                index.remove_path(rel)?;
                index.write()?;
            }
        }
        Ok(())
    }

    pub fn has_staged(&self) -> Result<bool> {
        Ok(self.status()?.iter().any(|f| f.staged))
    }

    /// `git add -A` for every change, untracked files included.
    pub fn stage_all(&self) -> Result<()> {
        let mut index = self.fresh_index()?;
        index.add_all(["*"], git2::IndexAddOption::DEFAULT, None)?;
        index.update_all(["*"], None)?;
        index.write()?;
        Ok(())
    }

    /// Commits the index with the user's configured name/email. Returns the short id.
    pub fn commit(&self, message: &str) -> Result<String> {
        let sig = self.inner.signature()?;
        let mut index = self.fresh_index()?;
        let tree = self.inner.find_tree(index.write_tree()?)?;
        let parent = self.inner.head().ok().and_then(|h| h.peel_to_commit().ok());
        let parents: Vec<&git2::Commit> = parent.iter().collect();
        let oid = self
            .inner
            .commit(Some("HEAD"), &sig, &sig, message, &tree, &parents)?;
        Ok(oid.to_string()[..7].to_owned())
    }

    fn head_blob(&self, rel: &Path) -> Result<Option<git2::Blob<'_>>> {
        let Ok(head) = self.inner.head() else {
            return Ok(None);
        };
        let tree = head.peel_to_tree()?;
        let entry = match tree.get_path(rel) {
            Ok(e) => e,
            Err(e) if e.code() == git2::ErrorCode::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        Ok(entry.to_object(&self.inner)?.into_blob().ok())
    }
}

/// Collapse hunks into gutter markers for the current buffer.
pub fn gutter_marks(hunks: &[Hunk]) -> Vec<GutterMark> {
    let mut marks = Vec::new();
    for h in hunks {
        let mut i = 0;
        let lines = &h.lines;
        while i < lines.len() {
            if lines[i].kind == LineKind::Context {
                i += 1;
                continue;
            }
            // A change block: consecutive removed/added lines.
            let mut removed = 0;
            let mut added: Vec<u32> = Vec::new();
            let mut last_new = lines[..i]
                .iter()
                .rev()
                .find_map(|l| l.new_no)
                .unwrap_or(h.new_start.saturating_sub(1));
            while i < lines.len() && lines[i].kind != LineKind::Context {
                match lines[i].kind {
                    LineKind::Removed => removed += 1,
                    LineKind::Added => {
                        let n = lines[i].new_no.unwrap_or(0);
                        added.push(n);
                        last_new = n;
                    }
                    LineKind::Context => unreachable!(),
                }
                i += 1;
            }
            marks.push(match (added.first(), added.last()) {
                (Some(&start), Some(&end)) if removed == 0 => GutterMark::Added { start, end },
                (Some(&start), Some(&end)) => GutterMark::Modified { start, end },
                _ => GutterMark::Removed { after: last_new },
            });
        }
    }
    marks
}

fn collect_hunks(patch: &Patch) -> Result<Vec<Hunk>> {
    let mut hunks = Vec::with_capacity(patch.num_hunks());
    for h in 0..patch.num_hunks() {
        let (hunk, n) = patch.hunk(h)?;
        let mut lines = Vec::with_capacity(n);
        for l in 0..n {
            let line = patch.line_in_hunk(h, l)?;
            let kind = match line.origin() {
                '+' => LineKind::Added,
                '-' => LineKind::Removed,
                ' ' => LineKind::Context,
                _ => continue, // "\ No newline at end of file" markers
            };
            let text = String::from_utf8_lossy(line.content())
                .trim_end_matches(['\n', '\r'])
                .to_owned();
            lines.push(DiffLine {
                kind,
                old_no: line.old_lineno(),
                new_no: line.new_lineno(),
                text,
            });
        }
        hunks.push(Hunk {
            old_start: hunk.old_start(),
            old_lines: hunk.old_lines(),
            new_start: hunk.new_start(),
            new_lines: hunk.new_lines(),
            lines,
        });
    }
    Ok(hunks)
}

fn index_kind(s: Status) -> Option<ChangeKind> {
    Some(if s.contains(Status::INDEX_NEW) {
        ChangeKind::Added
    } else if s.contains(Status::INDEX_MODIFIED) {
        ChangeKind::Modified
    } else if s.contains(Status::INDEX_DELETED) {
        ChangeKind::Deleted
    } else if s.contains(Status::INDEX_RENAMED) {
        ChangeKind::Renamed
    } else if s.contains(Status::INDEX_TYPECHANGE) {
        ChangeKind::TypeChange
    } else {
        return None;
    })
}

fn worktree_kind(s: Status) -> Option<ChangeKind> {
    Some(if s.contains(Status::WT_NEW) {
        ChangeKind::Untracked
    } else if s.contains(Status::WT_MODIFIED) {
        ChangeKind::Modified
    } else if s.contains(Status::WT_DELETED) {
        ChangeKind::Deleted
    } else if s.contains(Status::WT_RENAMED) {
        ChangeKind::Renamed
    } else if s.contains(Status::WT_TYPECHANGE) {
        ChangeKind::TypeChange
    } else {
        return None;
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// Repo with one commit containing a.txt = "one\ntwo\nthree\n".
    fn fixture() -> (tempfile::TempDir, Repo) {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repository::init(dir.path()).unwrap();
        fs::write(dir.path().join("a.txt"), "one\ntwo\nthree\n").unwrap();
        let mut idx = repo.index().unwrap();
        idx.add_path(Path::new("a.txt")).unwrap();
        idx.write().unwrap();
        let tree = repo.find_tree(idx.write_tree().unwrap()).unwrap();
        let sig = git2::Signature::now("t", "t@example.com").unwrap();
        repo.commit(Some("HEAD"), &sig, &sig, "init", &tree, &[])
            .unwrap();
        drop(tree);
        let r = Repo::discover(dir.path()).unwrap().unwrap();
        (dir, r)
    }

    #[test]
    fn blames_lines() {
        let (_d, r) = fixture();
        let b = r.blame("a.txt", None).unwrap();
        assert_eq!(b.len(), 3);
        assert_eq!(b[0].as_ref().unwrap().summary, "init");
        let b = r.blame("a.txt", Some("one\nNEW\ntwo\nthree\n")).unwrap();
        assert_eq!(b.len(), 4);
        assert!(b[1].is_none() && b[2].is_some());
        assert!(r.blame("missing.txt", None).unwrap().is_empty());
    }

    #[test]
    fn discovers_nested_repos() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["a", "b", "node_modules/c", "deep/x/y"] {
            let p = dir.path().join(name);
            std::fs::create_dir_all(&p).unwrap();
            Repository::init(&p).unwrap();
        }
        let names = |d| -> Vec<String> {
            Repo::discover_all(dir.path(), d, &["node_modules".into()])
                .iter()
                .map(|r| {
                    r.root()
                        .strip_prefix(dir.path().canonicalize().unwrap())
                        .or_else(|_| r.root().strip_prefix(dir.path()))
                        .unwrap()
                        .display()
                        .to_string()
                        .trim_end_matches('/')
                        .to_string()
                })
                .collect()
        };
        assert_eq!(names(1), vec!["a", "b"]);
        assert_eq!(names(3), vec!["a", "b", "deep/x/y"]);
    }

    #[test]
    fn discover_outside_repo() {
        let dir = tempfile::tempdir().unwrap();
        assert!(Repo::discover(dir.path()).unwrap().is_none());
    }

    #[test]
    fn status_lists_changes() {
        let (dir, repo) = fixture();
        fs::write(dir.path().join("a.txt"), "one\nTWO\nthree\n").unwrap();
        fs::write(dir.path().join("b.txt"), "new\n").unwrap();
        let st = repo.status().unwrap();
        assert!(st.contains(&FileStatus {
            path: "a.txt".into(),
            kind: ChangeKind::Modified,
            staged: false
        }));
        assert!(st.contains(&FileStatus {
            path: "b.txt".into(),
            kind: ChangeKind::Untracked,
            staged: false
        }));
        assert!(repo.branch().is_some());
    }

    #[test]
    fn buffer_diff_and_gutter() {
        let (_dir, repo) = fixture();
        // modify line 2, add a line at the end, unsaved buffer
        let hunks = repo
            .diff_buffer("a.txt", "one\nTWO\nthree\nfour\n")
            .unwrap();
        assert_eq!(hunks.len(), 1);
        let marks = gutter_marks(&hunks);
        assert_eq!(
            marks,
            vec![
                GutterMark::Modified { start: 2, end: 2 },
                GutterMark::Added { start: 4, end: 4 }
            ]
        );

        let hunks = repo.diff_buffer("a.txt", "one\nthree\n").unwrap();
        assert_eq!(gutter_marks(&hunks), vec![GutterMark::Removed { after: 1 }]);

        assert!(
            repo.diff_buffer("a.txt", "one\ntwo\nthree\n")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn stage_and_commit() {
        let (dir, repo) = fixture();
        fs::write(dir.path().join("a.txt"), "changed\n").unwrap();
        fs::write(dir.path().join(".gitignore"), "*.log\n").unwrap();
        fs::write(dir.path().join("x.log"), "").unwrap();
        assert!(repo.is_ignored("x.log") && !repo.is_ignored("a.txt"));
        repo.stage("a.txt").unwrap();
        assert!(repo.has_staged().unwrap());
        repo.unstage("a.txt").unwrap();
        assert!(!repo.has_staged().unwrap());
        repo.stage_all().unwrap();
        let mut cfg = git2::Repository::open(dir.path())
            .unwrap()
            .config()
            .unwrap();
        cfg.set_str("user.name", "t").unwrap();
        cfg.set_str("user.email", "t@example.com").unwrap();
        assert_eq!(repo.commit("msg").unwrap().len(), 7);
        assert!(repo.status().unwrap().is_empty());
    }

    /// Claude or a terminal stages and commits while the window is open.
    #[test]
    fn keeps_what_others_staged() {
        let (dir, repo) = fixture();
        let d = dir.path();
        let staged = || {
            let other = Repo::discover(d).unwrap().unwrap();
            let list = other.status().unwrap();
            let staged = list.into_iter().filter(|f| f.staged);
            staged
                .map(|f| f.path.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };
        for f in ["b", "c", "d", "e", "f"] {
            fs::write(d.join(f), f).unwrap();
        }
        repo.stage("b").unwrap();
        Repo::discover(d).unwrap().unwrap().stage("c").unwrap();
        repo.stage("d").unwrap();
        assert_eq!(staged(), ["b", "c", "d"]);

        Repo::discover(d).unwrap().unwrap().stage("e").unwrap();
        repo.unstage("b").unwrap();
        assert_eq!(staged(), ["c", "d", "e"]);

        let mut cfg = repo.inner.config().unwrap();
        cfg.set_str("user.name", "t").unwrap();
        cfg.set_str("user.email", "t@example.com").unwrap();
        Repo::discover(d).unwrap().unwrap().stage("f").unwrap();
        repo.commit("msg").unwrap();
        assert_eq!(staged(), [""; 0]);
        assert_eq!(repo.head_text("f").unwrap().as_deref(), Some("f"));
    }

    #[test]
    fn stages_and_unstages_everything_listed() {
        let (dir, repo) = fixture();
        let d = dir.path();
        fs::create_dir_all(d.join("app/[id]")).unwrap();
        fs::write(d.join("app/[id]/page.tsx"), "x").unwrap();
        fs::write(d.join("new.txt"), "x").unwrap();
        fs::remove_file(d.join("a.txt")).unwrap();
        // a repository inside this one is not this one's file
        let inner = Repository::init(d.join("inner")).unwrap();
        fs::write(d.join("inner/f.txt"), "x").unwrap();
        let sig = git2::Signature::now("t", "t@example.com").unwrap();
        let tree = inner
            .find_tree(inner.index().unwrap().write_tree().unwrap())
            .unwrap();
        inner
            .commit(Some("HEAD"), &sig, &sig, "init", &tree, &[])
            .unwrap();

        let listed = repo.status().unwrap();
        assert_eq!(
            listed.iter().filter(|f| !f.can_stage()).count(),
            1,
            "{listed:?}"
        );
        let paths: Vec<_> = listed
            .iter()
            .filter(|f| f.can_stage())
            .map(|f| &f.path)
            .collect();
        repo.stage_files(&paths).unwrap();
        let st = repo.status().unwrap();
        assert_eq!(st.iter().filter(|f| f.staged).count(), 3, "{st:?}");
        assert_eq!(st.len(), 4, "{st:?}");

        repo.unstage_all().unwrap();
        let st = repo.status().unwrap();
        assert!(st.iter().all(|f| !f.staged), "{st:?}");
        assert_eq!(st.len(), listed.len());
        assert!(!d.join("a.txt").exists() && d.join("new.txt").exists());
    }

    #[test]
    fn a_conflict_without_markers_is_a_plain_change() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let raw = Repository::init(d).unwrap();
        let sig = git2::Signature::now("t", "t@t").unwrap();
        let files = ["text.txt", "data.bin", "ours.lock"];
        let commit = |content: &str, parent: Option<git2::Oid>| {
            fs::write(d.join(".gitattributes"), "*.lock -merge\n").unwrap();
            fs::write(d.join("text.txt"), format!("{content}\n")).unwrap();
            fs::write(d.join("data.bin"), format!("\0{content}")).unwrap();
            fs::write(d.join("ours.lock"), format!("{content}\n")).unwrap();
            let mut index = raw.index().unwrap();
            index
                .add_all(["*"], git2::IndexAddOption::DEFAULT, None)
                .unwrap();
            index.write().unwrap();
            let tree = raw.find_tree(index.write_tree().unwrap()).unwrap();
            let parent = parent.map(|p| raw.find_commit(p).unwrap());
            let parents: Vec<_> = parent.iter().collect();
            raw.commit(None, &sig, &sig, "c", &tree, &parents).unwrap()
        };
        let base = commit("base", None);
        let theirs = commit("theirs", Some(base));
        let ours = commit("ours", Some(base));
        let ours = raw.find_object(ours, None).unwrap();
        raw.set_head_detached(ours.id()).unwrap();
        raw.reset(&ours, git2::ResetType::Hard, None).unwrap();
        let theirs = raw.find_annotated_commit(theirs).unwrap();
        raw.merge(&[&theirs], None, None).unwrap();

        let repo = Repo::discover(d).unwrap().unwrap();
        let kind = |name: &str| {
            let st = repo.status().unwrap();
            st.iter().find(|f| f.path == Path::new(name)).unwrap().kind
        };
        for f in files {
            assert_eq!(kind(f), ChangeKind::Conflicted, "{f}");
        }
        fs::write(d.join("text.txt"), "ours and theirs\n").unwrap();
        assert_eq!(kind("text.txt"), ChangeKind::Modified);
        assert_eq!(kind("data.bin"), ChangeKind::Conflicted);
        assert_eq!(kind("ours.lock"), ChangeKind::Conflicted);

        repo.stage("text.txt").unwrap();
        let st = repo.status().unwrap();
        let text = st.iter().find(|f| f.path == Path::new("text.txt")).unwrap();
        assert!(text.staged && text.kind == ChangeKind::Modified);

        fs::remove_file(d.join("data.bin")).unwrap();
        assert_eq!(kind("data.bin"), ChangeKind::Conflicted);
    }

    #[test]
    fn unstages_everything_before_the_first_commit() {
        let dir = tempfile::tempdir().unwrap();
        Repository::init(dir.path()).unwrap();
        fs::write(dir.path().join("a.txt"), "x").unwrap();
        let repo = Repo::discover(dir.path()).unwrap().unwrap();
        repo.stage_files(&["a.txt"]).unwrap();
        assert!(repo.has_staged().unwrap());
        repo.unstage_all().unwrap();
        assert!(!repo.has_staged().unwrap());
        assert!(dir.path().join("a.txt").exists());
    }

    #[test]
    fn patch_text() {
        let (_dir, repo) = fixture();
        let p = repo
            .patch_for_buffer("a.txt", "one\nTWO\nthree\n", 1000)
            .unwrap();
        assert!(p.starts_with("diff --git a/a.txt b/a.txt"), "{p}");
        assert!(p.contains("-two\n+TWO\n"));
        assert!(p.contains(" one\n") && p.contains(" three\n"));
    }

    #[test]
    fn new_file_is_all_added() {
        let (_dir, repo) = fixture();
        assert_eq!(repo.head_text("new.txt").unwrap(), None);
        let hunks = repo.diff_buffer("new.txt", "x\ny\n").unwrap();
        assert_eq!(
            gutter_marks(&hunks),
            vec![GutterMark::Added { start: 1, end: 2 }]
        );
    }
}
