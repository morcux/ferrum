//! A UI-agnostic Vim engine (in the spirit of VSCodeVim).
//!
//! Feed it keys (`"a"`, `"$"`, `"<Esc>"`, `"<C-r>"`, ...) together with the
//! buffer text and cursor; it returns [`Effect`]s for the editor to apply.
//! Offsets are UTF-8 byte offsets. All edits in one call are emitted in order,
//! each relative to the buffer after the previous one.

mod commands;
mod grammar;
mod motions;

use std::ops::Range;

mod text;
use text::*;

use grammar::{Cmd, InsertAt, Kind, Motion, MotionKind, Op, Parse, Simple, Target, parse};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Normal,
    Insert,
    Visual,
    VisualLine,
}

/// The editor state the engine needs for one key.
pub struct Ctx<'a> {
    pub text: &'a str,
    /// Cursor (normal mode: the block cursor's start).
    pub cursor: usize,
    /// System clipboard contents (used when `use_system_clipboard`).
    pub clipboard: Option<String>,
    /// Visible lines, for <C-d>/<C-u>.
    pub page_lines: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// Normal-mode cursor; the editor should draw a block on this character.
    Cursor(usize),
    /// Visual selection, as a byte range; `reversed` = head is at the start.
    /// `head` is vim's cursor (in line-wise visual it is inside the range,
    /// not at its edge): the position the editor should keep in view.
    Select {
        range: Range<usize>,
        reversed: bool,
        head: usize,
    },
    /// Insert mode: plain caret at this offset.
    Caret(usize),
    Replace {
        range: Range<usize>,
        text: String,
    },
    Undo,
    Redo,
    SetClipboard(String),
    Save,
    Close,
    /// `K`: show the hover popover for the symbol under the cursor.
    Hover,
    /// `gd`: go to the definition of the symbol at this offset.
    Definition(usize),
}

#[derive(Debug, Default)]
pub struct Outcome {
    /// false: let the editor handle the key itself (insert mode typing, etc).
    pub handled: bool,
    pub effects: Vec<Effect>,
}

#[derive(Clone, Default)]
struct Register {
    text: String,
    linewise: bool,
}

#[derive(Clone)]
struct DotRecord {
    keys: Vec<String>,
    inserted: Option<String>,
}

pub struct Vim {
    mode: Mode,
    pending: Vec<String>,
    cmdline: Option<(char, String)>,
    reg: Register,
    use_clipboard: bool,
    last_find: Option<(char, bool, bool)>, // (ch, forward, till)
    last_search: Option<(String, bool)>,   // (pattern, forward)
    want_col: Option<usize>,
    anchor: usize,
    head: usize,
    dot: Option<DotRecord>,
    /// keys of the change currently being recorded for `.`
    recording: Option<Vec<String>>,
    /// (offset, buffer length) when insert mode was entered by a change
    insert_base: Option<(usize, usize)>,
    normal_map: Vec<(Vec<String>, Vec<String>)>,
    visual_map: Vec<(Vec<String>, Vec<String>)>,
    map_buf: Vec<String>,
    replaying: bool,
}

/// Working state for one key: a private copy of the buffer kept in sync with
/// the emitted edits.
struct St {
    buf: String,
    cursor: usize,
    fx: Vec<Effect>,
    clipboard: Option<String>,
    page: usize,
}

impl St {
    fn edit(&mut self, range: Range<usize>, text: &str) {
        self.buf.replace_range(range.clone(), text);
        self.fx.push(Effect::Replace {
            range,
            text: text.to_string(),
        });
    }
}

impl Default for Vim {
    fn default() -> Self {
        Self::new()
    }
}

impl Vim {
    pub fn new() -> Self {
        Self {
            mode: Mode::Normal,
            pending: Vec::new(),
            cmdline: None,
            reg: Register::default(),
            use_clipboard: false,
            last_find: None,
            last_search: None,
            want_col: None,
            anchor: 0,
            head: 0,
            dot: None,
            recording: None,
            insert_base: None,
            normal_map: Vec::new(),
            visual_map: Vec::new(),
            map_buf: Vec::new(),
            replaying: false,
        }
    }

    pub fn set_use_system_clipboard(&mut self, on: bool) {
        self.use_clipboard = on;
    }

    /// `vim.normalModeKeyBindingsNonRecursive`-style remaps: before -> after.
    pub fn set_normal_mappings(&mut self, maps: Vec<(Vec<String>, Vec<String>)>) {
        self.normal_map = maps;
    }

