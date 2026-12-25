use std::borrow::Cow;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use alacritty_terminal::event::{Event as TermEvent, EventListener, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg};
use alacritty_terminal::grid::Scroll;
use alacritty_terminal::index::{Column, Line, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::test::TermSize;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::tty;
use alacritty_terminal::vte::ansi::{Color as AnsiColor, NamedColor, Rgb};
use gpui::*;
use gpui_component::ActiveTheme as _;
use tokio::sync::mpsc;

use crate::ui::wb;

actions!(terminal, [SendTab, SendBackTab]);

/// gpui-component's Root binds tab / shift-tab to focus navigation, and key
/// bindings win over `on_key_down`. Bindings in the deeper "Terminal" context
/// take precedence and hand the keys back to the shell.
///
/// Call this after every other `bind_keys`: a binding without a context ranks
/// as deep as the focused element, so among those the later one wins.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", SendTab, Some("Terminal")),
        KeyBinding::new("shift-tab", SendBackTab, Some("Terminal")),
    ]);
    // Keys the shell needs that the workbench (or Root's ctrl-c copy) binds
    // globally: `NoAction` in the terminal's context drops those bindings, so
    // the key arrives in `on_key` and goes to the shell.
    cx.bind_keys(
        SHELL_KEYS
            .iter()
            .map(|k| KeyBinding::new(k, NoAction, Some("Terminal"))),
    );
}

/// Ctrl+R (history search) and Ctrl+G everywhere. Off macOS the workbench
/// shortcuts are on Ctrl too: like VS Code there, the shell keeps the editing
/// ones (Ctrl+P / Ctrl+B / Ctrl+J / Ctrl+Q stay with the workbench).
#[cfg(target_os = "macos")]
const SHELL_KEYS: &[&str] = &["ctrl-r", "ctrl-g"];
#[cfg(not(target_os = "macos"))]
const SHELL_KEYS: &[&str] = &[
    "ctrl-r", "ctrl-g", "ctrl-c", "ctrl-s", "ctrl-w", "ctrl-o", "ctrl-l",
];

#[derive(Clone)]
struct Listener(mpsc::UnboundedSender<TermEvent>);

impl EventListener for Listener {
    fn send_event(&self, event: TermEvent) {
        let _ = self.0.send(event);
    }
}

pub enum TerminalEvent {
    Exited,
    TitleChanged,
}

