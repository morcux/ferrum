//! Text primitives on UTF-8 byte offsets.

use std::ops::Range;

pub fn char_at(b: &str, p: usize) -> Option<char> {
    b.get(p..)?.chars().next()
}

pub fn next(b: &str, p: usize) -> usize {
    char_at(b, p).map_or(b.len(), |c| p + c.len_utf8())
}

pub fn prev(b: &str, p: usize) -> usize {
    b[..p.min(b.len())]
        .chars()
        .next_back()
        .map_or(0, |c| p - c.len_utf8())
}

pub fn line_start(b: &str, p: usize) -> usize {
    b[..p.min(b.len())].rfind('\n').map_or(0, |i| i + 1)
}

/// Offset of the line's '\n' (or buffer end).
pub fn line_end(b: &str, p: usize) -> usize {
    let p = p.min(b.len());
    b[p..].find('\n').map_or(b.len(), |i| p + i)
}

/// Offset just past the line's '\n' (or buffer end).
pub fn line_end_incl(b: &str, p: usize) -> usize {
    let e = line_end(b, p);
    if e < b.len() { e + 1 } else { e }
}

pub fn line_index(b: &str, p: usize) -> usize {
    b[..p.min(b.len())].matches('\n').count()
}

pub fn line_start_of(b: &str, li: usize) -> usize {
    if li == 0 {
        return 0;
    }
    b.match_indices('\n')
        .nth(li - 1)
        .map_or_else(|| line_start(b, b.len()), |(i, _)| i + 1)
}

pub fn col_of(b: &str, p: usize) -> usize {
    b[line_start(b, p)..p.min(b.len())].chars().count()
}

/// Position at a character column, clamped to the line's last character.
pub fn pos_at_col(b: &str, ls: usize, col: usize) -> usize {
    let le = line_end(b, ls);
    let mut p = ls;
    for _ in 0..col {
        if p >= le {
            break;
        }
        p = next(b, p);
    }
    if p >= le && le > ls { prev(b, le) } else { p }
}

pub fn first_non_blank(b: &str, ls: usize) -> usize {
    let le = line_end(b, ls);
    b[ls..le]
        .char_indices()
        .find(|(_, c)| !c.is_whitespace())
        .map_or(le, |(i, _)| ls + i)
}

/// Normal mode can't rest on the newline of a non-empty line.
pub fn clamp_normal(b: &str, p: usize) -> usize {
    let p = p.min(b.len());
    let ls = line_start(b, p);
    if (p == b.len() || char_at(b, p) == Some('\n')) && p > ls {
        prev(b, p)
    } else {
        p
    }
}

fn class(c: char, big: bool) -> u8 {
    if c.is_whitespace() {
        0
    } else if big || c.is_alphanumeric() || c == '_' {
        1
    } else {
        2
    }
}

fn is_empty_line(b: &str, p: usize) -> bool {
    char_at(b, p) == Some('\n') && line_start(b, p) == p
}

pub fn word_fwd(b: &str, mut p: usize, big: bool) -> usize {
    let Some(c) = char_at(b, p) else { return p };
    let k = class(c, big);
    if k != 0 {
        while let Some(c) = char_at(b, p) {
            if class(c, big) != k {
                break;
            }
            p = next(b, p);
        }
    } else if c == '\n' {
        p = next(b, p);
        if is_empty_line(b, p) {
            return p;
        }
    }
    while let Some(c) = char_at(b, p) {
        if !c.is_whitespace() || is_empty_line(b, p) {
            break;
        }
        p = next(b, p);
    }
    p
}

pub fn word_back(b: &str, mut p: usize, big: bool) -> usize {
    if p == 0 {
        return 0;
    }
    p = prev(b, p);
    while p > 0 && char_at(b, p).is_some_and(char::is_whitespace) && !is_empty_line(b, p) {
        p = prev(b, p);
    }
    let Some(c) = char_at(b, p) else { return p };
    let k = class(c, big);
    if k == 0 {
        return p;
    }
    while p > 0 {
        let q = prev(b, p);
        if char_at(b, q).map(|c| class(c, big)) != Some(k) {
            break;
        }
        p = q;
    }
    p
}

pub fn word_end(b: &str, mut p: usize, big: bool) -> usize {
    p = next(b, p);
    while char_at(b, p).is_some_and(char::is_whitespace) {
        p = next(b, p);
    }
    let Some(c) = char_at(b, p) else {
        return prev(b, b.len());
    };
    let k = class(c, big);
    loop {
        let q = next(b, p);
        if char_at(b, q).map(|c| class(c, big)) != Some(k) {
            return p;
        }
        p = q;
    }
}

pub fn para_fwd(b: &str, p: usize) -> usize {
    let mut q = line_end_incl(b, p);
    // skip consecutive empty lines first
    while q < b.len() && is_empty_line(b, q) {
        q += 1;
    }
    while q < b.len() {
        if is_empty_line(b, q) {
            return q;
        }
        q = line_end_incl(b, q);
    }
    b.len()
}

pub fn para_back(b: &str, p: usize) -> usize {
    let mut q = line_start(b, p);
    while q > 0 && is_empty_line(b, prev(b, q)) {
        q = line_start(b, prev(b, q));
    }
    while q > 0 {
        let pl = line_start(b, prev(b, q));
        if is_empty_line(b, pl) {
            return pl;
        }
        q = pl;
    }
    0
}

const PAIRS: [(char, char); 3] = [('(', ')'), ('[', ']'), ('{', '}')];

