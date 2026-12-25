//! Toggle Line Comment (⌘/), following VS Code: the lines the selection
//! touches are commented at their common indent, or uncommented when every
//! non-blank one already is. Languages with only block comments (HTML, CSS)
//! get the block around the lines instead.

use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Style {
    Line(&'static str),
    Block(&'static str, &'static str),
}

/// Comment syntax for a VS Code language id.
pub fn style(lang: &str) -> Option<Style> {
    Some(match lang {
        "rust" | "go" | "javascript" | "javascriptreact" | "typescript" | "typescriptreact"
        | "c" | "cpp" | "csharp" | "java" | "kotlin" | "swift" | "json" | "jsonc" | "scss"
        | "less" | "php" | "dart" | "zig" | "proto3" | "proto" | "scala" | "groovy"
        | "objective-c" | "objective-cpp" | "fsharp" | "glsl" | "wgsl" => Style::Line("//"),
        "python" | "shellscript" | "yaml" | "toml" | "makefile" | "dockerfile" | "ruby"
        | "perl" | "r" | "properties" | "dotenv" | "ignore" | "powershell" | "elixir" | "nix"
        | "cmake" | "julia" | "coffeescript" | "dockercompose" | "git-commit" | "git-rebase"
        | "tcl" | "graphql" | "terraform" | "hcl" | "fish" => Style::Line("#"),
        "sql" | "lua" | "haskell" | "ada" | "elm" => Style::Line("--"),
        "ini" | "clojure" | "lisp" | "scheme" | "asm" => Style::Line(";"),
        "latex" | "tex" | "bibtex" | "erlang" | "matlab" => Style::Line("%"),
        "vim" | "viml" => Style::Line("\""),
        "bat" => Style::Line("REM"),
        "html" | "xml" | "markdown" | "vue" | "svelte" | "xsl" => Style::Block("<!--", "-->"),
        "css" => Style::Block("/*", "*/"),
        _ => return None,
    })
}

/// One toggle: replace `range` of the buffer with `text`, then select `selection`.
#[derive(Debug, PartialEq)]
pub struct Edit {
    pub range: Range<usize>,
    pub text: String,
    pub selection: Range<usize>,
}

/// Toggles comments on the lines `sel` touches. A non-empty selection ending
/// at the start of a line doesn't include that line (as in VS Code).
pub fn toggle(text: &str, sel: Range<usize>, style: Style) -> Option<Edit> {
    let (start, end) = (sel.start.min(text.len()), sel.end.min(text.len()));
    let block_start = text[..start].rfind('\n').map_or(0, |i| i + 1);
    let mut last = end;
    if end > start && end > block_start && text.as_bytes()[end - 1] == b'\n' {
        last = end - 1;
    }
    let block_end = text[last..].find('\n').map_or(text.len(), |i| last + i);
    let block = &text[block_start..block_end];

    // (offset in block, bytes removed, text inserted), in ascending order
    let mut ops: Vec<(usize, usize, &str)> = Vec::new();
    match style {
        Style::Line(token) => {
            let mut lines = Vec::new(); // (offset, line, indent width)
            let mut off = 0;
            for line in block.split('\n') {
                let body = line.strip_suffix('\r').unwrap_or(line);
                lines.push((off, body, body.len() - body.trim_start().len()));
                off += line.len() + 1;
            }
            let only_blank = lines.iter().all(|(_, l, _)| l.trim().is_empty());
            let code = |l: &str| only_blank || !l.trim().is_empty();
            let commented = !only_blank
                && lines
                    .iter()
                    .filter(|(_, l, _)| code(l))
                    .all(|(_, l, i)| l[*i..].starts_with(token));
            if commented {
                for (off, l, indent) in lines.iter().filter(|(_, l, _)| code(l)) {
                    let space = l[indent + token.len()..].starts_with(' ') as usize;
                    ops.push((off + indent, token.len() + space, ""));
                }
            } else {
                let col = lines
                    .iter()
                    .filter(|(_, l, _)| code(l))
                    .map(|(_, _, i)| *i)
                    .min()
                    .unwrap_or(0);
                for (off, _, _) in lines.iter().filter(|(_, l, _)| code(l)) {
                    ops.push((off + col, 0, token));
                    ops.push((off + col, 0, " "));
                }
            }
        }
        Style::Block(open, close) => {
            let lead = block.len() - block.trim_start().len();
            let body = block.trim();
            if body.len() >= open.len() + close.len()
                && body.starts_with(open)
                && body.ends_with(close)
            {
                let inner = &body[open.len()..body.len() - close.len()];
                let (sp_a, sp_b) = (
                    inner.starts_with(' ') as usize,
                    inner.ends_with(' ') as usize,
                );
                ops.push((lead, open.len() + sp_a, ""));
                let tail = close.len() + if inner.len() > sp_a { sp_b } else { 0 };
                ops.push((lead + body.len() - tail, tail, ""));
            } else {
                ops.push((lead, 0, open));
                ops.push((lead, 0, " "));
                ops.push((lead + body.len(), 0, " "));
                ops.push((lead + body.len(), 0, close));
            }
        }
    }
    if ops.is_empty() {
        return None;
    }

    let mut out = String::with_capacity(block.len() + ops.len() * 4);
    let mut at = 0;
    for &(off, del, ins) in &ops {
        out.push_str(&block[at..off]);
        out.push_str(ins);
        at = off + del;
    }
    out.push_str(&block[at..]);

    // Where a buffer offset lands after the edits. An insertion at the offset
    // itself pushes it right, except for the end of a selection closing a block.
    let map = |p: usize, sticky_end: bool| -> usize {
        let rel = p.saturating_sub(block_start).min(block.len());
        let mut new = rel as isize;
        for &(off, del, ins) in &ops {
            if del > 0 && off < rel {
                new -= del.min(rel - off) as isize;
            } else if del == 0 && (off < rel || (off == rel && !sticky_end)) {
                new += ins.len() as isize;
            }
        }
        block_start + new.max(0) as usize
    };
    let selection = if start == end {
        let c = map(start, false);
        c..c
    } else {
        // a selection running past the block (its trailing newline) keeps that part
        let extra = end.saturating_sub(block_end);
        map(start, false)..map(end.min(block_end), matches!(style, Style::Block(..))) + extra
    };
    Some(Edit {
        range: block_start..block_end,
        text: out,
        selection,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Applies a toggle to text with `[` `]` around the selection (`|` = caret).
    fn run(marked: &str, style: Style) -> String {
        let (mut text, mut a, mut b) = (String::new(), None, None);
        for ch in marked.chars() {
            match ch {
                '[' => a = Some(text.len()),
                ']' => b = Some(text.len()),
                '|' => (a, b) = (Some(text.len()), Some(text.len())),
                c => text.push(c),
            }
        }
        let Some(e) = toggle(&text, a.unwrap()..b.unwrap(), style) else {
            return marked.to_string();
        };
        text.replace_range(e.range, &e.text);
        if e.selection.is_empty() {
            text.insert(e.selection.start, '|');
        } else {
            text.insert(e.selection.end, ']');
            text.insert(e.selection.start, '[');
        }
        text
    }

    const SL: Style = Style::Line("//");

    #[test]
    fn single_line() {
        assert_eq!(run("    let x| = 1;", SL), "    // let x| = 1;");
        assert_eq!(run("    // let x| = 1;", SL), "    let x| = 1;");
        assert_eq!(run("    //let x| = 1;", SL), "    let x| = 1;");
        assert_eq!(run("a\n|\nb", SL), "a\n// |\nb");
        assert_eq!(run("a\n// |\nb", SL), "a\n|\nb");
    }

    #[test]
    fn many_lines_at_common_indent() {
        assert_eq!(
            run("fn f() {\n    [a();\n\n        b();]\n}", SL),
            "fn f() {\n    // [a();\n\n    //     b();]\n}"
        );
        assert_eq!(
            run("    // [a();\n\n    //     b();]\n", SL),
            "    [a();\n\n        b();]\n"
        );
        // one line still uncommented: comment all again
        assert_eq!(run("[// a\nb]", SL), "// [// a\n// b]");
        // a selection ending at a line start leaves that line alone
        assert_eq!(run("[a\n]b", SL), "// [a\n]b");
        assert_eq!(run("a\r\n[b]\r\n", Style::Line("#")), "a\r\n# [b]\r\n");
    }

    #[test]
    fn block_only_languages() {
        let html = Style::Block("<!--", "-->");
        assert_eq!(run("  <p>|</p>", html), "  <!-- <p>|</p> -->");
        assert_eq!(run("  <!-- <p>|</p> -->", html), "  <p>|</p>");
        assert_eq!(run("[<a>\n</a>]", html), "<!-- [<a>\n</a>] -->");
        assert_eq!(
            run("a { [x: y;] }", Style::Block("/*", "*/")),
            "/* a { [x: y;] } */"
        );
        assert_eq!(run("|<!---->", html), "|");
    }

    #[test]
    fn language_table() {
        assert_eq!(style("python"), Some(Style::Line("#")));
        assert_eq!(style("typescriptreact"), Some(SL));
        assert_eq!(style("plaintext"), None);
    }
}
