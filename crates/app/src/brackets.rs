//! Bracket pair colorization like VS Code (`editor.bracketPairColorization`):
//! (), [] and {} colored by nesting depth, cycling through
//! `editorBracketHighlight.foreground1..3`; a closing bracket with no
//! opening one gets `editorBracketHighlight.unexpectedBracket.foreground`.
//! Brackets in strings and comments are left alone.

use std::ops::Range;

/// What color a bracket gets.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Color {
    /// Nesting depth (0 = outermost).
    Level(usize),
    Unexpected,
}

/// Every bracket in code (`is_code(offset)`), with its color.
pub fn colorize(text: &str, is_code: impl Fn(usize) -> bool) -> Vec<(Range<usize>, Color)> {
    let mut out = Vec::new();
    // (expected closer, depth)
    let mut stack: Vec<(u8, usize)> = Vec::new();
    for (i, b) in text.bytes().enumerate() {
        let closer = match b {
            b'(' => Some(b')'),
            b'[' => Some(b']'),
            b'{' => Some(b'}'),
            b')' | b']' | b'}' => None,
            _ => continue,
        };
        if !is_code(i) {
            continue;
        }
        match closer {
            Some(c) => {
                out.push((i..i + 1, Color::Level(stack.len())));
                stack.push((c, stack.len()));
            }
            None => match stack.last() {
                Some(&(c, depth)) if c == b => {
                    stack.pop();
                    out.push((i..i + 1, Color::Level(depth)));
                }
                // VS Code: a closer that doesn't match is unexpected and
                // doesn't close anything
                _ => out.push((i..i + 1, Color::Unexpected)),
            },
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_and_unexpected() {
        let c = colorize("f(a[b{c}]) )", |_| true);
        let levels: Vec<Color> = c.iter().map(|(_, c)| *c).collect();
        use Color::*;
        assert_eq!(
            levels,
            [
                Level(0),
                Level(1),
                Level(2),
                Level(2),
                Level(1),
                Level(0),
                Unexpected
            ]
        );
        // a mismatched closer doesn't close the open bracket
        let c = colorize("(]) ", |_| true);
        assert_eq!(
            c.iter().map(|(_, c)| *c).collect::<Vec<_>>(),
            [Level(0), Unexpected, Level(0)]
        );
        // strings / comments are skipped
        let text = "(\")\")";
        let c = colorize(text, |i| i != 2);
        assert_eq!(c.iter().map(|(r, _)| r.start).collect::<Vec<_>>(), [0, 4]);
    }
}
