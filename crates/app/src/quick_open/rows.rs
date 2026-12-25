//! Rows of the pickers that need no index: paths, folders, themes, lines.

use super::*;

/// Light themes, then dark ones (VS Code's grouping), fuzzy-filtered.
pub(super) fn theme_rows(themes: &[(String, bool)], q: &str) -> Vec<Row> {
    let mut out = Vec::new();
    for (dark, header) in [(false, "light themes"), (true, "dark themes")] {
        let mut first = true;
        for (name, _) in themes.iter().filter(|(_, d)| *d == dark) {
            let Some((_, hits)) = fuzzy::score(q, name) else {
                continue;
            };
            out.push(Row::Theme {
                name: name.clone(),
                hits,
                header: first.then_some(header),
            });
            first = false;
        }
    }
    out
}

/// `/abs`, `~/…` or `./rel` / `../rel`: a path rather than a fuzzy file name.
pub(super) fn is_path_query(q: &str) -> bool {
    q.starts_with('/')
        || q == "~"
        || q.starts_with("~/")
        || q.starts_with("./")
        || q.starts_with("../")
}

/// The typed path as an absolute one: `~` is home, `./` the workspace root.
fn expand_path(q: &str, root: &Path) -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_default();
    if q == "~" {
        return PathBuf::from(home);
    }
    if let Some(rest) = q.strip_prefix("~/") {
        return Path::new(&home).join(rest);
    }
    if q.starts_with("./") || q.starts_with("../") {
        return root.join(q);
    }
    PathBuf::from(q)
}

/// The path query's rows: the typed file itself, then the entries of the
/// folder being typed whose names match the last segment.
pub(super) fn path_rows(q: &str, root: &Path) -> Vec<Row> {
    let full = expand_path(q, root);
    // "dir/" or "~" lists the folder; "dir/na" lists dir filtered by "na"
    let (dir, needle) = if q.ends_with('/') || q == "~" {
        (full.clone(), String::new())
    } else {
        (
            full.parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| "/".into()),
            full.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
        )
    };
    // the folder as typed, so completions keep the user's `~` / `./`
    let typed_dir = if q.ends_with('/') {
        q.to_string()
    } else if q == "~" {
        "~/".to_string()
    } else {
        q[..q.rfind('/').map_or(0, |i| i + 1)].to_string()
    };
    let mut out = Vec::new();
    if full.is_file() {
        out.push(Row::File {
            path: full.clone(),
            rel: q.to_string(),
            hits: vec![],
            recent: false,
        });
    }
    let Ok(entries) = std::fs::read_dir(&dir) else {
        if out.is_empty() {
            out.push(Row::Message(format!("No such folder: {}", dir.display())));
        }
        return out;
    };
    let show_hidden = needle.starts_with('.');
    let mut scored: Vec<(i64, bool, String, PathBuf, Vec<usize>)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') && !show_hidden {
                return None;
            }
            let path = e.path();
            if path == full && full.is_file() {
                return None; // already the first row
            }
            let (score, hits) = if needle.is_empty() {
                (0, vec![])
            } else {
                fuzzy::score(&needle, &name)?
            };
            Some((score, path.is_dir(), name, path, hits))
        })
        .collect();
    // best match first; with nothing typed, folders first then by name
    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then(b.1.cmp(&a.1))
            .then_with(|| a.2.to_lowercase().cmp(&b.2.to_lowercase()))
    });
    let name_start = typed_dir.len();
    for (_, is_dir, name, path, hits) in scored.into_iter().take(MAX_ROWS) {
        let display = format!("{typed_dir}{name}");
        let hits = hits.into_iter().map(|h| h + name_start).collect();
        out.push(if is_dir {
            Row::Dir {
                path,
                display,
                name_start,
                hits,
            }
        } else {
            Row::File {
                path,
                rel: display,
                hits,
                recent: false,
            }
        });
    }
    if out.is_empty() {
        out.push(Row::Message(format!("No match in {}", dir.display())));
    }
    out
}

pub(super) fn folder_rows(folders: &[PathBuf], q: &str) -> Vec<Row> {
    let home = std::env::var("HOME").unwrap_or_default();
    let mut rows: Vec<(i64, usize, Row)> = folders
        .iter()
        .enumerate()
        .filter_map(|(order, p)| {
            let full = p.to_string_lossy();
            let display = match full.strip_prefix(&home) {
                Some(rest) if !home.is_empty() => format!("~{rest}"),
                _ => full.into_owned(),
            };
            let name_start = display.rfind('/').map_or(0, |i| i + 1);
            let (score, hits) = fuzzy::score(q, &display)?;
            Some((
                score,
                order,
                Row::Folder {
                    path: p.clone(),
                    display,
                    name_start,
                    hits,
                },
            ))
        })
        .collect();
    // empty query keeps recency order; otherwise best match first
    if !q.is_empty() {
        rows.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    }
    rows.into_iter().take(MAX_ROWS).map(|r| r.2).collect()
}

pub(super) fn goto_line_rows(q: &str) -> Vec<Row> {
    if q.is_empty() {
        return vec![Row::Message(
            "Type a line number to navigate to (e.g. :42 or :42:7).".into(),
        )];
    }
    let mut parts = q.split([':', ',']);
    let line = parts.next().and_then(|l| l.trim().parse::<u32>().ok());
    let col = parts.next().and_then(|c| c.trim().parse::<u32>().ok());
    match line {
        Some(l) if l > 0 => vec![Row::GotoLine {
            line: l,
            col,
            label: match col {
                Some(c) => format!("Go to line {l}, column {c}."),
                None => format!("Go to line {l}."),
            },
        }],
        _ => vec![Row::Message("Not a valid line number.".into())],
    }
}

#[cfg(test)]
mod path_tests {
    use super::{Row, is_path_query, path_rows};

    fn names(rows: &[Row]) -> Vec<String> {
        rows.iter()
            .map(|r| match r {
                Row::File { rel, .. } => rel.clone(),
                Row::Dir { display, .. } => format!("{display}/"),
                Row::Message(m) => format!("! {m}"),
                _ => "?".into(),
            })
            .collect()
    }

    #[test]
    fn path_queries_list_the_folder_being_typed() {
        assert!(is_path_query("/tmp/x"));
        assert!(is_path_query("~/x"));
        assert!(is_path_query("./src"));
        assert!(!is_path_query("src/main.rs"));

        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        std::fs::create_dir(d.join("shots")).unwrap();
        std::fs::write(d.join("review.png"), "").unwrap();
        std::fs::write(d.join("notes.md"), "").unwrap();
        std::fs::write(d.join(".hidden"), "").unwrap();
        let root = d.display().to_string();

        // a folder lists folders first, then files; hidden ones only on "."
        let all = names(&path_rows(&format!("{root}/"), d));
        assert_eq!(
            all,
            [
                format!("{root}/shots/"),
                format!("{root}/notes.md"),
                format!("{root}/review.png"),
            ]
        );
        // a partial name filters
        assert_eq!(
            names(&path_rows(&format!("{root}/rev"), d)),
            [format!("{root}/review.png")]
        );
        // an exact file comes first and is not repeated
        assert_eq!(
            names(&path_rows(&format!("{root}/review.png"), d)),
            [format!("{root}/review.png")]
        );
        // relative to the workspace keeps what was typed
        assert_eq!(names(&path_rows("./no", d)), ["./notes.md"]);
        assert!(names(&path_rows(&format!("{root}/.h"), d)).contains(&format!("{root}/.hidden")));
    }
}
