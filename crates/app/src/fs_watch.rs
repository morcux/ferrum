//! Watches the project folder (FSEvents on macOS) so changes made outside
//! ferrum — a terminal, `git init`/`checkout`, another editor — show up like
//! in VS Code: open files reload, the tree and Source Control refresh.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use notify::{RecommendedWatcher, RecursiveMode, Watcher as _};
use tokio::sync::mpsc;

/// Folders whose churn (build output, deps) should not refresh the tree.
const NOISY: &[&str] = &[
    "target",
    "node_modules",
    ".venv",
    "venv",
    "__pycache__",
    ".mypy_cache",
    ".ruff_cache",
    ".pytest_cache",
    "dist",
    "build",
];

pub struct Watch {
    _watcher: RecommendedWatcher,
    rx: mpsc::UnboundedReceiver<PathBuf>,
}

/// What changed during one debounce window.
#[derive(Default, Debug)]
pub struct Batch {
    /// Ordinary files/folders (not inside `.git` or noisy folders).
    pub paths: Vec<PathBuf>,
    /// Something inside a `.git` directory changed (index, HEAD, refs…).
    pub git: bool,
    /// A `.git` directory itself appeared or vanished (new / deleted repo).
    pub repos: bool,
    /// Packages changed in a virtualenv (`pip install`, `uv sync`...), or
    /// one was created or removed.
    pub python_env: bool,
}

pub fn watch(root: &Path) -> Option<Watch> {
    let (tx, rx) = mpsc::unbounded_channel();
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        if let Ok(ev) = res {
            for p in ev.paths {
                let _ = tx.send(p);
            }
        }
    })
    .ok()?;
    watcher.watch(root, RecursiveMode::Recursive).ok()?;
    Some(Watch {
        _watcher: watcher,
        rx,
    })
}

impl Watch {
    /// Waits for changes, then collects everything that arrives within a
    /// short quiet period. `None` when the watcher is gone.
    pub async fn next(&mut self, timer: impl Fn(Duration) -> gpui::Task<()>) -> Option<Batch> {
        let first = self.rx.recv().await?;
        let mut all = BTreeSet::from([first]);
        timer(Duration::from_millis(250)).await;
        while let Ok(p) = self.rx.try_recv() {
            all.insert(p);
        }
        Some(classify(all))
    }
}

fn classify(paths: BTreeSet<PathBuf>) -> Batch {
    let mut b = Batch::default();
    for p in paths {
        let comps: Vec<_> = p
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        if let Some(i) = comps.iter().position(|c| c == ".git") {
            b.git = true;
            // `<repo>/.git` itself, or its HEAD (written by `git init`)
            if i + 1 >= comps.len() || (i + 2 == comps.len() && comps[i + 1] == "HEAD") {
                b.repos = true;
            }
            continue;
        }
        b.python_env |= in_python_env(&comps);
        if comps.iter().any(|c| NOISY.contains(&c.as_str())) {
            continue;
        }
        b.paths.push(p);
    }
    b
}

/// `<venv>/pyvenv.cfg` or anything under `<venv>/**/site-packages`, except
/// the bytecode Python writes there when the project merely runs.
fn in_python_env(comps: &[String]) -> bool {
    let Some(i) = comps
        .iter()
        .position(|c| crate::servers::VENV_DIRS.contains(&c.as_str()))
    else {
        return false;
    };
    let rest = &comps[i + 1..];
    if rest.iter().any(|c| c == "__pycache__") {
        return false;
    }
    rest.iter().any(|c| c == "site-packages") || rest == ["pyvenv.cfg"]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies() {
        let b = classify(BTreeSet::from([
            PathBuf::from("/p/src/a.rs"),
            PathBuf::from("/p/.git/index"),
            PathBuf::from("/p/target/debug/x"),
        ]));
        assert_eq!(b.paths, vec![PathBuf::from("/p/src/a.rs")]);
        assert!(b.git && !b.repos);
        let b = classify(BTreeSet::from([PathBuf::from("/p/sub/.git/HEAD")]));
        assert!(b.repos && !b.python_env);
        let venv = |p: &str| classify(BTreeSet::from([PathBuf::from(p)]));
        let b = venv("/p/.venv/lib/python3.13/site-packages/requests/__init__.py");
        assert!(b.python_env && b.paths.is_empty());
        assert!(venv("/p/venv/pyvenv.cfg").python_env);
        // running the project compiles bytecode: not a package change
        assert!(
            !venv("/p/.venv/lib/python3.13/site-packages/requests/__pycache__/api.cpython-313.pyc")
                .python_env
        );
        assert!(!venv("/p/.venv/bin/python").python_env);
        assert!(!venv("/p/.env").python_env);
    }
}
