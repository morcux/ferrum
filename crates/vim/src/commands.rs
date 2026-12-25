//! Running normal and visual mode commands.

use super::*;

impl Vim {
    pub(super) fn run(&mut self, cmd: Cmd, keys: Vec<String>, st: &mut St) {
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

    pub(super) fn simple(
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

    pub(super) fn paste(&mut self, before: bool, count: usize, keys: Vec<String>, st: &mut St) {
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
}
