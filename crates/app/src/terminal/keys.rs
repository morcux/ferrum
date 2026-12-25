//! Keys and scrolling, as the bytes and lines a terminal expects.

use super::*;

/// Whole lines to scroll for a wheel / trackpad event (up is positive).
/// Pixel deltas add up in `carry` until they make a line, so a slow swipe
/// scrolls too; a wheel notch is at least one line.
pub(super) fn scroll_lines(delta: ScrollDelta, line_h: f32, carry: &mut f32) -> i32 {
    match delta {
        ScrollDelta::Lines(d) if d.y.abs() > 0. => {
            let n = d.y.round() as i32;
            if n == 0 { d.y.signum() as i32 } else { n }
        }
        ScrollDelta::Lines(_) => 0,
        ScrollDelta::Pixels(d) => {
            if line_h <= 0. {
                return 0;
            }
            // a change of direction drops what was left of the other one
            let y = f32::from(d.y);
            if y * *carry < 0. {
                *carry = 0.;
            }
            *carry += y;
            let n = (*carry / line_h).trunc();
            *carry -= n * line_h;
            n as i32
        }
    }
}

pub(super) fn key_bytes(k: &Keystroke, app_cursor: bool) -> Option<Vec<u8>> {
    let m = &k.modifiers;
    let arrow = |c: char| {
        if m.alt {
            match c {
                'D' => return b"\x1bb".to_vec(),
                'C' => return b"\x1bf".to_vec(),
                _ => {}
            }
        }
        if m.shift || m.control || m.alt {
            let code = 1 + (m.shift as u8) + 2 * (m.alt as u8) + 4 * (m.control as u8);
            format!("\x1b[1;{code}{c}").into_bytes()
        } else if app_cursor {
            format!("\x1bO{c}").into_bytes()
        } else {
            format!("\x1b[{c}").into_bytes()
        }
    };
    let bytes = match k.key.as_str() {
        "enter" => b"\r".to_vec(),
        "backspace" if m.alt => b"\x1b\x7f".to_vec(),
        "backspace" if m.control => b"\x08".to_vec(),
        "backspace" => b"\x7f".to_vec(),
        "tab" if m.shift => b"\x1b[Z".to_vec(),
        "tab" => b"\t".to_vec(),
        "escape" => b"\x1b".to_vec(),
        "up" => arrow('A'),
        "down" => arrow('B'),
        "right" => arrow('C'),
        "left" => arrow('D'),
        "home" => b"\x1b[H".to_vec(),
        "end" => b"\x1b[F".to_vec(),
        "pageup" => b"\x1b[5~".to_vec(),
        "pagedown" => b"\x1b[6~".to_vec(),
        "delete" => b"\x1b[3~".to_vec(),
        "insert" => b"\x1b[2~".to_vec(),
        "space" if m.control => vec![0],
        f if f.len() > 1 && f.starts_with('f') && f[1..].parse::<u8>().is_ok() => {
            let n: u8 = f[1..].parse().ok()?;
            match n {
                1 => b"\x1bOP".to_vec(),
                2 => b"\x1bOQ".to_vec(),
                3 => b"\x1bOR".to_vec(),
                4 => b"\x1bOS".to_vec(),
                5 => b"\x1b[15~".to_vec(),
                6..=10 => format!("\x1b[{}~", n + 11).into_bytes(),
                11 | 12 => format!("\x1b[{}~", n + 12).into_bytes(),
                _ => return None,
            }
        }
        key if m.control && key.chars().count() == 1 => {
            let c = key.chars().next()?.to_ascii_lowercase();
            match c {
                'a'..='z' => vec![c as u8 - b'a' + 1],
                '[' => vec![0x1b],
                '\\' => vec![0x1c],
                ']' => vec![0x1d],
                '^' | '6' => vec![0x1e],
                '_' | '-' => vec![0x1f],
                _ => return None,
            }
        }
        _ => {
            let text = k
                .key_char
                .clone()
                .or_else(|| (k.key == "space").then(|| " ".to_string()))?;
            let mut out = Vec::new();
            if m.alt && k.key_char.as_deref() == Some(k.key.as_str()) {
                out.push(0x1b);
            }
            out.extend(text.into_bytes());
            out
        }
    };
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::key_bytes;
    use gpui::{Keystroke, Modifiers};

    #[test]
    fn slow_trackpad_swipes_add_up_to_lines() {
        use super::scroll_lines;
        use gpui::{ScrollDelta, point, px};
        let mut carry = 0.;
        // 16px lines, a slow swipe of 3px steps: the old rounding never scrolled
        let total: i32 = (0..32)
            .map(|_| scroll_lines(ScrollDelta::Pixels(point(px(0.), px(3.))), 16., &mut carry))
            .sum();
        assert_eq!(total, 6); // 96px
        // turning back drops the leftover
        let back = scroll_lines(
            ScrollDelta::Pixels(point(px(0.), px(-17.))),
            16.,
            &mut carry,
        );
        assert_eq!(back, -1);
        // a fractional wheel notch still moves a line
        let mut c = 0.;
        assert_eq!(
            scroll_lines(ScrollDelta::Lines(point(0., -0.3)), 16., &mut c),
            -1
        );
    }

    fn ks(key: &str, ch: Option<&str>, ctrl: bool, alt: bool) -> Keystroke {
        Keystroke {
            modifiers: Modifiers {
                control: ctrl,
                alt,
                ..Default::default()
            },
            key: key.into(),
            key_char: ch.map(Into::into),
        }
    }

    #[test]
    fn maps_keys() {
        assert_eq!(key_bytes(&ks("c", None, true, false), false), Some(vec![3]));
        assert_eq!(
            key_bytes(&ks("up", None, false, false), true),
            Some(b"\x1bOA".to_vec())
        );
        assert_eq!(
            key_bytes(&ks("a", Some("a"), false, false), false),
            Some(b"a".to_vec())
        );
        assert_eq!(
            key_bytes(&ks("ж", Some("ж"), false, false), false),
            Some("ж".as_bytes().to_vec())
        );
        assert_eq!(
            key_bytes(&ks("enter", None, false, false), false),
            Some(b"\r".to_vec())
        );
        assert_eq!(
            key_bytes(&ks("left", None, false, true), false),
            Some(b"\x1bb".to_vec())
        );
    }
}