/// `%`: bracket at/after the cursor on this line -> its match.
pub fn match_pair(b: &str, p: usize) -> Option<usize> {
    let le = line_end(b, p);
    let (at, c) = b[p..le]
        .char_indices()
        .find(|(_, c)| "()[]{}".contains(*c))
        .map(|(i, c)| (p + i, c))?;
    for (o, cl) in PAIRS {
        if c == o {
            return scan_close(b, next(b, at), o, cl);
        }
        if c == cl {
            return scan_open(b, at, o, cl);
        }
    }
    None
}

fn scan_close(b: &str, from: usize, o: char, cl: char) -> Option<usize> {
    let mut depth = 0;
    for (i, c) in b[from..].char_indices() {
        if c == o {
            depth += 1;
        } else if c == cl {
            if depth == 0 {
                return Some(from + i);
            }
            depth -= 1;
        }
    }
    None
}

fn scan_open(b: &str, before: usize, o: char, cl: char) -> Option<usize> {
    let mut depth = 0;
    for (i, c) in b[..before].char_indices().rev() {
        if c == cl {
            depth += 1;
        } else if c == o {
            if depth == 0 {
                return Some(i);
            }
            depth -= 1;
        }
    }
    None
}

pub fn find_in_line(
    b: &str,
    p: usize,
    ch: char,
    forward: bool,
    till: bool,
    count: usize,
) -> Option<usize> {
    let ls = line_start(b, p);
    let le = line_end(b, p);
    let mut at = p;
    for _ in 0..count {
        at = if forward {
            let from = next(b, at).min(le);
            from + b[from..le].find(ch)?
        } else {
            b[ls..at].rfind(ch).map(|i| ls + i)?
        };
    }
    Some(if till {
        if forward { prev(b, at) } else { next(b, at) }
    } else {
        at
    })
}

/// Plain-text search with VSCodeVim's defaults (ignorecase + smartcase),
/// wrapping around the buffer.
pub fn search(b: &str, p: usize, pat: &str, forward: bool) -> Option<usize> {
    let sensitive = pat.chars().any(char::is_uppercase);
    let pat_chars: Vec<char> = pat.chars().collect();
    let matches_at = |i: usize| -> bool {
        let mut it = b[i..].chars();
        pat_chars.iter().all(|pc| {
            it.next().is_some_and(|c| {
                if sensitive {
                    c == *pc
                } else {
                    c.to_lowercase().eq(pc.to_lowercase())
                }
            })
        })
    };
    let starts: Vec<usize> = b
        .char_indices()
        .map(|(i, _)| i)
        .filter(|&i| matches_at(i))
        .collect();
    if forward {
        starts.iter().find(|&&i| i > p).or(starts.first()).copied()
    } else {
        starts
            .iter()
            .rev()
            .find(|&&i| i < p)
            .or(starts.last())
            .copied()
    }
}

/// Keyword under (or after) the cursor, for `*` / `#`.
pub fn word_at(b: &str, p: usize) -> Option<Range<usize>> {
    let le = line_end(b, p);
    let start = b[p..le]
        .char_indices()
        .find(|(_, c)| c.is_alphanumeric() || *c == '_')
        .map(|(i, _)| p + i)?;
    let mut s = start;
    while s > line_start(b, p)
        && char_at(b, prev(b, s)).is_some_and(|c| c.is_alphanumeric() || c == '_')
    {
        s = prev(b, s);
    }
    let mut e = start;
    while char_at(b, e).is_some_and(|c| c.is_alphanumeric() || c == '_') {
        e = next(b, e);
    }
    Some(s..e)
}

/// Text objects: iw aw iW aW, quotes, brackets (b/B aliases).
pub fn text_object(b: &str, p: usize, inner: bool, ch: char) -> Option<Range<usize>> {
    match ch {
        'w' | 'W' => {
            let big = ch == 'W';
            let ls = line_start(b, p);
            let le = line_end(b, p);
            let k = class(char_at(b, p)?, big);
            let mut s = p;
            while s > ls && char_at(b, prev(b, s)).map(|c| class(c, big)) == Some(k) {
                s = prev(b, s);
            }
            let mut e = p;
            while e < le && char_at(b, e).map(|c| class(c, big)) == Some(k) {
                e = next(b, e);
            }
            if !inner {
                // include trailing whitespace, else leading
                let mut e2 = e;
                while e2 < le && char_at(b, e2).is_some_and(|c| c == ' ' || c == '\t') {
                    e2 = next(b, e2);
                }
                if e2 > e {
                    e = e2;
                } else {
                    while s > ls && char_at(b, prev(b, s)).is_some_and(|c| c == ' ' || c == '\t') {
                        s = prev(b, s);
                    }
                }
            }
            Some(s..e)
        }
        '"' | '\'' | '`' => {
            let ls = line_start(b, p);
            let le = line_end(b, p);
            let quotes: Vec<usize> = b[ls..le].match_indices(ch).map(|(i, _)| ls + i).collect();
            // the pair containing the cursor, else the first pair after it
            let pair = quotes
                .chunks(2)
                .filter(|c| c.len() == 2)
                .find(|c| c[0] <= p && p <= c[1])
                .or_else(|| quotes.chunks(2).filter(|c| c.len() == 2).find(|c| c[0] > p))?;
            let (o, c) = (pair[0], pair[1]);
            Some(if inner { o + 1..c } else { o..c + 1 })
        }
        _ => {
            let (o, cl) = match ch {
                '(' | ')' | 'b' => ('(', ')'),
                '{' | '}' | 'B' => ('{', '}'),
                '[' | ']' => ('[', ']'),
                '<' | '>' => ('<', '>'),
                _ => return None,
            };
            let open = if char_at(b, p) == Some(o) {
                p
            } else {
                scan_open(b, p, o, cl)?
            };
            let close = scan_close(b, open + 1, o, cl)?;
            Some(if inner {
                open + 1..close
            } else {
                open..close + 1
            })
        }
    }
}
