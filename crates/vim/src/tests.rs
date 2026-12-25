use super::*;

/// Applies effects like an editor would. Returns (text with `|` at the cursor, mode).
fn run_with(vim: &mut Vim, text: &str, keys: &[&str]) -> (String, Mode, Vec<Effect>) {
    let cur = text.find('|').expect("cursor marker");
    let mut buf = text.replacen('|', "", 1);
    let mut cursor = cur;
    let mut clipboard: Option<String> = None;
    let mut all = Vec::new();
    for k in keys {
        let out = vim.key(
            k,
            &Ctx {
                text: &buf,
                cursor,
                clipboard: clipboard.clone(),
                page_lines: 10,
            },
        );
        if !out.handled {
            // editor handles it: insert typed text
            if k.chars().count() == 1 {
                buf.insert_str(cursor, k);
                cursor += k.len();
            }
            continue;
        }
        for fx in out.effects {
            match &fx {
                Effect::Replace { range, text } => {
                    buf.replace_range(range.clone(), text);
                    cursor = range.start + text.len();
                }
                Effect::Cursor(p) | Effect::Caret(p) => cursor = *p,
                Effect::Select {
                    range, reversed, ..
                } => cursor = if *reversed { range.start } else { range.end },
                Effect::SetClipboard(c) => clipboard = Some(c.clone()),
                _ => {}
            }
            all.push(fx);
        }
    }
    let mut shown = buf.clone();
    shown.insert(cursor.min(buf.len()), '|');
    (shown, vim.mode(), all)
}

fn run(text: &str, keys: &str) -> String {
    let mut vim = Vim::new();
    run_with(&mut vim, text, &split(keys)).0
}

/// "d<Esc>w" -> ["d", "<Esc>", "w"]
fn split(keys: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < keys.len() {
        if keys[i..].starts_with('<')
            && let Some(e) = keys[i..].find('>')
            && e > 1
        {
            out.push(&keys[i..i + e + 1]);
            i += e + 1;
            continue;
        }
        let c = keys[i..].chars().next().unwrap();
        out.push(&keys[i..i + c.len_utf8()]);
        i += c.len_utf8();
    }
    out
}

#[test]
fn motions() {
    assert_eq!(run("|hello world", "w"), "hello |world");
    assert_eq!(run("|hello world", "e"), "hell|o world");
    assert_eq!(run("hello |world", "b"), "|hello world");
    assert_eq!(run("|foo.bar baz", "w"), "foo|.bar baz");
    assert_eq!(run("|foo.bar baz", "W"), "foo.bar |baz");
    assert_eq!(run("|abc", "$"), "ab|c");
    assert_eq!(run("  ab|c", "^"), "  |abc");
    assert_eq!(run("  ab|c", "0"), "|  abc");
    assert_eq!(run("|a\nb\nc", "G"), "a\nb\n|c");
    assert_eq!(run("a\nb\n|c", "gg"), "|a\nb\nc");
    assert_eq!(run("a\nb\n|c", "2G"), "a\n|b\nc");
    assert_eq!(run("|one two three", "2w"), "one two |three");
    assert_eq!(run("|a(b)c", "%"), "a(b|)c");
    assert_eq!(run("|abcabc", "fc;"), "abcab|c");
    assert_eq!(run("|abcabc", "tc"), "a|bcabc");
}

#[test]
fn vertical_keeps_column() {
    assert_eq!(run("abc|def\nx\nabcdef", "jj"), "abcdef\nx\nabc|def");
}

#[test]
fn operators() {
    assert_eq!(run("|hello world", "dw"), "|world");
    assert_eq!(run("|hello world", "cwhi<Esc>"), "h|i world");
    assert_eq!(run("a\n|b\nc", "dd"), "a\n|c");
    assert_eq!(run("a\nb\n|c", "dd"), "a\n|b");
    assert_eq!(run("|a\nb\nc", "2dd"), "|c");
    assert_eq!(run("|a\nb\nc", "dj"), "|c");
    assert_eq!(run("he|llo", "D"), "h|e");
    assert_eq!(run("he|llo", "x"), "he|lo");
    assert_eq!(run("he|llo", "3x"), "h|e");
    assert_eq!(run("he|llo world", "3x"), "he| world");
    assert_eq!(run("foo(a, |b)", "di("), "foo(|)");
    assert_eq!(run("say \"h|i\" now", "ci\"yo<Esc>"), "say \"y|o\" now");
    assert_eq!(run("one t|wo three", "daw"), "one |three");
    assert_eq!(run("|ab", "~"), "A|b");
    assert_eq!(run("|abc", "rx"), "|xbc");
    assert_eq!(run("|a\n  b", "J"), "a| b");
    assert_eq!(run("|x", ">>"), "    |x");
    assert_eq!(run("    |x", "<<"), "|x");
}

#[test]
fn yank_paste() {
    assert_eq!(run("|a\nb", "yyp"), "a\n|a\nb");
    assert_eq!(run("a\n|b", "yyP"), "a\n|b\nb");
    assert_eq!(run("|ab", "ylp"), "a|ab");
    assert_eq!(run("|hello world", "dwP"), "hello| world");
}

