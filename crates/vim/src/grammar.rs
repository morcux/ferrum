//! Key grammar: what a sequence of keys means.

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Op {
    Delete,
    Change,
    Yank,
    Indent,
    Outdent,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Motion {
    Left,
    Right,
    Down,
    Up,
    HalfDown,
    HalfUp,
    Word(bool),
    WordBack(bool),
    WordEnd(bool),
    LineStart,
    FirstNonBlank,
    LineEnd,
    FileStart,
    FileEnd,
    ParaFwd,
    ParaBack,
    MatchPair,
    Find { ch: char, forward: bool, till: bool },
    RepeatFind(bool),
    SearchNext(bool),
}

#[derive(Clone, Copy, Debug)]
pub(super) struct MotionKind {
    pub(super) linewise: bool,
    pub(super) inclusive: bool,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Target {
    Lines(usize),
    Motion(Motion, Option<usize>),
    Object(bool, char),
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum InsertAt {
    Before,
    After,
    LineStart,
    LineEnd,
    Below,
    Above,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Simple {
    Visual(bool),
    SwapEnds,
    Object(bool, char),
    DeleteChar(bool),
    Substitute(bool),
    ToLineEnd(Op),
    Paste(bool),
    Undo,
    Redo,
    Insert(InsertAt),
    Join,
    ToggleCase,
    ReplaceChar(char),
    Repeat,
    SearchWord(bool),
    CmdLine(char),
    Hover,
    Definition,
    Nop,
}

#[derive(Debug)]
pub(super) enum Kind {
    Motion(Motion),
    Op { op: Op, target: Target },
    Simple(Simple),
}

#[derive(Debug)]
pub(super) struct Cmd {
    pub(super) count: Option<usize>,
    pub(super) kind: Kind,
}

pub(super) enum Parse {
    Incomplete,
    Invalid,
    Cmd(Cmd),
}

fn single_char(k: &str) -> Option<char> {
    let mut it = k.chars();
    let c = it.next()?;
    it.next().is_none().then_some(c)
}

fn take_count(keys: &[String], i: &mut usize) -> Option<usize> {
    let mut n: Option<usize> = None;
    while let Some(k) = keys.get(*i) {
        match single_char(k) {
            Some(c @ '1'..='9') => n = Some(n.unwrap_or(0) * 10 + c as usize - '0' as usize),
            Some('0') if n.is_some() => n = Some(n.unwrap() * 10),
            _ => break,
        }
        *i += 1;
    }
    n
}

/// Parses a motion at keys[i..]. Ok(None) = need more keys.
fn parse_motion(keys: &[String], i: usize) -> Result<Option<Motion>, ()> {
    let Some(k) = keys.get(i) else {
        return Ok(None);
    };
    let arg = || keys.get(i + 1).and_then(|a| single_char(a));
    let m = match k.as_str() {
        "h" | "<Left>" | "<BS>" => Motion::Left,
        "l" | "<Right>" | " " => Motion::Right,
        "j" | "<Down>" | "<CR>" => Motion::Down,
        "k" | "<Up>" => Motion::Up,
        "<C-d>" => Motion::HalfDown,
        "<C-u>" => Motion::HalfUp,
        "w" => Motion::Word(false),
        "W" => Motion::Word(true),
        "b" => Motion::WordBack(false),
        "B" => Motion::WordBack(true),
        "e" => Motion::WordEnd(false),
        "E" => Motion::WordEnd(true),
        "0" | "<Home>" => Motion::LineStart,
        "^" => Motion::FirstNonBlank,
        "$" | "<End>" => Motion::LineEnd,
        "G" => Motion::FileEnd,
        "}" => Motion::ParaFwd,
        "{" => Motion::ParaBack,
        "%" => Motion::MatchPair,
        ";" => Motion::RepeatFind(false),
        "," => Motion::RepeatFind(true),
        "n" => Motion::SearchNext(false),
        "N" => Motion::SearchNext(true),
        "g" => match keys.get(i + 1).map(String::as_str) {
            None => return Ok(None),
            Some("g") => Motion::FileStart,
            _ => return Err(()),
        },
        "f" | "F" | "t" | "T" => match arg() {
            None if keys.len() <= i + 1 => return Ok(None),
            None => return Err(()),
            Some(ch) => Motion::Find {
                ch,
                forward: k == "f" || k == "t",
                till: k == "t" || k == "T",
            },
        },
        _ => return Err(()),
    };
    Ok(Some(m))
}

fn motion_len(m: Motion) -> usize {
    match m {
        Motion::FileStart | Motion::Find { .. } => 2,
        _ => 1,
    }
}

pub(super) fn parse(keys: &[String], visual: bool) -> Parse {
    let mut i = 0;
    let count = take_count(keys, &mut i);
    let Some(k) = keys.get(i) else {
        return Parse::Incomplete;
    };
    let done = |kind| Parse::Cmd(Cmd { count, kind });
    let simple = |s| {
        Parse::Cmd(Cmd {
            count,
            kind: Kind::Simple(s),
        })
    };

    let op = match k.as_str() {
        "d" => Some(Op::Delete),
        "c" => Some(Op::Change),
        "y" => Some(Op::Yank),
        ">" => Some(Op::Indent),
        "<" => Some(Op::Outdent),
        _ => None,
    };
    if let Some(op) = op {
        if visual {
            return done(Kind::Op {
                op,
                target: Target::Lines(1),
            });
        }
        let mut j = i + 1;
        let c2 = take_count(keys, &mut j);
        let Some(next) = keys.get(j) else {
            return Parse::Incomplete;
        };
        if next == k {
            return done(Kind::Op {
                op,
                target: Target::Lines(c2.unwrap_or(1)),
            });
        }
        if next == "i" || next == "a" {
            return match keys.get(j + 1).and_then(|c| single_char(c)) {
                None if keys.len() <= j + 1 => Parse::Incomplete,
                None => Parse::Invalid,
                Some(ch) => done(Kind::Op {
                    op,
                    target: Target::Object(next == "i", ch),
                }),
            };
        }
        return match parse_motion(keys, j) {
            Ok(None) => Parse::Incomplete,
            Err(()) => Parse::Invalid,
            Ok(Some(m)) if j + motion_len(m) == keys.len() => done(Kind::Op {
                op,
                target: Target::Motion(m, c2),
            }),
            Ok(Some(_)) => Parse::Invalid,
        };
    }

    if visual && (k == "i" || k == "a") {
        return match keys.get(i + 1).and_then(|c| single_char(c)) {
            None if keys.len() <= i + 1 => Parse::Incomplete,
            None => Parse::Invalid,
            Some(ch) => simple(Simple::Object(k == "i", ch)),
        };
    }

    let s = match k.as_str() {
        "v" => Simple::Visual(false),
        "V" => Simple::Visual(true),
        "o" if visual => Simple::SwapEnds,
        "x" | "<Del>" => Simple::DeleteChar(false),
        "X" => Simple::DeleteChar(true),
        "s" => Simple::Substitute(false),
        "S" => Simple::Substitute(true),
        "D" => Simple::ToLineEnd(Op::Delete),
        "C" => Simple::ToLineEnd(Op::Change),
        "Y" => Simple::ToLineEnd(Op::Yank),
        "p" => Simple::Paste(false),
        "P" => Simple::Paste(true),
        "u" => Simple::Undo,
        "<C-r>" => Simple::Redo,
        "i" => Simple::Insert(InsertAt::Before),
        "a" => Simple::Insert(InsertAt::After),
        "I" => Simple::Insert(InsertAt::LineStart),
        "A" => Simple::Insert(InsertAt::LineEnd),
        "o" => Simple::Insert(InsertAt::Below),
        "O" => Simple::Insert(InsertAt::Above),
        "J" => Simple::Join,
        "K" if !visual => Simple::Hover,
        "~" => Simple::ToggleCase,
        "." => Simple::Repeat,
        "*" => Simple::SearchWord(true),
        "#" => Simple::SearchWord(false),
        ":" => Simple::CmdLine(':'),
        "/" => Simple::CmdLine('/'),
        "?" => Simple::CmdLine('?'),
        "r" => {
            return match keys.get(i + 1) {
                None => Parse::Incomplete,
                Some(c) => match single_char(c) {
                    Some(ch) => simple(Simple::ReplaceChar(ch)),
                    None if c == "<CR>" => simple(Simple::ReplaceChar('\n')),
                    None => Parse::Invalid,
                },
            };
        }
        // gd: go to definition (VSCodeVim: editor.action.revealDefinition)
        "g" if !visual && keys.get(i + 1).map(String::as_str) == Some("d") => Simple::Definition,
        "z" => {
            // zz / zt / zb: scrolling is the editor's job; consume
            return if keys.len() > i + 1 {
                simple(Simple::Nop)
            } else {
                Parse::Incomplete
            };
        }
        _ => {
            return match parse_motion(keys, i) {
                Ok(None) => Parse::Incomplete,
                Err(()) => Parse::Invalid,
                Ok(Some(m)) => done(Kind::Motion(m)),
            };
        }
    };
    simple(s)
}
