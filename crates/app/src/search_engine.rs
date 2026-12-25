//! Find / replace in files, like VS Code's search: literal or regex,
//! match case, whole word, "files to include / exclude" globs, `.gitignore`
//! and `search.exclude` respected, open buffers searched instead of disk.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use globset::{Glob, GlobSet, GlobSetBuilder};
use regex::{Regex, RegexBuilder};

/// VS Code's `search.maxResults`.
pub const MAX_RESULTS: usize = 20_000;
/// Files bigger than this are skipped (VS Code skips huge files too).
const MAX_FILE: u64 = 20 * 1024 * 1024;
/// Preview text around a match is cut to this many bytes.
const PREVIEW: usize = 250;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Query {
    pub pattern: String,
    pub regex: bool,
    pub match_case: bool,
    pub whole_word: bool,
    /// comma-separated globs ("src, *.py")
    pub include: String,
    pub exclude: String,
}

#[derive(Clone, Debug)]
pub struct Match {
    /// 0-based line
    pub line: u32,
    /// UTF-16 column of the match start (LSP-style, for the cursor)
    pub character: u32,
    /// match in the whole file (bytes)
    pub range: Range<usize>,
    /// the line (cut around the match) and the match inside it
    pub preview: String,
    pub hit: Range<usize>,
}

#[derive(Clone, Debug)]
pub struct FileMatches {
    pub path: PathBuf,
    pub rel: String,
    pub matches: Vec<Match>,
}

pub struct Results {
    pub files: Vec<FileMatches>,
    pub total: usize,
    pub limit_hit: bool,
}

/// The query as a regex (literal text escaped, whole word = `\b…\b`).
pub fn build_regex(q: &Query) -> Result<Regex, String> {
    let mut pat = if q.regex {
        q.pattern.clone()
    } else {
        regex::escape(&q.pattern)
    };
    if q.whole_word {
        pat = format!(r"\b(?:{pat})\b");
    }
    RegexBuilder::new(&pat)
        .case_insensitive(!q.match_case)
        .multi_line(true)
        .build()
        .map_err(|e| {
            e.to_string()
                .lines()
                .last()
                .unwrap_or("invalid regex")
                .trim()
                .to_string()
        })
}

/// VS Code glob semantics: `foo` / `*.py` match anywhere (`**/foo`, and
/// everything under a folder named so); `./src` is relative to the root.
pub fn globs(list: &str) -> Option<GlobSet> {
    let mut b = GlobSetBuilder::new();
    let mut any = false;
    for p in list.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let p = p.trim_end_matches('/');
        let base = match p.strip_prefix("./") {
            Some(rel) => rel.to_string(),
            None if p.starts_with("**") || p.starts_with('/') => {
                p.trim_start_matches('/').to_string()
            }
            None => format!("**/{p}"),
        };
        for g in [base.clone(), format!("{base}/**")] {
            if let Ok(g) = Glob::new(&g) {
                b.add(g);
                any = true;
            }
        }
    }
    if any { b.build().ok() } else { None }
}