/// Whole lines to scroll for a wheel / trackpad event (up is positive).
/// Pixel deltas add up in `carry` until they make a line, so a slow swipe
/// scrolls too; a wheel notch is at least one line.
fn scroll_lines(delta: ScrollDelta, line_h: f32, carry: &mut f32) -> i32 {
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

pub struct TerminalView {
    term: Arc<FairMutex<Term<Listener>>>,
    tx: EventLoopSender,
    focus: FocusHandle,
    pub cwd: PathBuf,
    pub title: Option<String>,
    size: (usize, usize),
    cell: Size<Pixels>,
    origin: gpui::Point<Pixels>,
    selecting: bool,
    /// Trackpad travel not yet worth a whole line: a slow swipe sends many
    /// events of a few pixels each, every one of them under a line.
    scroll_px: f32,
    _events: Task<()>,
}

impl EventEmitter<TerminalEvent> for TerminalView {}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

pub struct Shell {
    term: Arc<FairMutex<Term<Listener>>>,
    tx: EventLoopSender,
    events: mpsc::UnboundedReceiver<TermEvent>,
    cwd: PathBuf,
}

impl Shell {
    pub fn spawn(cwd: PathBuf) -> anyhow::Result<Self> {
        let (ev_tx, events) = mpsc::unbounded_channel();
        let listener = Listener(ev_tx);
        let term = Term::new(Config::default(), &TermSize::new(80, 24), listener.clone());
        let term = Arc::new(FairMutex::new(term));
        let mut env = HashMap::new();
        env.insert("TERM".to_string(), "xterm-256color".to_string());
        env.insert("COLORTERM".to_string(), "truecolor".to_string());
        env.insert("TERM_PROGRAM".to_string(), "ferrum".to_string());
        let options = tty::Options {
            shell: None,
            working_directory: Some(cwd.clone()),
            drain_on_exit: false,
            env,
        };
        let window_size = WindowSize {
            num_lines: 24,
            num_cols: 80,
            cell_width: 8,
            cell_height: 16,
        };
        let pty = tty::new(&options, window_size, 0)?;
        let event_loop = EventLoop::new(term.clone(), listener, pty, false, false)?;
        let tx = event_loop.channel();
        event_loop.spawn();
        Ok(Self {
            term,
            tx,
            events,
            cwd,
        })
    }
}

impl TerminalView {
    pub fn new(shell: Shell, cx: &mut Context<Self>) -> Self {
        let Shell {
            term,
            tx,
            events: mut ev_rx,
            cwd,
        } = shell;
        let size = (80, 24);
        let events = cx.spawn(async move |this, cx| {
            while let Some(ev) = ev_rx.recv().await {
                let mut batch = vec![ev];
                while let Ok(more) = ev_rx.try_recv() {
                    batch.push(more);
                }
                let alive = this.update(cx, |this, cx| {
                    for ev in batch {
                        this.on_term_event(ev, cx);
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        });
        Self {
            term,
            tx,
            focus: cx.focus_handle(),
            cwd,
            title: None,
            size,
            cell: size_px(px(8.), px(16.)),
            origin: gpui::Point::default(),
            selecting: false,
            scroll_px: 0.,
            _events: events,
        }
    }

    fn on_term_event(&mut self, ev: TermEvent, cx: &mut Context<Self>) {
        match ev {
            TermEvent::PtyWrite(s) => self.write(s.into_bytes()),
            TermEvent::Title(t) => {
                self.title = Some(t);
                cx.emit(TerminalEvent::TitleChanged);
            }
            TermEvent::ResetTitle => {
                self.title = None;
                cx.emit(TerminalEvent::TitleChanged);
            }
            TermEvent::ClipboardStore(_, text) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text))
            }
            TermEvent::ClipboardLoad(_, format) => {
                let text = cx
                    .read_from_clipboard()
                    .and_then(|c| c.text())
                    .unwrap_or_default();
                self.write(format(&text).into_bytes());
            }
            TermEvent::TextAreaSizeRequest(format) => {
                let s = format(self.window_size());
                self.write(s.into_bytes());
            }
            TermEvent::Exit | TermEvent::ChildExit(_) => cx.emit(TerminalEvent::Exited),
            _ => {}
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus, cx);
    }

    pub fn shutdown(&self) {
        let _ = self.tx.send(Msg::Shutdown);
    }

    fn write(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        let _ = self.tx.send(Msg::Input(bytes.into()));
    }

    pub fn send_text(&self, text: &str) {
        self.write(text.as_bytes().to_vec());
    }

    fn window_size(&self) -> WindowSize {
        WindowSize {
            num_lines: self.size.1 as u16,
            num_cols: self.size.0 as u16,
            cell_width: f32::from(self.cell.width) as u16,
            cell_height: f32::from(self.cell.height) as u16,
        }
    }

    fn layout(&mut self, bounds: Bounds<Pixels>, cell: Size<Pixels>) {
        self.origin = bounds.origin;
        let cols = ((bounds.size.width / cell.width).floor() as usize).max(2);
        let lines = ((bounds.size.height / cell.height).floor() as usize).max(1);
        if (cols, lines) != self.size || cell != self.cell {
            self.size = (cols, lines);
            self.cell = cell;
            self.term.lock().resize(TermSize::new(cols, lines));
            let _ = self.tx.send(Msg::Resize(self.window_size()));
        }
    }

    fn point_at(&self, pos: gpui::Point<Pixels>) -> (Point_, Side) {
        let x = f32::from(pos.x - self.origin.x).max(0.);
        let y = f32::from(pos.y - self.origin.y).max(0.);
        let cw = f32::from(self.cell.width);
        let col = ((x / cw) as usize).min(self.size.0.saturating_sub(1));
        let row = ((y / f32::from(self.cell.height)) as usize).min(self.size.1.saturating_sub(1));
        let side = if x % cw > cw / 2. {
            Side::Right
        } else {
            Side::Left
        };
        let offset = self.term.lock().grid().display_offset() as i32;
        (Point_::new(Line(row as i32 - offset), Column(col)), side)
    }

    fn copy(&self, cx: &mut App) -> bool {
        match self
            .term
            .lock()
            .selection_to_string()
            .filter(|s| !s.is_empty())
        {
            Some(text) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                true
            }
            None => false,
        }
    }

    fn paste(&self, cx: &mut App) {
        let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) else {
            return;
        };
        let bracketed = self.term.lock().mode().contains(TermMode::BRACKETED_PASTE);
        let text = text.replace("\r\n", "\r").replace('\n', "\r");
        if bracketed {
            self.send_text(&format!("\x1b[200~{}\x1b[201~", text.replace('\x1b', "")));
        } else {
            self.send_text(&text);
        }
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        let m = &k.modifiers;
        let mac = cfg!(target_os = "macos");
        let key = k.key.to_ascii_lowercase();
        // ⌘C / ⌘V on macOS; Ctrl+Shift+C / Ctrl+Shift+V elsewhere, where
        // plain Ctrl+C belongs to the shell.
        let clipboard = if mac {
            m.platform
        } else {
            m.control && m.shift && !m.alt && !m.platform
        };
        if clipboard && key == "c" {
            // without a selection ⌘C stays free for others; Ctrl+Shift+C must not turn into ^C
            if self.copy(cx) || !mac {
                cx.stop_propagation();
                cx.notify();
            }
            return;
        }
        if clipboard && key == "v" {
            self.paste(cx);
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if m.platform {
            if !mac {
                return; // Super+key is the desktop's
            }
            match key.as_str() {
                "k" => {
                    let mut term = self.term.lock();
                    term.grid_mut().clear_history();
                    drop(term);
                    self.send_text("\x0c");
                }
                "left" => self.send_text("\x01"),
                "right" => self.send_text("\x05"),
                "backspace" => self.send_text("\x15"),
                _ => return,
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        let app_cursor = self.term.lock().mode().contains(TermMode::APP_CURSOR);
        let Some(bytes) = key_bytes(k, app_cursor) else {
            return;
        };
        cx.stop_propagation();
        let _ = window;
        self.send_key(bytes, cx);
    }

    fn send_key(&mut self, bytes: impl Into<Cow<'static, [u8]>>, cx: &mut Context<Self>) {
        {
            let mut term = self.term.lock();
            term.selection = None;
            term.scroll_display(Scroll::Bottom);
        }
        self.write(bytes);
        cx.notify();
    }

    fn on_scroll(&mut self, ev: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        if ev.touch_phase == TouchPhase::Started {
            self.scroll_px = 0.;
        }
        let lines = scroll_lines(ev.delta, f32::from(self.cell.height), &mut self.scroll_px);
        if lines == 0 {
            return;
        }
        let mode = *self.term.lock().mode();
        let count = lines.unsigned_abs() as usize;
        if mode.intersects(TermMode::MOUSE_MODE) {
            // the program asked for the mouse (vim, htop, less --mouse): wheel reports
            let (point, _) = self.point_at(ev.position);
            let offset = self.term.lock().grid().display_offset() as i32;
            let (col, row) = (point.column.0 + 1, (point.line.0 + offset) as usize + 1);
            let button = if lines > 0 { 64 } else { 65 };
            let report = if mode.contains(TermMode::SGR_MOUSE) {
                format!("\x1b[<{button};{col};{row}M")
            } else {
                let b = |v: usize| char::from_u32((32 + v).min(255) as u32).unwrap_or(' ');
                format!("\x1b[M{}{}{}", b(button), b(col), b(row))
            };
            self.send_text(&report.repeat(count));
        } else if mode.contains(TermMode::ALT_SCREEN) && mode.contains(TermMode::ALTERNATE_SCROLL) {
            // full-screen programs without mouse support scroll by arrow keys
            let key = match (lines > 0, mode.contains(TermMode::APP_CURSOR)) {
                (true, true) => "\x1bOA",
                (true, false) => "\x1b[A",
                (false, true) => "\x1bOB",
                (false, false) => "\x1b[B",
            };
            self.send_text(&key.repeat(count));
        } else {
            self.term.lock().scroll_display(Scroll::Delta(lines));
        }
        cx.notify();
    }

    fn render_rows(&self, cx: &App) -> Vec<AnyElement> {
        let palette = Palette::from_theme(cx);
        let term = self.term.lock();
        let content = term.renderable_content();
        let offset = content.display_offset as i32;
        let selection = content.selection;
        let show_cursor = content.mode.contains(TermMode::SHOW_CURSOR) && offset == 0;
        let cursor = content.cursor.point;
        let colors = content.colors;
        type Highlights = Vec<(std::ops::Range<usize>, HighlightStyle)>;
        let mut rows: Vec<(String, Highlights)> = (0..self.size.1)
            .map(|_| (String::new(), Vec::new()))
            .collect();
        for cell in content.display_iter {
            let row = (cell.point.line.0 + offset) as usize;
            let Some((text, styles)) = rows.get_mut(row) else {
                continue;
            };
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            let mut fg = palette.resolve(&cell.fg, colors, true);
            let mut bg = palette.resolve(&cell.bg, colors, false);
            if cell.flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if cell.flags.contains(Flags::DIM) {
                fg = fg.opacity(0.6);
            }
            let selected = selection.is_some_and(|s| s.contains(cell.point));
            let at_cursor = show_cursor && cell.point == cursor;
            if selected {
                bg = palette.selection;
            }
            if at_cursor {
                bg = palette.cursor;
                fg = palette.background;
            }
            let ch = if cell.flags.contains(Flags::HIDDEN) || cell.c == '\0' {
                ' '
            } else {
                cell.c
            };
            let start = text.len();
            text.push(ch);
            let style =
                HighlightStyle {
                    color: Some(fg),
                    background_color: (bg != palette.background).then_some(bg),
                    font_weight: cell.flags.contains(Flags::BOLD).then_some(FontWeight::BOLD),
                    font_style: cell
                        .flags
                        .contains(Flags::ITALIC)
                        .then_some(FontStyle::Italic),
                    underline: cell.flags.intersects(Flags::ALL_UNDERLINES).then(|| {
                        UnderlineStyle {
                            thickness: px(1.),
                            color: Some(fg),
                            wavy: cell.flags.contains(Flags::UNDERCURL),
                        }
                    }),
                    strikethrough: cell.flags.contains(Flags::STRIKEOUT).then(|| {
                        StrikethroughStyle {
                            thickness: px(1.),
                            color: Some(fg),
                        }
                    }),
                    ..Default::default()
                };
            match styles.last_mut() {
                Some((range, last)) if *last == style && range.end == start => {
                    range.end = text.len()
                }
                _ => styles.push((start..text.len(), style)),
            }
        }
        rows.into_iter()
            .map(|(text, styles)| {
                div()
                    .h(self.cell.height)
                    .whitespace_nowrap()
                    .child(StyledText::new(text).with_highlights(styles))
                    .into_any_element()
            })
            .collect()
    }
}

type Point_ = alacritty_terminal::index::Point;

fn size_px(w: Pixels, h: Pixels) -> Size<Pixels> {
    Size {
        width: w,
        height: h,
    }
}

fn key_bytes(k: &Keystroke, app_cursor: bool) -> Option<Vec<u8>> {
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

struct Palette {
    ansi: [Hsla; 16],
    foreground: Hsla,
    background: Hsla,
    cursor: Hsla,
    selection: Hsla,
}

impl Palette {
    fn from_theme(cx: &App) -> Self {
        const NAMES: [&str; 16] = [
            "Black",
            "Red",
            "Green",
            "Yellow",
            "Blue",
            "Magenta",
            "Cyan",
            "White",
            "BrightBlack",
            "BrightRed",
            "BrightGreen",
            "BrightYellow",
            "BrightBlue",
            "BrightMagenta",
            "BrightCyan",
            "BrightWhite",
        ];
        const DEFAULTS: [u32; 16] = [
            0x000000, 0xcd3131, 0x0dbc79, 0xe5e510, 0x2472c8, 0xbc3fbc, 0x11a8cd, 0xe5e5e5,
            0x666666, 0xf14c4c, 0x23d18b, 0xf5f543, 0x3b8eea, 0xd670d6, 0x29b8db, 0xe5e5e5,
        ];
        let color = |key: &str, fallback: Hsla| {
            let c = wb(cx, key);
            if c.a > 0. { c } else { fallback }
        };
        let ansi = std::array::from_fn(|i| {
            color(
                &format!("terminal.ansi{}", NAMES[i]),
                rgb(DEFAULTS[i]).into(),
            )
        });
        let background = color(
            "terminal.background",
            color("panel.background", wb(cx, "editor.background")),
        );
        let foreground = color("terminal.foreground", wb(cx, "foreground"));
        Self {
            ansi,
            foreground,
            background,
            cursor: color("terminalCursor.foreground", foreground),
            selection: color(
                "terminal.selectionBackground",
                wb(cx, "editor.selectionBackground"),
            ),
        }
    }

    fn rgb(c: Rgb) -> Hsla {
        Rgba {
            r: c.r as f32 / 255.,
            g: c.g as f32 / 255.,
            b: c.b as f32 / 255.,
            a: 1.,
        }
        .into()
    }

    fn resolve(
        &self,
        c: &AnsiColor,
        overrides: &alacritty_terminal::term::color::Colors,
        fg: bool,
    ) -> Hsla {
        match c {
            AnsiColor::Spec(rgb) => Self::rgb(*rgb),
            AnsiColor::Indexed(i) => self.indexed(*i as usize, overrides),
            AnsiColor::Named(n) => {
                let i = *n as usize;
                if let Some(rgb) = overrides[i] {
                    return Self::rgb(rgb);
                }
                match n {
                    NamedColor::Foreground | NamedColor::BrightForeground => self.foreground,
                    NamedColor::DimForeground => self.foreground.opacity(0.7),
                    NamedColor::Background => self.background,
                    NamedColor::Cursor => self.cursor,
                    _ if i < 16 => self.ansi[i],
                    _ if (NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize)
                        .contains(&i) =>
                    {
                        self.ansi[i - NamedColor::DimBlack as usize].opacity(0.7)
                    }
                    _ if fg => self.foreground,
                    _ => self.background,
                }
            }
        }
    }

    fn indexed(&self, i: usize, overrides: &alacritty_terminal::term::color::Colors) -> Hsla {
        if let Some(rgb) = overrides[i] {
            return Self::rgb(rgb);
        }
        if i < 16 {
            return self.ansi[i];
        }
        if i < 232 {
            let i = i - 16;
            let level = |v: usize| if v == 0 { 0 } else { (55 + v * 40) as u8 };
            return Self::rgb(Rgb {
                r: level(i / 36),
                g: level((i / 6) % 6),
                b: level(i % 6),
            });
        }
        let v = (8 + (i - 232) * 10) as u8;
        Self::rgb(Rgb { r: v, g: v, b: v })
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let font_family = cx.theme().mono_font_family.clone();
        let font_size = cx.theme().mono_font_size;
        let font_id = window
            .text_system()
            .resolve_font(&font(font_family.clone()));
        let width = window
            .text_system()
            .advance(font_id, font_size, 'm')
            .map(|s| s.width)
            .unwrap_or(font_size * 0.6);
        let cell = size_px(width, (font_size * 1.3).round());
        let palette_bg = Palette::from_theme(cx).background;
        let palette_fg = Palette::from_theme(cx).foreground;
        let rows = self.render_rows(cx);
        let view = cx.entity().downgrade();
        div()
            .id("terminal")
            .key_context("Terminal")
            .track_focus(&self.focus)
            .size_full()
            .px(px(8.))
            .pt(px(4.))
            .bg(palette_bg)
            .text_color(palette_fg)
            .font_family(font_family)
            .text_size(font_size)
            .line_height(cell.height)
            .cursor(CursorStyle::IBeam)
            .on_key_down(cx.listener(Self::on_key))
            .on_action(cx.listener(|this, _: &SendTab, _, cx| this.send_key(&b"\t"[..], cx)))
            .on_action(
                cx.listener(|this, _: &SendBackTab, _, cx| this.send_key(&b"\x1b[Z"[..], cx)),
            )
            .on_scroll(cx.listener(Self::on_scroll))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                    this.focus(window, cx);
                    let (point, side) = this.point_at(ev.position);
                    let ty = match ev.click_count {
                        2 => SelectionType::Semantic,
                        3 => SelectionType::Lines,
                        _ => SelectionType::Simple,
                    };
                    this.term.lock().selection = Some(Selection::new(ty, point, side));
                    this.selecting = true;
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if this.selecting && ev.pressed_button == Some(MouseButton::Left) {
                    let (point, side) = this.point_at(ev.position);
                    if let Some(sel) = this.term.lock().selection.as_mut() {
                        sel.update(point, side);
                    }
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    this.selecting = false;
                    let mut term = this.term.lock();
                    if term.selection.as_ref().is_some_and(|s| s.is_empty()) {
                        term.selection = None;
                    }
                    drop(term);
                    cx.notify();
                }),
            )
            .child(
                div()
                    .relative()
                    .size_full()
                    .overflow_hidden()
                    .child(
                        canvas(
                            move |bounds, _, cx| {
                                if let Some(v) = view.upgrade() {
                                    v.update(cx, |v, cx| {
                                        let before = v.size;
                                        v.layout(bounds, cell);
                                        if v.size != before {
                                            cx.notify();
                                        }
                                    });
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_full(),
                    )
                    .child(div().flex().flex_col().children(rows)),
            )
    }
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

#[cfg(test)]
mod shell_tests {
    use super::Shell;

    #[test]
    fn runs_a_command() {
        let dir = tempfile::tempdir().unwrap();
        let shell = Shell::spawn(dir.path().to_path_buf()).unwrap();
        let _ = shell.tx.send(alacritty_terminal::event_loop::Msg::Input(
            b"echo ferrum-$((40+2))\r".to_vec().into(),
        ));
        let mut found = false;
        for _ in 0..100 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            let term = shell.term.lock();
            let text: String = term
                .renderable_content()
                .display_iter
                .map(|c| c.c)
                .collect();
            if text.contains("ferrum-42") {
                found = true;
                break;
            }
        }
        assert!(found);
    }
}

#[cfg(test)]
mod tab_tests {
    use super::{Shell, TerminalView};
    use gpui::{AppContext as _, TestAppContext, VisualTestContext};
    use gpui_component::Root;

    fn wait_for(
        view: &gpui::Entity<TerminalView>,
        cx: &mut VisualTestContext,
        needle: &str,
    ) -> bool {
        for _ in 0..100 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            let term = view.read_with(cx, |v, _| v.term.clone());
            let text: String = term
                .lock()
                .renderable_content()
                .display_iter
                .map(|c| c.c)
                .collect();
            if text.contains(needle) {
                return true;
            }
        }
        false
    }

    /// Prints the code of the next key pressed as `got-<code>-ok` (bash and zsh).
    const NEXT_KEY_CODE: &str = "stty -icanon -echo; x=$(dd bs=1 count=1 2>/dev/null); stty sane; printf 'got-%d-ok' \"'$x\"\r";

    /// A focused terminal inside a Root, as in the app.
    fn open(cx: &mut TestAppContext) -> (gpui::Entity<TerminalView>, &mut VisualTestContext) {
        let dir = tempfile::tempdir().unwrap();
        let mut shell = Shell::spawn(dir.path().to_path_buf()).unwrap();
        // The test scheduler rejects wake-ups from the PTY thread, so the view
        // gets a silent event channel; the grid is read directly instead.
        let (quiet, events) = tokio::sync::mpsc::unbounded_channel();
        std::mem::forget(quiet);
        shell.events = events;
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let v = cx.new(|cx| TerminalView::new(shell, cx));
            view = Some(v.clone());
            Root::new(v, window, cx)
        });
        let view = view.unwrap();
        cx.update(|window, cx| {
            let handle = view.read(cx).focus.clone();
            window.focus(&handle, cx);
        });
        cx.run_until_parked();
        (view, cx)
    }

    /// Root binds tab to focus navigation; the terminal must still get the key.
    #[gpui::test]
    fn tab_reaches_the_shell(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            super::bind_keys(cx);
        });
        let (view, cx) = open(cx);
        view.read_with(cx, |v, _| v.send_text(NEXT_KEY_CODE));
        assert!(wait_for(&view, cx, "got-%d-ok"));
        cx.simulate_keystrokes("tab");
        assert!(wait_for(&view, cx, "got-9-ok"));
        cx.update(|window, cx| assert!(view.read(cx).focus.is_focused(window)));
    }

    gpui::actions!(tab_tests, [Global]);

    /// A workbench shortcut on a shell key (ctrl-g, ctrl-r) must not take it from the shell.
    #[gpui::test]
    fn shell_keys_skip_global_bindings(cx: &mut TestAppContext) {
        let fired = std::rc::Rc::new(std::cell::Cell::new(0));
        cx.update(|cx| {
            gpui_component::init(cx);
            cx.bind_keys([
                gpui::KeyBinding::new("ctrl-g", Global, None),
                gpui::KeyBinding::new("ctrl-t", Global, None),
            ]);
            super::bind_keys(cx);
            let fired = fired.clone();
            cx.on_action(move |_: &Global, _| fired.set(fired.get() + 1));
        });
        let (view, cx) = open(cx);
        view.read_with(cx, |v, _| v.send_text(NEXT_KEY_CODE));
        assert!(wait_for(&view, cx, "got-%d-ok"));
        cx.simulate_keystrokes("ctrl-g");
        assert!(wait_for(&view, cx, "got-7-ok"));
        assert_eq!(fired.get(), 0);
        // other global shortcuts still work from the terminal
        cx.simulate_keystrokes("ctrl-t");
        assert_eq!(fired.get(), 1);
    }
}
