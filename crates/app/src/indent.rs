//! Indentation like VS Code: `editor.tabSize` / `editor.insertSpaces` with
//! `[lang]` overrides and language defaults (Go, Makefile use tabs), then
//! `editor.detectIndentation` (default on) guesses from the file's content.

use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Indent {
    pub tab_size: usize,
    pub hard_tabs: bool,
}

impl Indent {
    /// Status bar label: "Spaces: 4" / "Tab Size: 4".
    pub fn label(&self) -> String {
        if self.hard_tabs {
            format!("Tab Size: {}", self.tab_size)
        } else {
            format!("Spaces: {}", self.tab_size)
        }
    }
}

fn setting<'a>(settings: &'a Value, lang: &str, key: &str) -> Option<&'a Value> {
    settings
        .get(format!("[{lang}]"))
        .and_then(|o| o.get(key))
        .or_else(|| settings.get(key))
}

/// VS Code's built-in/extension language defaults (`configurationDefaults`).
fn language_default_tabs(lang: &str) -> bool {
    matches!(lang, "go" | "go.mod" | "go.work" | "makefile")
}

pub fn resolve(settings: &Value, lang: &str, text: &str) -> Indent {
    let tab_size = setting(settings, lang, "editor.tabSize")
        .and_then(Value::as_u64)
        .unwrap_or(4)
        .clamp(1, 16) as usize;
    let insert_spaces = settings
        .get(format!("[{lang}]"))
        .and_then(|o| o.get("editor.insertSpaces"))
        .and_then(Value::as_bool)
        .unwrap_or_else(|| {
            if language_default_tabs(lang) {
                false
            } else {
                settings
                    .get("editor.insertSpaces")
                    .and_then(Value::as_bool)
                    .unwrap_or(true)
            }
        });
    let mut indent = Indent {
        tab_size,
        hard_tabs: !insert_spaces,
    };
    let detect = setting(settings, lang, "editor.detectIndentation")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if detect && let Some(found) = detect_from(text) {
        indent.hard_tabs = found.hard_tabs;
        if !found.hard_tabs {
            indent.tab_size = found.tab_size;
        }
    }
    indent
}

/// Guess from leading whitespace: tabs vs spaces, and the most common
/// indentation step between consecutive lines (VS Code's approach).
pub fn detect_from(text: &str) -> Option<Indent> {
    let (mut tabs, mut spaces) = (0usize, 0usize);
    let mut steps = [0usize; 9];
    let mut prev = 0usize;
    for line in text.lines().take(10_000) {
        if line.trim().is_empty() {
            continue;
        }
        let ws: &str = &line[..line.len() - line.trim_start().len()];
        if ws.starts_with('\t') {
            tabs += 1;
            prev = 0;
            continue;
        }
        let n = ws.len();
        if n > 0 {
            spaces += 1;
        }
        let d = n.abs_diff(prev);
        if (2..=8).contains(&d) {
            steps[d] += 1;
        }
        prev = n;
    }
    if tabs == 0 && spaces == 0 {
        return None;
    }
    if tabs > spaces {
        return Some(Indent {
            tab_size: 4,
            hard_tabs: true,
        });
    }
    // prefer the most frequent step; ties go to the larger common sizes
    let best = [4usize, 2, 8, 3, 6, 5, 7]
        .into_iter()
        .max_by_key(|&s| steps[s])?;
    (steps[best] > 0).then_some(Indent {
        tab_size: best,
        hard_tabs: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn detects() {
        assert_eq!(
            detect_from("def f():\n    if x:\n        y\n"),
            Some(Indent {
                tab_size: 4,
                hard_tabs: false
            })
        );
        assert_eq!(
            detect_from("a:\n  b:\n    c: 1\n"),
            Some(Indent {
                tab_size: 2,
                hard_tabs: false
            })
        );
        assert_eq!(
            detect_from("func f() {\n\treturn\n}\n"),
            Some(Indent {
                tab_size: 4,
                hard_tabs: true
            })
        );
        assert_eq!(detect_from("no indent\n"), None);
    }

    #[test]
    fn settings_and_language_defaults() {
        let s = json!({});
        assert_eq!(
            resolve(&s, "python", ""),
            Indent {
                tab_size: 4,
                hard_tabs: false
            }
        );
        assert_eq!(
            resolve(&s, "go", ""),
            Indent {
                tab_size: 4,
                hard_tabs: true
            }
        );
        let s = json!({"editor.tabSize": 2, "[python]": {"editor.tabSize": 4}, "editor.detectIndentation": false});
        assert_eq!(
            resolve(&s, "typescript", "x\n    y\n"),
            Indent {
                tab_size: 2,
                hard_tabs: false
            }
        );
        assert_eq!(
            resolve(&s, "python", ""),
            Indent {
                tab_size: 4,
                hard_tabs: false
            }
        );
    }

    #[test]
    fn detection_overrides_defaults() {
        assert_eq!(
            resolve(&json!({}), "yaml", "a:\n  b: 1\n"),
            Indent {
                tab_size: 2,
                hard_tabs: false
            }
        );
    }
}