#[test]
fn insert_and_dot() {
    assert_eq!(run("|ab", "ix<Esc>"), "|xab");
    assert_eq!(run("|ab", "ax<Esc>"), "a|xb");
    assert_eq!(run("|ab", "Ax<Esc>"), "ab|x");
    assert_eq!(run("  |ab", "ox<Esc>"), "  ab\n  |x");
    assert_eq!(run("|ab", "Ox<Esc>"), "|x\nab");
    assert_eq!(run("|a b c", "x."), "|b c");
    assert_eq!(run("|a\nb\nc", "dd."), "|c");
    assert_eq!(run("|one two", "cwX<Esc>w."), "X |X");
}

#[test]
fn visual() {
    assert_eq!(run("|hello world", "vlld"), "|lo world");
    assert_eq!(run("a\n|b\nc", "Vd"), "a\n|c");
    assert_eq!(run("|hello", "vey$p"), "hellohell|o");
    assert_eq!(run("say h|ello you", "viwd"), "say | you");
    assert_eq!(run("|abc", "vl~"), "|ABc");
}

#[test]
fn undo_redo_effects() {
    let mut v = Vim::new();
    let (_, _, fx) = run_with(&mut v, "|a", &["2", "u", "<C-r>"]);
    assert_eq!(fx, vec![Effect::Undo, Effect::Undo, Effect::Redo]);
}

#[test]
fn search_and_ex() {
    assert_eq!(run("|foo bar foo", "/foo<CR>"), "foo bar |foo");
    assert_eq!(run("|foo bar foo", "/foo<CR>n"), "|foo bar foo");
    assert_eq!(run("|Foo bar foo", "/foo<CR>"), "Foo bar |foo"); // smartcase: lower matches Foo too
    assert_eq!(run("|foo bar foo", "*"), "foo bar |foo");
    assert_eq!(run("|a\nb\nc", ":3<CR>"), "a\nb\n|c");
    let mut v = Vim::new();
    let (_, _, fx) = run_with(&mut v, "|a", &[":", "w", "q", "<CR>"]);
    assert_eq!(fx, vec![Effect::Save, Effect::Close]);
}

#[test]
fn k_shows_hover() {
    let mut v = Vim::new();
    let (shown, mode, fx) = run_with(&mut v, "fo|o bar", &["K"]);
    assert_eq!((shown.as_str(), mode), ("fo|o bar", Mode::Normal));
    assert_eq!(fx.last(), Some(&Effect::Hover));
    let mut v = Vim::new();
    let ctx = Ctx {
        text: "foo bar\n",
        cursor: 4,
        clipboard: None,
        page_lines: 30,
    };
    assert!(v.key("g", &ctx).effects.is_empty());
    assert_eq!(v.key("d", &ctx).effects, vec![Effect::Definition(4)]);
    // still a motion prefix: gg
    v.key("g", &ctx);
    assert_eq!(v.key("g", &ctx).effects, vec![Effect::Cursor(0)]);
}

#[test]
fn insert_mode_passes_keys_through() {
    let mut v = Vim::new();
    let (t, mode, _) = run_with(&mut v, "|", &["i", "h", "i"]);
    assert_eq!((t.as_str(), mode), ("hi|", Mode::Insert));
}

#[test]
fn ukrainian_mappings() {
    let mut v = Vim::new();
    let m = |a: &str, b: &str| (vec![a.to_string()], vec![b.to_string()]);
    v.set_normal_mappings(vec![m("в", "d"), m("ц", "w"), m("ш", "i"), m("а", "f")]);
    assert_eq!(run_with(&mut v, "|hello world", &["в", "ц"]).0, "|world");
    // f's argument is literal: "fш" finds 'ш', not 'i'
    v.reset();
    assert_eq!(run_with(&mut v, "|aiш", &["а", "ш"]).0, "ai|ш");
}

#[test]
fn clipboard() {
    let mut v = Vim::new();
    v.set_use_system_clipboard(true);
    let (_, _, fx) = run_with(&mut v, "|ab", &["y", "l"]);
    assert!(fx.contains(&Effect::SetClipboard("a".into())));
    // paste from an external clipboard
    let mut v = Vim::new();
    v.set_use_system_clipboard(true);
    let out = v.key(
        "p",
        &Ctx {
            text: "ab",
            cursor: 0,
            clipboard: Some("XY".into()),
            page_lines: 10,
        },
    );
    assert!(out.effects.contains(&Effect::Replace {
        range: 1..1,
        text: "XY".into()
    }));
}

#[test]
fn esc_moves_left_and_unknown_ctrl_passes() {
    let mut v = Vim::new();
    let (t, mode, _) = run_with(&mut v, "|ab", &["A", "<Esc>"]);
    assert_eq!((t.as_str(), mode), ("a|b", Mode::Normal));
    let out = v.key(
        "<C-v>",
        &Ctx {
            text: "ab",
            cursor: 0,
            clipboard: None,
            page_lines: 10,
        },
    );
    assert!(!out.handled);
}
