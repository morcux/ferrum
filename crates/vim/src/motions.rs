//! Where a motion takes the cursor.

use super::*;

impl Vim {
    /// Returns the new position and how an operator should treat it.
    pub(super) fn motion(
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
