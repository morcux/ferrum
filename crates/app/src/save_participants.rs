//! What VS Code does to a file as it saves it (its "save participants"):
//! `files.trimTrailingWhitespace`, `files.trimFinalNewlines`,
//! `files.insertFinalNewline`, each with `[lang]` overrides.
//!
//! On auto save the line with the cursor is left alone, as in VS Code, so a
//! pause while typing doesn't eat the space you just typed.

use serde_json::Value;

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Options {
    pub trim_trailing_whitespace: bool,
    pub trim_final_newlines: bool,
    pub insert_final_newline: bool,
}

impl Options {
    pub fn from_settings(settings: &Value, lang: Option<&str>) -> Self {
        let get = |key: &str| {
            lang.and_then(|l| settings.get(format!("[{l}]")))
                .and_then(|o| o.get(key))
                .or_else(|| settings.get(key))
                .and_then(Value::as_bool)
                .unwrap_or(false)
        };
        Self {
            trim_trailing_whitespace: get("files.trimTrailingWhitespace"),
            trim_final_newlines: get("files.trimFinalNewlines"),
            insert_final_newline: get("files.insertFinalNewline"),
        }
    }

    pub fn any(&self) -> bool {
        self.trim_trailing_whitespace || self.trim_final_newlines || self.insert_final_newline
    }
}

/// The text to save. `cursor_line` (0-based) is kept as typed (auto save).
pub fn apply(text: &str, opts: Options, cursor_line: Option<usize>) -> String {
    if !opts.any() || text.is_empty() {
        return text.to_string();
    }
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut lines: Vec<&str> = text.split('\n').collect();
    // the part after the last '\n' ("" when the text ends with one)
    let ends_with_newline = lines.last() == Some(&"");
    if ends_with_newline {
        lines.pop();
    }
    let mut out: Vec<String> = lines
        .iter()
        .enumerate()
        .map(|(i, l)| {
            let (body, cr) = match l.strip_suffix('\r') {
                Some(b) => (b, "\r"),
                None => (*l, ""),
            };
            if opts.trim_trailing_whitespace && cursor_line != Some(i) {
                format!("{}{cr}", body.trim_end_matches([' ', '\t']))
            } else {
                l.to_string()
            }
        })
        .collect();
    let mut ends_with_newline = ends_with_newline;
    if opts.trim_final_newlines {
        // blank lines at the end go, unless the cursor is on one of them
        let is_blank = |l: &String| l.trim_end_matches('\r').is_empty();
        let mut keep = out.len();
        while keep > 0 && is_blank(&out[keep - 1]) && cursor_line.is_none_or(|c| c < keep - 1) {
            keep -= 1;
        }
        if keep < out.len() {
            out.truncate(keep);
            ends_with_newline = true;
        }
        if out.is_empty() {
            return String::new();
        }
    }
    if opts.insert_final_newline && !out.is_empty() {
        ends_with_newline = true;
    }
    let mut s = out
        .iter()
        .map(|l| l.trim_end_matches('\r'))
        .collect::<Vec<_>>()
        .join(eol);
    if ends_with_newline {
        s.push_str(eol);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: Options = Options {
        trim_trailing_whitespace: true,
        trim_final_newlines: true,
        insert_final_newline: true,
    };

    #[test]
    fn trims_and_adds_newline() {
        assert_eq!(apply("a  \nb\t\n\n\n", ALL, None), "a\nb\n");
        assert_eq!(apply("a", ALL, None), "a\n");
        assert_eq!(apply("a \r\nb \r\n", ALL, None), "a\r\nb\r\n");
        // nothing on: untouched
        assert_eq!(apply("a  \n\n", Options::default(), None), "a  \n\n");
        // only the final newline
        let nl = Options {
            insert_final_newline: true,
            ..Default::default()
        };
        assert_eq!(apply("a  ", nl, None), "a  \n");
        assert_eq!(apply("", ALL, None), "");
    }

    #[test]
    fn auto_save_keeps_the_cursor_line() {
        assert_eq!(apply("a \nb \n", ALL, Some(1)), "a\nb \n");
        // the cursor on a trailing blank line keeps it
        assert_eq!(apply("a\n\n\n", ALL, Some(2)), "a\n\n\n");
    }

    #[test]
    fn language_overrides() {
        let s = serde_json::json!({"files.trimTrailingWhitespace": true, "[markdown]": {"files.trimTrailingWhitespace": false}});
        assert!(Options::from_settings(&s, Some("python")).trim_trailing_whitespace);
        assert!(!Options::from_settings(&s, Some("markdown")).trim_trailing_whitespace);
    }
}
