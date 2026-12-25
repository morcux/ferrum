//! Helpers for workspaces with several git repositories.

use std::path::Path;
use std::rc::Rc;

/// The innermost repository containing `path`.
pub fn repo_for<'a>(repos: &'a [Rc<git::Repo>], path: &Path) -> Option<&'a Rc<git::Repo>> {
    repos
        .iter()
        .filter(|r| path.starts_with(r.root()))
        .max_by_key(|r| r.root().as_os_str().len())
}

/// Repo-relative path, if `path` is inside `repo`.
pub fn rel<'a>(repo: &git::Repo, path: &'a Path) -> Option<&'a Path> {
    path.strip_prefix(repo.root()).ok()
}
