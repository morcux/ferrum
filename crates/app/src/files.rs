//! File helpers.

use std::path::Path;

/// Language name for the editor's highlighter, from the file extension.
pub fn language_for(path: &Path) -> String {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    match name {
        "Makefile" | "makefile" => return "make".into(),
        "Dockerfile" => return "bash".into(),
        _ => {}
    }
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "" => "text".into(),
        "mjs" | "cjs" | "jsx" => "javascript".into(),
        "zsh" => "bash".into(),
        "htm" => "html".into(),
        "hcl" | "tf" => "text".into(),
        ext => ext.to_lowercase(),
    }
}

/// Shows `path` in Finder (selected), or its folder in the file manager.
pub fn reveal_in_os(path: &std::path::Path) {
    let spawned = if cfg!(target_os = "macos") {
        std::process::Command::new("open")
            .arg("-R")
            .arg(path)
            .spawn()
    } else {
        let dir = if path.is_dir() {
            path
        } else {
            path.parent().unwrap_or(path)
        };
        std::process::Command::new("xdg-open").arg(dir).spawn()
    };
    if let Ok(mut child) = spawned {
        std::thread::spawn(move || child.wait());
    }
}

/// Opens `path` in the app the system has for its type.
pub fn open_default(path: &Path) {
    let program = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    if let Ok(mut child) = std::process::Command::new(program).arg(path).spawn() {
        std::thread::spawn(move || child.wait());
    }
}

/// Where a copy of `name` goes in `dir`: the name itself, else VS Code's
/// "name copy.ext", "name copy 2.ext", ...
pub fn copy_target(dir: &std::path::Path, name: &std::ffi::OsStr) -> std::path::PathBuf {
    let first = dir.join(name);
    if !first.exists() && std::fs::symlink_metadata(&first).is_err() {
        return first;
    }
    let p = std::path::Path::new(name);
    let stem = p
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = p
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    (1..)
        .map(|n| {
            let suffix = if n == 1 {
                " copy".to_string()
            } else {
                format!(" copy {n}")
            };
            dir.join(format!("{stem}{suffix}{ext}"))
        })
        .find(|c| std::fs::symlink_metadata(c).is_err())
        .unwrap_or(first)
}

/// Copies a file or a folder tree; symlinks are copied as links.
pub fn copy_recursive(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(from)?;
    if meta.file_type().is_symlink() {
        let target = std::fs::read_link(from)?;
        #[cfg(unix)]
        return std::os::unix::fs::symlink(target, to);
        #[cfg(not(unix))]
        return std::fs::copy(from, to).map(drop);
    }
    if meta.is_dir() {
        std::fs::create_dir(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy_recursive(&entry.path(), &to.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        std::fs::copy(from, to).map(drop)
    }
}

#[cfg(test)]
mod copy_tests {
    use super::{copy_recursive, copy_target};

    #[test]
    fn copies_get_vscode_names_and_trees_copy_whole() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        std::fs::write(d.join("a.txt"), "x").unwrap();
        assert_eq!(copy_target(d, "b.txt".as_ref()), d.join("b.txt"));
        assert_eq!(copy_target(d, "a.txt".as_ref()), d.join("a copy.txt"));
        std::fs::write(d.join("a copy.txt"), "x").unwrap();
        assert_eq!(copy_target(d, "a.txt".as_ref()), d.join("a copy 2.txt"));

        std::fs::create_dir_all(d.join("src/inner")).unwrap();
        std::fs::write(d.join("src/inner/f.rs"), "fn main() {}").unwrap();
        let to = copy_target(d, "src".as_ref());
        assert_eq!(to, d.join("src copy"));
        copy_recursive(&d.join("src"), &to).unwrap();
        assert_eq!(
            std::fs::read_to_string(d.join("src copy/inner/f.rs")).unwrap(),
            "fn main() {}"
        );
    }
}
