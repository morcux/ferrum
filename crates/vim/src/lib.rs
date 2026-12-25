//! A UI-agnostic Vim engine (in the spirit of VSCodeVim).
//!
//! Feed it keys (`"a"`, `"$"`, `"<Esc>"`, `"<C-r>"`, ...) together with the
//! buffer text and cursor; it returns [`Effect`]s for the editor to apply.
//! Offsets are UTF-8 byte offsets. All edits in one call are emitted in order,
//! each relative to the buffer after the previous one.

use std::ops::Range;

mod text;
use text::*;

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

    // ---------- mappings ----------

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

    // ---------- dispatch ----------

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

    // ---------- commands ----------

    fn run(&mut self, cmd: Cmd, keys: Vec<String>, st: &mut St) {
        let count = cmd.count.unwrap_or(1).min(10_000);
        let visual = self.mode != Mode::Normal;
        if !matches!(cmd.kind, Kind::Motion(Motion::Down | Motion::Up)) {
            self.want_col = None;
        }
        match cmd.kind {
            Kind::Motion(m) => {
                if let Some((p, _)) = self.motion(st, st.cursor, m, count, cmd.count) {
                    st.cursor = p;
                }
                self.emit_cursor(st);
            }
            Kind::Op { op, target } if visual => {
                let _ = target;
                self.visual_op(op, keys, st);
            }
            Kind::Op { op, target } => {
                let range = match target {
                    Target::Lines(n) => {
                        let n = n * count;
                        let ls = line_start(&st.buf, st.cursor);
                        let mut le = st.cursor;
                        for _ in 0..n {
                            le = line_end_incl(&st.buf, le);
                            if le >= st.buf.len() {
                                break;
                            }
                        }
                        Some((
                            ls..line_end_incl(&st.buf, le.saturating_sub(1).max(ls)),
                            true,
                        ))
                    }
                    Target::Motion(m, c2) => {
                        let total = count * c2.unwrap_or(1);
                        let explicit = cmd.count.or(c2);
                        // `cw` on a word behaves like `ce`
                        let m = match (op, m) {
                            (Op::Change, Motion::Word(big))
                                if !char_at(&st.buf, st.cursor)
                                    .is_some_and(char::is_whitespace) =>
                            {
                                Motion::WordEnd(big)
                            }
                            _ => m,
                        };
                        self.motion(st, st.cursor, m, total, explicit)
                            .map(|(p, kind)| {
                                let start = st.cursor;
                                let (lo, hi) = (start.min(p), start.max(p));
                                if kind.linewise {
                                    (line_start(&st.buf, lo)..line_end_incl(&st.buf, hi), true)
                                } else if kind.inclusive {
                                    (lo..next(&st.buf, hi), false)
                                } else {
                                    // `dw` on the last word of a line stops at the line end
                                    let hi = if matches!(m, Motion::Word(_))
                                        && line_start(&st.buf, hi) != line_start(&st.buf, lo)
                                    {
                                        line_end(&st.buf, lo).max(lo)
                                    } else {
                                        hi
                                    };
                                    (lo..hi, false)
                                }
                            })
                    }
                    Target::Object(inner, ch) => {
                        text_object(&st.buf, st.cursor, inner, ch).map(|r| (r, false))
                    }
                };
                if let Some((range, linewise)) = range {
                    self.apply_op(op, range, linewise, keys, st);
                } else {
                    self.emit_cursor(st);
                }
            }
            Kind::Simple(s) => self.simple(s, count, cmd.count, keys, st),
        }
    }

    fn apply_op(
        &mut self,
        op: Op,
        mut range: Range<usize>,
        linewise: bool,
        keys: Vec<String>,
        st: &mut St,
    ) {
        let text = st.buf[range.clone()].to_string();
        match op {
            Op::Yank => {
                self.set_reg(st, text, linewise);
                if !linewise {
                    st.cursor = range.start;
                }
                self.emit_cursor(st);
            }
            Op::Delete => {
                // Deleting the last line(s) without a trailing newline: take the
                // preceding newline instead.
                let mut reg_text = text;
                if linewise && !reg_text.ends_with('\n') {
                    reg_text.push('\n');
                    if range.start > 0 {
                        range.start -= 1;
                    }
                }
                self.set_reg(st, reg_text, linewise);
                st.edit(range.clone(), "");
                st.cursor = if linewise {
                    first_non_blank(&st.buf, line_start(&st.buf, range.start.min(st.buf.len())))
                } else {
                    range.start
                };
                self.record_dot(keys);
                self.emit_cursor(st);
            }
            Op::Change => {
                if linewise {
                    // keep the newline and the indentation of the first line
                    let ls = range.start;
                    let indent: String = st.buf[ls..]
                        .chars()
                        .take_while(|c| *c == ' ' || *c == '\t')
                        .collect();
                    let end = if st.buf[..range.end].ends_with('\n') {
                        range.end - 1
                    } else {
                        range.end
                    };
                    self.set_reg(
                        st,
                        format!("{text}{}", if text.ends_with('\n') { "" } else { "\n" }),
                        true,
                    );
                    st.edit(ls..end, &indent);
                    let at = ls + indent.len();
                    self.enter_insert(st, at, keys);
                } else {
                    self.set_reg(st, text, false);
                    st.edit(range.clone(), "");
                    self.enter_insert(st, range.start, keys);
                }
            }
            Op::Indent | Op::Outdent => {
                self.shift_lines(
                    st,
                    range.start,
                    range.end.saturating_sub(1).max(range.start),
                    op == Op::Indent,
                );
                self.record_dot(keys);
                self.emit_cursor(st);
            }
        }
    }

    fn shift_lines(&mut self, st: &mut St, from: usize, to: usize, indent: bool) {
        let unit = if st.buf.lines().any(|l| l.starts_with('\t')) {
            "\t"
        } else {
            "    "
        };
        let first = line_index(&st.buf, from);
        let last = line_index(&st.buf, to);
        for li in (first..=last).rev() {
            let ls = line_start_of(&st.buf, li);
            let le = line_end(&st.buf, ls);
            if indent {
                if le > ls {
                    st.edit(ls..ls, unit);
                }
            } else {
                let line = &st.buf[ls..le];
                let n = if line.starts_with('\t') {
                    1
                } else {
                    line.chars().take(4).take_while(|c| *c == ' ').count()
                };
                if n > 0 {
                    st.edit(ls..ls + n, "");
                }
            }
        }
        st.cursor = first_non_blank(&st.buf, line_start_of(&st.buf, first));
    }

    fn visual_op(&mut self, op: Op, keys: Vec<String>, st: &mut St) {
        let (range, _) = self.visual_range(&st.buf);
        let linewise = self.mode == Mode::VisualLine;
        self.mode = Mode::Normal;
        self.apply_op(op, range, linewise, keys, st);
    }

    fn simple(
        &mut self,
        s: Simple,
        count: usize,
        explicit: Option<usize>,
        keys: Vec<String>,
        st: &mut St,
    ) {
        let visual = self.mode != Mode::Normal;
        match s {
            Simple::Visual(line) => {
                let target = if line { Mode::VisualLine } else { Mode::Visual };
                if self.mode == target {
                    self.mode = Mode::Normal;
                } else {
                    if self.mode == Mode::Normal {
                        self.anchor = st.cursor;
                    }
                    self.mode = target;
                }
                self.emit_cursor(st);
            }
            Simple::SwapEnds if visual => {
                std::mem::swap(&mut self.anchor, &mut self.head);
                st.cursor = self.head;
                self.emit_cursor(st);
            }
            Simple::SwapEnds => self.emit_cursor(st),
            Simple::Object(inner, ch) if visual => {
                if let Some(r) = text_object(&st.buf, st.cursor, inner, ch)
                    && r.end > r.start
                {
                    self.mode = Mode::Visual;
                    self.anchor = r.start;
                    st.cursor = prev(&st.buf, r.end);
                }
                self.emit_cursor(st);
            }
            Simple::Object(..) => self.emit_cursor(st),
            Simple::DeleteChar(back) if visual => {
                let _ = back;
                self.visual_op(Op::Delete, keys, st);
            }
            Simple::DeleteChar(back) => {
                let ls = line_start(&st.buf, st.cursor);
                let le = line_end(&st.buf, st.cursor);
                let range = if back {
                    let mut p = st.cursor;
                    for _ in 0..count {
                        if p > ls {
                            p = prev(&st.buf, p);
                        }
                    }
                    p..st.cursor
                } else {
                    let mut p = st.cursor;
                    for _ in 0..count {
                        if p < le {
                            p = next(&st.buf, p);
                        }
                    }
                    st.cursor..p
                };
                if !range.is_empty() {
                    let t = st.buf[range.clone()].to_string();
                    self.set_reg(st, t, false);
                    st.edit(range.clone(), "");
                    st.cursor = range.start;
                    self.record_dot(keys);
                }
                self.emit_cursor(st);
            }
            Simple::Substitute(line) => {
                if visual {
                    return self.visual_op(Op::Change, keys, st);
                }
                if line {
                    let ls = line_start(&st.buf, st.cursor);
                    let mut le = st.cursor;
                    for _ in 1..count {
                        le = line_end_incl(&st.buf, le);
                    }
                    let r = ls..line_end_incl(&st.buf, le);
                    self.apply_op(Op::Change, r, true, keys, st);
                } else {
                    let le = line_end(&st.buf, st.cursor);
                    let mut p = st.cursor;
                    for _ in 0..count {
                        if p < le {
                            p = next(&st.buf, p);
                        }
                    }
                    self.apply_op(Op::Change, st.cursor..p, false, keys, st);
                }
            }
            Simple::ToLineEnd(op) => {
                if visual {
                    // D / C / Y in visual mode act on whole lines
                    self.mode = Mode::VisualLine;
                    return self.visual_op(op, keys, st);
                }
                let mut end = st.cursor;
                for i in 0..count {
                    if i > 0 {
                        end = line_end_incl(&st.buf, end);
                    }
                    end = line_end(&st.buf, end);
                }
                if op == Op::Yank {
                    // Y = yy (VSCodeVim default)
                    let r = line_start(&st.buf, st.cursor)..line_end_incl(&st.buf, end);
                    self.apply_op(Op::Yank, r, true, keys, st);
                } else {
                    self.apply_op(op, st.cursor..end, false, keys, st);
                }
            }
            Simple::Paste(before) => self.paste(before, count, keys, st),
            Simple::Undo => {
                for _ in 0..count {
                    st.fx.push(Effect::Undo);
                }
            }
            Simple::Redo => {
                for _ in 0..count {
                    st.fx.push(Effect::Redo);
                }
            }
            Simple::Insert(how) => {
                if visual {
                    self.mode = Mode::Normal;
                }
                let ls = line_start(&st.buf, st.cursor);
                let le = line_end(&st.buf, st.cursor);
                let at = match how {
                    InsertAt::Before => st.cursor,
                    InsertAt::After => {
                        if st.cursor < le {
                            next(&st.buf, st.cursor)
                        } else {
                            st.cursor
                        }
                    }
                    InsertAt::LineStart => first_non_blank(&st.buf, ls),
                    InsertAt::LineEnd => le,
                    InsertAt::Below | InsertAt::Above => {
                        let indent: String = st.buf[ls..]
                            .chars()
                            .take_while(|c| *c == ' ' || *c == '\t')
                            .collect();
                        if how == InsertAt::Below {
                            st.edit(le..le, &format!("\n{indent}"));
                            le + 1 + indent.len()
                        } else {
                            st.edit(ls..ls, &format!("{indent}\n"));
                            ls + indent.len()
                        }
                    }
                };
                self.enter_insert(st, at, keys);
            }
            Simple::Join => {
                let n = if visual {
                    let (r, _) = self.visual_range(&st.buf);
                    self.mode = Mode::Normal;
                    st.cursor = r.start;
                    (line_index(&st.buf, r.end.saturating_sub(1)) - line_index(&st.buf, r.start))
                        .max(1)
                } else {
                    count.saturating_sub(1).max(1)
                };
                for _ in 0..n {
                    let le = line_end(&st.buf, st.cursor);
                    if le >= st.buf.len() {
                        break;
                    }
                    let next_ws = st.buf[le + 1..]
                        .chars()
                        .take_while(|c| *c == ' ' || *c == '\t')
                        .map(char::len_utf8)
                        .sum::<usize>();
                    let next_char = st.buf[le + 1 + next_ws..].chars().next();
                    let sep = if le == line_start(&st.buf, le)
                        || matches!(next_char, Some(')') | Some('\n') | None)
                    {
                        ""
                    } else {
                        " "
                    };
                    st.edit(le..le + 1 + next_ws, sep);
                    st.cursor = le;
                }
                self.record_dot(keys);
                self.emit_cursor(st);
            }
            Simple::ToggleCase => {
                let range = if visual {
                    let (r, _) = self.visual_range(&st.buf);
                    self.mode = Mode::Normal;
                    r
                } else {
                    let le = line_end(&st.buf, st.cursor);
                    let mut p = st.cursor;
                    for _ in 0..count {
                        if p < le {
                            p = next(&st.buf, p);
                        }
                    }
                    st.cursor..p
                };
                let toggled: String = st.buf[range.clone()]
                    .chars()
                    .flat_map(|c| {
                        if c.is_uppercase() {
                            c.to_lowercase().collect::<Vec<_>>()
                        } else {
                            c.to_uppercase().collect()
                        }
                    })
                    .collect();
                st.edit(range.clone(), &toggled);
                st.cursor = if visual {
                    range.start
                } else {
                    (range.start + toggled.len()).min(line_end(&st.buf, range.start))
                };
                self.record_dot(keys);
                self.emit_cursor(st);
            }
            Simple::ReplaceChar(c) => {
                if visual {
                    let (r, _) = self.visual_range(&st.buf);
                    self.mode = Mode::Normal;
                    let rep: String = st.buf[r.clone()]
                        .chars()
                        .map(|x| if x == '\n' { x } else { c })
                        .collect();
                    st.edit(r.clone(), &rep);
                    st.cursor = r.start;
                } else {
                    let le = line_end(&st.buf, st.cursor);
                    let mut p = st.cursor;
                    let mut n = 0;
                    while n < count && p < le {
                        p = next(&st.buf, p);
                        n += 1;
                    }
                    if n == count {
                        let rep = c.to_string().repeat(count);
                        st.edit(st.cursor..p, &rep);
                        st.cursor += rep.len() - c.len_utf8();
                    }
                }
                self.record_dot(keys);
                self.emit_cursor(st);
            }
            Simple::Repeat => {
                if let Some(dot) = self.dot.clone() {
                    self.replaying = true;
                    for _ in 0..count {
                        for k in &dot.keys {
                            self.feed(k, st);
                        }
                        if self.mode == Mode::Insert {
                            if let Some(ins) = &dot.inserted {
                                st.edit(st.cursor..st.cursor, ins);
                                st.cursor += ins.len();
                            }
                            self.insert_key("<Esc>", st);
                        }
                    }
                    self.replaying = false;
                }
            }
            Simple::SearchWord(forward) => {
                if let Some(r) = word_at(&st.buf, st.cursor) {
                    let w = st.buf[r].to_string();
                    self.last_search = Some((w.clone(), forward));
                    if let Some(p) = search(&st.buf, st.cursor, &w, forward) {
                        st.cursor = p;
                    }
                }
                self.emit_cursor(st);
            }
            Simple::CmdLine(c) => {
                self.cmdline = Some((c, String::new()));
            }
            Simple::Hover => {
                self.emit_cursor(st);
                st.fx.push(Effect::Hover);
            }
            Simple::Definition => st.fx.push(Effect::Definition(st.cursor)),
            Simple::Nop => self.emit_cursor(st),
        }
        let _ = explicit;
    }

    fn paste(&mut self, before: bool, count: usize, keys: Vec<String>, st: &mut St) {
        let reg = self.get_reg(st);
        if reg.text.is_empty() {
            return;
        }
        if self.mode != Mode::Normal {
            let (r, _) = self.visual_range(&st.buf);
            let was_line = self.mode == Mode::VisualLine;
            self.mode = Mode::Normal;
            let replaced = st.buf[r.clone()].to_string();
            let mut text = reg.text.repeat(count);
            if was_line && !text.ends_with('\n') {
                text.push('\n');
            }
            st.edit(r.clone(), &text);
            st.cursor = r.start;
            self.set_reg(st, replaced, was_line);
            self.record_dot(keys);
            self.emit_cursor(st);
            return;
        }
        let text = reg.text.repeat(count);
        if reg.linewise {
            let mut text = text;
            if !text.ends_with('\n') {
                text.push('\n');
            }
            let at = if before {
                line_start(&st.buf, st.cursor)
            } else {
                let e = line_end_incl(&st.buf, st.cursor);
                if e == st.buf.len() && !st.buf.ends_with('\n') && !st.buf.is_empty() {
                    // last line without trailing newline
                    let n = st.buf.len();
                    st.edit(n..n, "\n");
                    n + 1
                } else {
                    e
                }
            };
            st.edit(at..at, &text);
            st.cursor = first_non_blank(&st.buf, at);
        } else {
            let at = if before || char_at(&st.buf, st.cursor).is_none_or(|c| c == '\n') {
                st.cursor
            } else {
                next(&st.buf, st.cursor)
            };
            st.edit(at..at, &text);
            st.cursor = prev(&st.buf, at + text.len());
        }
        self.record_dot(keys);
        self.emit_cursor(st);
    }

    /// Returns the new position and how an operator should treat it.
    fn motion(
        &mut self,
        st: &St,
        pos: usize,
        m: Motion,
        count: usize,
        explicit: Option<usize>,
    ) -> Option<(usize, MotionKind)> {
        let b = &st.buf;
        let excl = MotionKind {
            linewise: false,
            inclusive: false,
        };
        let incl = MotionKind {
            linewise: false,
            inclusive: true,
        };
        let lines = MotionKind {
            linewise: true,
            inclusive: false,
        };
        let mut p = pos;
        let kind = match m {
            Motion::Left => {
                let ls = line_start(b, p);
                for _ in 0..count {
                    if p > ls {
                        p = prev(b, p);
                    }
                }
                excl
            }
            Motion::Right => {
                let le = line_end(b, p);
                for _ in 0..count {
                    if p < le {
                        p = next(b, p);
                    }
                }
                // normal mode clamps to the last char; operators may reach le
                excl
            }
            Motion::Down | Motion::Up => {
                let col = *self.want_col.get_or_insert_with(|| col_of(b, pos));
                let li = line_index(b, p);
                let last = line_index(b, b.len());
                let target = if m == Motion::Down {
                    (li + count).min(last)
                } else {
                    li.saturating_sub(count)
                };
                if target == li && count > 0 {
                    return None;
                }
                p = pos_at_col(b, line_start_of(b, target), col);
                lines
            }
            Motion::HalfDown | Motion::HalfUp => {
                let col = col_of(b, pos);
                let li = line_index(b, p);
                let last = line_index(b, b.len());
                let step = (st.page / 2).max(1) * count;
                let target = if m == Motion::HalfDown {
                    (li + step).min(last)
                } else {
                    li.saturating_sub(step)
                };
                p = pos_at_col(b, line_start_of(b, target), col);
                lines
            }
            Motion::Word(big) => {
                for _ in 0..count {
                    p = word_fwd(b, p, big);
                }
                excl
            }
            Motion::WordBack(big) => {
                for _ in 0..count {
                    p = word_back(b, p, big);
                }
                excl
            }
            Motion::WordEnd(big) => {
                for _ in 0..count {
                    p = word_end(b, p, big);
                }
                incl
            }
            Motion::LineStart => {
                p = line_start(b, p);
                excl
            }
            Motion::FirstNonBlank => {
                p = first_non_blank(b, line_start(b, p));
                excl
            }
            Motion::LineEnd => {
                for i in 0..count {
                    if i > 0 {
                        p = line_end_incl(b, p).min(b.len());
                    }
                    p = line_end(b, p);
                }
                // $ is inclusive of the last char
                if p > line_start(b, p) {
                    p = prev(b, p);
                }
                incl
            }
            Motion::FileStart => {
                p = first_non_blank(
                    b,
                    line_start_of(b, explicit.map_or(0, |n| n.saturating_sub(1))),
                );
                lines
            }
            Motion::FileEnd => {
                let li = match explicit {
                    Some(n) => n.saturating_sub(1),
                    None => line_index(
                        b,
                        b.len()
                            .saturating_sub(if b.ends_with('\n') { 1 } else { 0 }),
                    ),
                };
                p = first_non_blank(b, line_start_of(b, li));
                lines
            }
            Motion::ParaFwd => {
                for _ in 0..count {
                    p = para_fwd(b, p);
                }
                excl
            }
            Motion::ParaBack => {
                for _ in 0..count {
                    p = para_back(b, p);
                }
                excl
            }
            Motion::MatchPair => {
                p = match_pair(b, p)?;
                incl
            }
            Motion::Find { ch, forward, till } => {
                self.last_find = Some((ch, forward, till));
                p = find_in_line(b, p, ch, forward, till, count)?;
                if forward { incl } else { excl }
            }
            Motion::RepeatFind(reverse) => {
                let (ch, fwd, till) = self.last_find?;
                let forward = fwd != reverse;
                // `;` after `t` must skip the adjacent match
                let start = if till {
                    if forward { next(b, p) } else { prev(b, p) }
                } else {
                    p
                };
                p = find_in_line(b, start, ch, forward, till, count)?;
                if forward { incl } else { excl }
            }
            Motion::SearchNext(reverse) => {
                let (pat, fwd) = self.last_search.clone()?;
                for _ in 0..count {
                    p = search(b, p, &pat, fwd != reverse)?;
                }
                excl
            }
        };
        Some((p, kind))
    }
}

// ---------- key grammar ----------

#[derive(Clone, Copy, PartialEq, Debug)]
enum Op {
    Delete,
    Change,
    Yank,
    Indent,
    Outdent,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Motion {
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
struct MotionKind {
    linewise: bool,
    inclusive: bool,
}

#[derive(Clone, Copy, Debug)]
enum Target {
    Lines(usize),
    Motion(Motion, Option<usize>),
    Object(bool, char),
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum InsertAt {
    Before,
    After,
    LineStart,
    LineEnd,
    Below,
    Above,
}

#[derive(Clone, Copy, Debug)]
enum Simple {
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
enum Kind {
    Motion(Motion),
    Op { op: Op, target: Target },
    Simple(Simple),
}

#[derive(Debug)]
struct Cmd {
    count: Option<usize>,
    kind: Kind,
}

enum Parse {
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

fn parse(keys: &[String], visual: bool) -> Parse {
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

#[cfg(test)]
mod tests;