/// `search.exclude` + `files.exclude` from settings (enabled `true` entries)
/// joined with VS Code's defaults.
pub fn settings_excludes(settings: &serde_json::Value) -> String {
    let mut out: Vec<String> = [
        "**/node_modules",
        "**/bower_components",
        "**/*.code-search",
        "**/.git",
        "**/.svn",
        "**/.hg",
        "**/.DS_Store",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    for key in ["search.exclude", "files.exclude"] {
        if let Some(map) = settings.get(key).and_then(|v| v.as_object()) {
            for (glob, on) in map {
                if on.as_bool() == Some(true) {
                    out.push(glob.trim_end_matches("/**").to_string());
                } else if on.as_bool() == Some(false) {
                    let g = glob.trim_end_matches("/**");
                    out.retain(|x| x != g);
                }
            }
        }
    }
    out.join(",")
}

/// Bumped to cancel searches that are still running.
pub type Generation = Arc<AtomicU64>;

/// Searches `root`. `buffers` (open editors) win over the files on disk.
/// Stops early when `generation` no longer equals `gen`.
pub fn search(
    root: &Path,
    q: &Query,
    re: &Regex,
    default_excludes: &str,
    buffers: &[(PathBuf, String)],
    generation: &Generation,
    gen_id: u64,
) -> Results {
    let include = globs(&q.include);
    let exclude = globs(&format!("{default_excludes},{}", q.exclude));
    let mut results = Results {
        files: Vec::new(),
        total: 0,
        limit_hit: false,
    };
    let walker = ignore::WalkBuilder::new(root)
        .hidden(false)
        .git_ignore(true)
        .git_exclude(true)
        .build();
    for entry in walker.flatten() {
        if generation.load(Ordering::Relaxed) != gen_id {
            break;
        }
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let path = entry.path();
        let Ok(rel) = path.strip_prefix(root) else {
            continue;
        };
        if exclude.as_ref().is_some_and(|g| g.is_match(rel)) {
            continue;
        }
        if include.as_ref().is_some_and(|g| !g.is_match(rel)) {
            continue;
        }
        let text = match buffers.iter().find(|(p, _)| p == path) {
            Some((_, t)) => t.clone(),
            None => {
                if entry.metadata().is_ok_and(|m| m.len() > MAX_FILE) {
                    continue;
                }
                let Ok(bytes) = std::fs::read(path) else {
                    continue;
                };
                if bytes[..bytes.len().min(8192)].contains(&0) {
                    continue; // binary
                }
                match String::from_utf8(bytes) {
                    Ok(t) => t,
                    Err(_) => continue,
                }
            }
        };
        let matches = find_in_text(&text, re, MAX_RESULTS - results.total);
        if matches.is_empty() {
            continue;
        }
        results.total += matches.len();
        results.files.push(FileMatches {
            path: path.to_path_buf(),
            rel: rel.display().to_string(),
            matches,
        });
        if results.total >= MAX_RESULTS {
            results.limit_hit = true;
            break;
        }
    }
    results.files.sort_by(|a, b| a.rel.cmp(&b.rel));
    results
}

pub fn find_in_text(text: &str, re: &Regex, limit: usize) -> Vec<Match> {
    let mut out = Vec::new();
    let mut line_start = 0usize;
    let mut line_no = 0u32;
    let mut scanned = 0usize;
    for m in re.find_iter(text) {
        if out.len() >= limit {
            break;
        }
        if m.start() == m.end() {
            continue; // empty matches (e.g. `^`) are useless in a result list
        }
        // advance the line counter up to the match
        for (i, b) in text.as_bytes()[scanned..m.start()].iter().enumerate() {
            if *b == b'\n' {
                line_no += 1;
                line_start = scanned + i + 1;
            }
        }
        scanned = m.start();
        let line_end = text[line_start..]
            .find('\n')
            .map_or(text.len(), |i| line_start + i);
        let character = text[line_start..m.start()].encode_utf16().count() as u32;
        // preview: the line, trimmed, cut around the match
        let line = &text[line_start..line_end];
        let lead = line.len() - line.trim_start().len();
        let mut from = line_start + lead.min(m.start() - line_start);
        if m.start() - from > PREVIEW / 2 {
            from = floor_char(text, m.start() - PREVIEW / 3);
        }
        let to = ceil_char(
            text,
            (from + PREVIEW).min(line_end).max(m.end().min(line_end)),
        );
        let preview = text[from..to].trim_end().to_string();
        let hit =
            (m.start() - from).min(preview.len())..(m.end().min(to) - from).min(preview.len());
        out.push(Match {
            line: line_no,
            character,
            range: m.start()..m.end(),
            preview,
            hit,
        });
    }
    out
}

fn floor_char(s: &str, mut i: usize) -> usize {
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn ceil_char(s: &str, mut i: usize) -> usize {
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

/// Replaces every match in `text`. With a regex query `$1` / `${name}` refer
/// to groups (VS Code semantics); a literal query inserts the text as is.
pub fn replace_all(text: &str, re: &Regex, replacement: &str, regex: bool) -> String {
    if regex {
        re.replace_all(text, replacement).into_owned()
    } else {
        re.replace_all(text, regex::NoExpand(replacement))
            .into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(p: &str) -> Query {
        Query {
            pattern: p.into(),
            ..Default::default()
        }
    }

    #[test]
    fn literal_case_and_word() {
        let text = "Foo foo food\nbar FOO\n";
        let re = build_regex(&q("foo")).unwrap();
        let m = find_in_text(text, &re, 100);
        assert_eq!(m.len(), 4);
        assert_eq!((m[3].line, m[3].character), (1, 4));
        let re = build_regex(&Query {
            match_case: true,
            whole_word: true,
            ..q("foo")
        })
        .unwrap();
        let m = find_in_text(text, &re, 100);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].range, 4..7);
        // regex metacharacters are literal unless regex is on
        assert_eq!(
            find_in_text("a.b axb", &build_regex(&q("a.b")).unwrap(), 9).len(),
            1
        );
        assert_eq!(
            find_in_text(
                "a.b axb",
                &build_regex(&Query {
                    regex: true,
                    ..q("a.b")
                })
                .unwrap(),
                9
            )
            .len(),
            2
        );
    }

    #[test]
    fn preview_and_utf16_columns() {
        let text = "    let привіт = needle;\n";
        let m = find_in_text(text, &build_regex(&q("needle")).unwrap(), 9);
        assert_eq!(m[0].preview, "let привіт = needle;");
        assert_eq!(&m[0].preview[m[0].hit.clone()], "needle");
        assert_eq!(m[0].character, 17);
    }

    #[test]
    fn replaces_with_groups() {
        let re = build_regex(&Query {
            regex: true,
            ..q(r"(\w+)@(\w+)")
        })
        .unwrap();
        assert_eq!(replace_all("a@b c@d", &re, "$2@$1", true), "b@a d@c");
        let re = build_regex(&q("x")).unwrap();
        assert_eq!(replace_all("x y X", &re, "$1", false), "$1 y $1");
    }

    #[test]
    fn globs_like_vscode() {
        let g = globs("*.py, ./src/sub, node_modules").unwrap();
        assert!(g.is_match("a/b/c.py"));
        assert!(g.is_match("src/sub/x.rs"));
        assert!(!g.is_match("other/src/sub/x.rs"));
        assert!(g.is_match("web/node_modules/x/y.js"));
        assert!(!g.is_match("src/main.rs"));
        assert!(globs(" , ").is_none());
    }

    #[test]
    fn searches_a_tree() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(root.join("node_modules/x")).unwrap();
        std::fs::write(root.join("src/a.rs"), "fn needle() {}\n").unwrap();
        std::fs::write(root.join("src/b.py"), "needle = 1\nneedle\n").unwrap();
        std::fs::write(root.join("node_modules/x/i.js"), "needle").unwrap();
        std::fs::write(root.join("bin.dat"), b"needle\0\0").unwrap();
        let generation = Generation::default();
        let query = q("needle");
        let re = build_regex(&query).unwrap();
        let excludes = settings_excludes(&serde_json::json!({}));
        let r = search(root, &query, &re, &excludes, &[], &generation, 0);
        assert_eq!(
            r.files.iter().map(|f| f.rel.as_str()).collect::<Vec<_>>(),
            vec!["src/a.rs", "src/b.py"]
        );
        assert_eq!(r.total, 3);
        // open buffers win over disk
        let r = search(
            root,
            &query,
            &re,
            &excludes,
            &[(root.join("src/a.rs"), "nothing".into())],
            &generation,
            0,
        );
        assert_eq!(r.total, 2);
        // include filter
        let r = search(
            root,
            &Query {
                include: "*.rs".into(),
                ..query.clone()
            },
            &re,
            &excludes,
            &[],
            &generation,
            0,
        );
        assert_eq!(r.total, 1);
    }

    #[test]
    fn settings_toggle_defaults() {
        let s = settings_excludes(
            &serde_json::json!({"search.exclude": {"**/.venv/**": true, "**/node_modules": false}}),
        );
        assert!(s.contains("**/.venv"));
        assert!(!s.contains("**/node_modules"));
    }
}

#[cfg(test)]
mod live {
    use super::*;

    /// FERRUM_SEARCH_ROOT=~/projects/x cargo test -p app search_engine::live -- --ignored --nocapture
    #[test]
    #[ignore]
    fn speed() {
        let root = PathBuf::from(std::env::var("FERRUM_SEARCH_ROOT").expect("FERRUM_SEARCH_ROOT"));
        let q = Query {
            pattern: "import".into(),
            ..Default::default()
        };
        let re = build_regex(&q).unwrap();
        let t = std::time::Instant::now();
        let r = search(
            &root,
            &q,
            &re,
            &settings_excludes(&serde_json::json!({})),
            &[],
            &Generation::default(),
            0,
        );
        println!(
            "{} matches in {} files, limit {}, {:?}",
            r.total,
            r.files.len(),
            r.limit_hit,
            t.elapsed()
        );
    }
}
