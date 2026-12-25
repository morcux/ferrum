//! Helpers for workspaces with several git repositories.

use std::path::Path;
use std::rc::Rc;

pub fn repo_for<'a>(repos: &'a [Rc<git::Repo>], path: &Path) -> Option<&'a Rc<git::Repo>> {
    repos
        .iter()
        .filter(|r| path.starts_with(r.root()))
        .max_by_key(|r| r.root().as_os_str().len())
}

pub fn rel<'a>(repo: &git::Repo, path: &'a Path) -> Option<&'a Path> {
    path.strip_prefix(repo.root()).ok()
}
