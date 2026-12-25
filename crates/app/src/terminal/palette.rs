//! Terminal colors, from the VS Code theme.

use super::*;

pub(super) struct Palette {
    pub(super) ansi: [Hsla; 16],
    pub(super) foreground: Hsla,
    pub(super) background: Hsla,
    pub(super) cursor: Hsla,
    pub(super) selection: Hsla,
}

impl Palette {
    pub(super) fn from_theme(cx: &App) -> Self {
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

    pub(super) fn resolve(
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