    pub fn set_visual_mappings(&mut self, maps: Vec<(Vec<String>, Vec<String>)>) {
        self.visual_map = maps;
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Status bar text like VSCodeVim: "-- NORMAL --", ":wq", "d2".
    pub fn status(&self) -> String {
        if let Some((p, s)) = &self.cmdline {
            return format!("{p}{s}");
        }
        let mode = match self.mode {
            Mode::Normal => "-- NORMAL --",
            Mode::Insert => "-- INSERT --",
            Mode::Visual => "-- VISUAL --",
            Mode::VisualLine => "-- VISUAL LINE --",
        };
        if self.pending.is_empty() {
            mode.to_string()
        } else {
            format!("{mode} {}", self.pending.concat())
        }
    }

    /// Resets to normal mode at `cursor` (e.g. when another file is opened).
    pub fn reset(&mut self) {
        self.mode = Mode::Normal;
        self.pending.clear();
        self.cmdline = None;
        self.map_buf.clear();
    }

    /// Handle one key.
    pub fn key(&mut self, key: &str, ctx: &Ctx) -> Outcome {
        let mut st = St {
            buf: ctx.text.to_string(),
            cursor: ctx.cursor.min(ctx.text.len()),
            fx: Vec::new(),
            clipboard: ctx.clipboard.clone(),
            page: ctx.page_lines.max(2),
        };
        if matches!(self.mode, Mode::Visual | Mode::VisualLine) {
            st.cursor = self.head.min(st.buf.len());
        }
        let handled = self.feed_mapped(key, &mut st);
        Outcome {
            handled,
            effects: st.fx,
        }
    }

    fn feed_mapped(&mut self, key: &str, st: &mut St) -> bool {
        let maps = match self.mode {
            Mode::Normal if self.cmdline.is_none() && !self.awaiting_char() => &self.normal_map,
            Mode::Visual | Mode::VisualLine if !self.awaiting_char() => &self.visual_map,
            _ => return self.feed(key, st),
        };
        self.map_buf.push(key.to_string());
        if let Some((_, after)) = maps.iter().find(|(b, _)| *b == self.map_buf) {
            let after = after.clone();
            self.map_buf.clear();
            let mut handled = true;
            for k in after {
                handled &= self.feed(&k, st);
            }
            return handled;
        }
        if maps
            .iter()
            .any(|(b, _)| b.len() > self.map_buf.len() && b.starts_with(&self.map_buf))
        {
            return true; // wait for more keys
        }
        let keys = std::mem::take(&mut self.map_buf);
        let mut handled = true;
        for k in keys {
            handled &= self.feed(&k, st);
        }
        handled
    }

    /// The next key is a literal character argument (f/t/r), not remapped.
    fn awaiting_char(&self) -> bool {
        matches!(
            self.pending.last().map(String::as_str),
            Some("f" | "F" | "t" | "T" | "r")
        )
    }

    fn feed(&mut self, key: &str, st: &mut St) -> bool {
        if self.cmdline.is_some() {
            self.cmdline_key(key, st);
            return true;
        }
        match self.mode {
            Mode::Insert => self.insert_key(key, st),
            Mode::Normal | Mode::Visual | Mode::VisualLine => {
                if key == "<Esc>" || key == "<C-[>" {
                    self.pending.clear();
                    if self.mode != Mode::Normal {
                        self.mode = Mode::Normal;
                        st.cursor = self.head;
                    }
                    self.emit_cursor(st);
                    return true;
                }
                // Ctrl combos vim doesn't know go to the editor (e.g. <C-v> paste).
                if key.starts_with("<C-") && !matches!(key, "<C-r>" | "<C-d>" | "<C-u>") {
                    return false;
                }
                self.pending.push(key.to_string());
                match parse(&self.pending, self.mode != Mode::Normal) {
                    Parse::Incomplete => true,
                    Parse::Invalid => {
                        self.pending.clear();
                        true
                    }
                    Parse::Cmd(cmd) => {
                        let keys = std::mem::take(&mut self.pending);
                        self.run(cmd, keys, st);
                        true
                    }
                }
            }
        }
    }

    fn insert_key(&mut self, key: &str, st: &mut St) -> bool {
        if key != "<Esc>" && key != "<C-[>" {
            return false;
        }
        self.mode = Mode::Normal;
        // Record what was typed for `.`
        if let (Some((start, base_len)), Some(keys)) =
            (self.insert_base.take(), self.recording.take())
        {
            let grown = st.buf.len().saturating_sub(base_len);
            let inserted = st
                .buf
                .get(start..start + grown)
                .map(str::to_string)
                .filter(|_| st.cursor >= start);
            if !self.replaying {
                self.dot = Some(DotRecord { keys, inserted });
            }
        }
        let ls = line_start(&st.buf, st.cursor);
        if st.cursor > ls {
            st.cursor = prev(&st.buf, st.cursor);
        }
        self.emit_cursor(st);
        true
    }

    fn cmdline_key(&mut self, key: &str, st: &mut St) {
        let Some((prefix, mut s)) = self.cmdline.take() else {
            return;
        };
        match key {
            "<Esc>" => {}
            "<BS>" => {
                if s.pop().is_some() {
                    self.cmdline = Some((prefix, s));
                }
            }
            "<CR>" => match prefix {
                ':' => self.ex(&s, st),
                _ => {
                    let forward = prefix == '/';
                    let pat = if s.is_empty() {
                        self.last_search
                            .as_ref()
                            .map(|l| l.0.clone())
                            .unwrap_or_default()
                    } else {
                        s
                    };
                    if !pat.is_empty() {
                        self.last_search = Some((pat.clone(), forward));
                        if let Some(p) = search(&st.buf, st.cursor, &pat, forward) {
                            st.cursor = p;
                        }
                    }
                    self.emit_cursor(st);
                }
            },
            k if k.chars().count() == 1 => {
                s.push_str(k);
                self.cmdline = Some((prefix, s));
            }
            _ => self.cmdline = Some((prefix, s)),
        }
    }

    fn ex(&mut self, cmd: &str, st: &mut St) {
        let cmd = cmd.trim();
        match cmd {
            "w" | "w!" => st.fx.push(Effect::Save),
            "q" | "q!" | "close" => st.fx.push(Effect::Close),
            "wq" | "x" | "wq!" => {
                st.fx.push(Effect::Save);
                st.fx.push(Effect::Close);
            }
            "noh" | "nohl" | "nohlsearch" => {}
            n => {
                if let Ok(line) = n.parse::<usize>() {
                    st.cursor =
                        first_non_blank(&st.buf, line_start_of(&st.buf, line.saturating_sub(1)));
                    self.emit_cursor(st);
                }
            }
        }
    }

    fn emit_cursor(&mut self, st: &mut St) {
        match self.mode {
            Mode::Normal => {
                st.cursor = clamp_normal(&st.buf, st.cursor);
                st.fx.push(Effect::Cursor(st.cursor));
            }
            Mode::Insert => st.fx.push(Effect::Caret(st.cursor)),
            Mode::Visual | Mode::VisualLine => {
                self.head = st.cursor;
                let (range, reversed) = self.visual_range(&st.buf);
                st.fx.push(Effect::Select {
                    range,
                    reversed,
                    head: self.head.min(st.buf.len()),
                });
            }
        }
    }

    fn visual_range(&self, buf: &str) -> (Range<usize>, bool) {
        let (a, h) = (self.anchor.min(buf.len()), self.head.min(buf.len()));
        let (lo, hi) = (a.min(h), a.max(h));
        let range = if self.mode == Mode::VisualLine {
            line_start(buf, lo)..line_end_incl(buf, hi)
        } else {
            lo..next(buf, hi)
        };
        (range, h < a)
    }

    fn enter_insert(&mut self, st: &mut St, at: usize, keys: Vec<String>) {
        self.mode = Mode::Insert;
        st.cursor = at;
        self.insert_base = Some((at, st.buf.len()));
        self.recording = Some(keys);
        st.fx.push(Effect::Caret(at));
    }

    fn set_reg(&mut self, st: &mut St, text: String, linewise: bool) {
        if self.use_clipboard {
            st.fx.push(Effect::SetClipboard(text.clone()));
        }
        self.reg = Register { text, linewise };
    }

    fn get_reg(&self, st: &St) -> Register {
        if self.use_clipboard
            && let Some(c) = &st.clipboard
            && *c != self.reg.text
        {
            return Register {
                text: c.clone(),
                linewise: c.ends_with('\n'),
            };
        }
        self.reg.clone()
    }

    fn record_dot(&mut self, keys: Vec<String>) {
        if !self.replaying {
            self.dot = Some(DotRecord {
                keys,
                inserted: None,
            });
        }
    }
}

#[cfg(test)]
mod tests;
