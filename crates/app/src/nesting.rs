//! VS Code `explorer.fileNesting.patterns`: groups related files under a parent
//! file in the Explorer (e.g. `foo.ts` -> `foo.js`, `foo.js.map`).
//!
//! Semantics follow VS Code: a parent pattern contains at most one `*`, whose
//! match is `${capture}`; child patterns may use `${capture}`, `${basename}`,
//! `${extname}`, `${dirname}` and `*` wildcards. Chains collapse onto the
//! topmost parent, so nesting is always one level deep.

use std::collections::HashMap;

use serde_json::Value;

#[derive(Default, Clone)]
pub struct Nester {
    rules: Vec<(String, Vec<String>)>,
}

impl Nester {
    /// From VS Code settings; empty unless `explorer.fileNesting.enabled` is true.
    pub fn from_settings(settings: &Value) -> Self {
        if settings
            .get("explorer.fileNesting.enabled")
            .and_then(Value::as_bool)
            != Some(true)
        {
            return Self::default();
        }
        Self::from_patterns(settings.get("explorer.fileNesting.patterns"))
    }

    pub fn from_patterns(patterns: Option<&Value>) -> Self {
        let rules = patterns
            .and_then(Value::as_object)
            .map(|o| {
                o.iter()
                    .filter_map(|(parent, children)| {
                        let kids = children
                            .as_str()?
                            .split(',')
                            .map(|c| c.trim().to_string())
                            .filter(|c| !c.is_empty())
                            .collect();
                        Some((parent.trim().to_string(), kids))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self { rules }
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// For sibling file names in `dirname`, returns parent -> nested children.
    pub fn nest(&self, dirname: &str, files: &[String]) -> HashMap<String, Vec<String>> {
        let mut parent_of: HashMap<&str, &str> = HashMap::new();
        if self.rules.is_empty() {
            return HashMap::new();
        }
        for parent in files {
            for (pat, kids) in &self.rules {
                let Some(capture) = match_parent(pat, parent) else {
                    continue;
                };
                let (basename, extname) = split_ext(parent);
                for kid in kids {
                    let glob = kid
                        .replace("${capture}", &capture)
                        .replace("${basename}", basename)
                        .replace("${extname}", extname)
                        .replace("${dirname}", dirname);
                    for f in files {
                        if f != parent
                            && !parent_of.contains_key(f.as_str())
                            && glob_match(&glob, f)
                        {
                            parent_of.insert(f, parent);
                        }
                    }
                }
            }
        }
        // Resolve chains (a.ts -> a.js -> a.js.map) to the topmost parent.
        let mut out: HashMap<String, Vec<String>> = HashMap::new();
        for &child in parent_of.keys() {
            let mut top = parent_of[child];
            let mut guard = 0;
            while let Some(&p) = parent_of.get(top) {
                if p == child || guard > 16 {
                    break;
                }
                top = p;
                guard += 1;
            }
            if top != child {
                out.entry(top.to_string())
                    .or_default()
                    .push(child.to_string());
            }
        }
        for v in out.values_mut() {
            v.sort_by_key(|s| s.to_lowercase());
        }
        out
    }
}

/// Matches a parent pattern with at most one `*`; returns the `*` capture.
fn match_parent(pat: &str, name: &str) -> Option<String> {
    match pat.split_once('*') {
        None => (pat.eq_ignore_ascii_case(name)).then(String::new),
        Some((pre, post)) => {
            let lower = name.to_lowercase();
            (name.len() >= pre.len() + post.len()
                && lower.starts_with(&pre.to_lowercase())
                && lower.ends_with(&post.to_lowercase()))
            .then(|| name[pre.len()..name.len() - post.len()].to_string())
        }
    }
}

fn split_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i + 1..]),
        _ => (name, ""),
    }
}

/// `*` matches any run of characters (case-insensitive, like VS Code on macOS).
fn glob_match(glob: &str, name: &str) -> bool {
    let g = glob.to_lowercase();
    let n = name.to_lowercase();
    let parts: Vec<&str> = g.split('*').collect();
    if parts.len() == 1 {
        return g == n;
    }
    let mut rest = n.as_str();
    let first = parts[0];
    if !rest.starts_with(first) {
        return false;
    }
    rest = &rest[first.len()..];
    let last = parts[parts.len() - 1];
    for mid in &parts[1..parts.len() - 1] {
        match rest.find(mid) {
            Some(i) => rest = &rest[i + mid.len()..],
            None => return false,
        }
    }
    rest.ends_with(last)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn nester() -> Nester {
        Nester::from_patterns(Some(&json!({
            "*.ts": "${capture}.js",
            "*.js": "${capture}.js.map, ${capture}.min.js, ${capture}.d.ts",
            "package.json": "package-lock.json, yarn.lock, pnpm-lock.yaml",
            "tsconfig.json": "tsconfig.*.json",
            "*.db": "${capture}.${extname}-*",
        })))
    }

    fn files(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn nests_like_vscode() {
        let n = nester().nest(
            "src",
            &files(&[
                "a.ts",
                "a.js",
                "a.js.map",
                "a.d.ts",
                "package.json",
                "yarn.lock",
                "tsconfig.json",
                "tsconfig.build.json",
                "data.db",
                "data.db-wal",
                "lonely.js.map",
            ]),
        );
        // chain a.ts -> a.js -> a.js.map collapses onto a.ts
        assert_eq!(n["a.ts"], vec!["a.d.ts", "a.js", "a.js.map"]);
        assert!(!n.contains_key("a.js"));
        assert_eq!(n["package.json"], vec!["yarn.lock"]);
        assert_eq!(n["tsconfig.json"], vec!["tsconfig.build.json"]);
        assert_eq!(n["data.db"], vec!["data.db-wal"]);
        assert!(!n.values().flatten().any(|c| c == "lonely.js.map"));
    }

    #[test]
    fn disabled_unless_enabled() {
        let s = json!({"explorer.fileNesting.patterns": {"*.ts": "${capture}.js"}});
        assert!(Nester::from_settings(&s).is_empty());
        let s = json!({"explorer.fileNesting.enabled": true, "explorer.fileNesting.patterns": {"*.ts": "${capture}.js"}});
        assert!(!Nester::from_settings(&s).is_empty());
    }
}
