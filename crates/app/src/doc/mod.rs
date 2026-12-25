//! Files that aren't text: spreadsheets, Word, PowerPoint and PDF are shown
//! read-only; for the rest there is a button that opens the system's app.

pub mod office;
pub mod pdf;
pub mod table;

use std::path::{Path, PathBuf};

use gpui::*;

use crate::markdown_view::{MarkdownEvent, MarkdownView};
use crate::ui::{self, wb};
use pdf::PdfView;
use table::TableView;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Csv,
    Sheet,
    Word,
    /// Older or foreign formats macOS converts to Word's.
    LegacyWord,
    Slides,
    Pdf,
    /// No preview, only a way to open it elsewhere.
    Other,
}

pub fn extension(path: &Path) -> Option<String> {
    Some(path.extension()?.to_str()?.to_ascii_lowercase())
}

/// What a file is shown as instead of an editor; `None` for text.
pub fn kind_of(path: &Path) -> Option<Kind> {
    let known = match extension(path).unwrap_or_default().as_str() {
        "xlsx" | "xlsm" | "xlsb" | "xls" | "ods" => Kind::Sheet,
        "docx" | "docm" | "dotx" => Kind::Word,
        "doc" | "rtf" | "odt" => Kind::LegacyWord,
        "pptx" | "pptm" | "ppsx" => Kind::Slides,
        "pdf" => Kind::Pdf,
        _ => {
            let binary = is_binary(path)?;
            let big = std::fs::metadata(path).is_ok_and(|m| m.len() > table::MAX_EDITABLE);
            return match (table::is_csv(path), binary) {
                // UTF-16 has zero bytes too
                (true, _) if binary || big => Some(Kind::Csv),
                (false, true) => Some(Kind::Other),
                _ => None,
            };
        }
    };
    Some(known)
}

/// Like git: a zero byte near the start. `None` when it can't be read.
fn is_binary(path: &Path) -> Option<bool> {
    use std::io::Read as _;
    // a pipe would block
    if !std::fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let mut start = Vec::new();
    let file = std::fs::File::open(path).ok()?;
    file.take(8000).read_to_end(&mut start).ok()?;
    Some(start.contains(&0))
}

enum Loaded {
    Tables(Vec<table::Sheet>),
    Text(office::Rendered),
    Pdf(pdf::Pages),
}

fn load(path: &Path, kind: Kind) -> Result<Loaded, String> {
    // a broken file must not take the editor down with it
    std::panic::catch_unwind(|| match kind {
        Kind::Csv => table::read_csv(path).map(|s| Loaded::Tables(vec![s])),
        Kind::Sheet => table::read_workbook(path).map(Loaded::Tables),
        Kind::Word => office::read_docx(path).map(Loaded::Text),
        Kind::LegacyWord => office::read_legacy(path).map(Loaded::Text),
        Kind::Slides => office::read_pptx(path).map(Loaded::Text),
        Kind::Pdf => pdf::Pages::open(path).map(Loaded::Pdf),
        Kind::Other => Err("Ferrum has no preview for this type of file.".into()),
    })
    .unwrap_or_else(|_| Err("The file is damaged.".into()))
}

enum Body {
    Loading,
    Failed(String),
    Table(Entity<TableView>),
    Text(Entity<MarkdownView>, #[allow(dead_code)] Subscription),
    Pdf(Entity<PdfView>),
}

pub struct DocView {
    pub path: PathBuf,
    kind: Kind,
    root: PathBuf,
    body: Body,
    size: u64,
    focus: FocusHandle,
    _load: Task<()>,
}

impl EventEmitter<MarkdownEvent> for DocView {}

impl DocView {
    pub fn new(
        path: &Path,
        root: PathBuf,
        kind: Kind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            path: path.to_path_buf(),
            kind,
            root,
            body: Body::Loading,
            size: 0,
            focus: cx.focus_handle(),
            _load: Task::ready(()),
        };
        this.reload(window, cx);
        this
    }

    /// Reads the file (again: it changed on disk) in the background.
    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.size = std::fs::metadata(&self.path).map_or(0, |m| m.len());
        let (path, kind) = (self.path.clone(), self.kind);
        let loaded = cx
            .background_executor()
            .spawn(async move { load(&path, kind) });
        self._load = cx.spawn_in(window, async move |this, cx| {
            let loaded = loaded.await;
            let _ = this.update_in(cx, |this, window, cx| this.show(loaded, window, cx));
        });
    }

    fn show(
        &mut self,
        loaded: Result<Loaded, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focused = self.focus_handle(cx).contains_focused(window, cx);
        match (loaded, &self.body) {
            (Ok(Loaded::Tables(s)), Body::Table(v)) => v.update(cx, |v, cx| v.set_sheets(s, cx)),
            (Ok(Loaded::Text(r)), Body::Text(v, _)) => {
                v.update(cx, |v, cx| v.set_fixed(r.text.into(), r.images, cx))
            }
            (Ok(Loaded::Pdf(p)), Body::Pdf(v)) => v.update(cx, |v, cx| v.replace(p, cx)),
            (Ok(Loaded::Tables(s)), _) => {
                self.body = Body::Table(cx.new(|cx| TableView::new(s, window, cx)));
            }
            (Ok(Loaded::Text(r)), _) => {
                let (path, root) = (self.path.clone(), self.root.clone());
                let view = cx
                    .new(|cx| MarkdownView::fixed(path, root, r.text.into(), r.html, r.images, cx));
                let sub = cx.subscribe(&view, |_, _, MarkdownEvent::Open(p, l), cx| {
                    cx.emit(MarkdownEvent::Open(p.clone(), *l))
                });
                self.body = Body::Text(view, sub);
            }
            (Ok(Loaded::Pdf(p)), _) => {
                self.body = Body::Pdf(cx.new(|cx| PdfView::new(p, cx)));
            }
            // half-written: the next change brings the rest
            (Err(_), Body::Table(_) | Body::Text(..) | Body::Pdf(_)) => {}
            (Err(e), _) => self.body = Body::Failed(e),
        }
        // the focus was on the empty view while the file was loading
        if focused {
            let h = self.focus_handle(cx);
            window.focus(&h, cx);
        }
        cx.notify();
    }

    pub fn name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    pub fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.body {
            Body::Loading | Body::Failed(_) => self.focus.clone(),
            Body::Table(v) => v.read(cx).focus_handle(cx),
            Body::Text(v, _) => v.read(cx).focus_handle(cx),
            Body::Pdf(v) => v.read(cx).focus_handle(),
        }
    }

    fn render_failed(&self, message: &str, cx: &mut Context<Self>) -> AnyElement {
        let secondary = wb(cx, "descriptionForeground");
        let button = |id: &'static str, label: &'static str, bg: Hsla, fg: Hsla, hover: Hsla| {
            div()
                .id(id)
                .px(px(12.))
                .py(px(5.))
                .rounded(px(4.))
                .cursor_pointer()
                .bg(bg)
                .text_color(fg)
                .hover(move |s| s.bg(hover))
                .child(label)
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.))
            .p(px(24.))
            .text_size(px(13.))
            .child(ui::codicon_sized(cx, "file", 40., secondary.opacity(0.6)))
            .child(div().text_size(px(15.)).child(self.name()))
            .child(div().text_color(secondary).child(format!(
                "{message} ({})",
                crate::image_view::human_size(self.size as usize)
            )))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .pt(px(6.))
                    .child(
                        button(
                            "doc-open",
                            "Open in Default App",
                            wb(cx, "button.background"),
                            wb(cx, "button.foreground"),
                            wb(cx, "button.hoverBackground"),
                        )
                        .on_click(
                            cx.listener(|this, _, _, _| crate::files::open_default(&this.path)),
                        ),
                    )
                    .child(
                        button(
                            "doc-reveal",
                            "Reveal in Finder",
                            wb(cx, "button.secondaryBackground"),
                            wb(cx, "button.secondaryForeground"),
                            wb(cx, "button.secondaryHoverBackground"),
                        )
                        .on_click(
                            cx.listener(|this, _, _, _| crate::files::reveal_in_os(&this.path)),
                        ),
                    ),
            )
            .into_any_element()
    }
}

/// "Open in Default App", for the bar of a viewer.
pub fn open_button(path: PathBuf, cx: &App) -> Stateful<Div> {
    let fg = wb(cx, "foreground");
    let hover = wb(cx, "toolbar.hoverBackground");
    div()
        .id("open-default")
        .flex()
        .flex_none()
        .items_center()
        .gap(px(4.))
        .px(px(6.))
        .rounded(px(3.))
        .cursor_pointer()
        .text_color(fg)
        .hover(move |s| s.bg(hover))
        .child(ui::codicon_sized(cx, "link-external", 13., fg))
        .child("Open in Default App")
        .on_click(move |_, _, _| crate::files::open_default(&path))
}

impl Render for DocView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let secondary = wb(cx, "descriptionForeground");
        let body = match &self.body {
            Body::Loading => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(13.))
                .text_color(secondary)
                .child("Loading…")
                .into_any_element(),
            Body::Failed(e) => return self.frame(self.render_failed(&e.clone(), cx), None, cx),
            Body::Table(v) => v.clone().into_any_element(),
            Body::Text(v, _) => v.clone().into_any_element(),
            Body::Pdf(v) => v.clone().into_any_element(),
        };
        let note = match self.kind {
            Kind::Word | Kind::LegacyWord | Kind::Slides => " · content without the page layout",
            _ => "",
        };
        let bar = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .h(px(30.))
            .px(px(10.))
            .text_size(px(12.))
            .text_color(secondary)
            .border_b_1()
            .border_color(wb(cx, "editorGroup.border").opacity(0.5))
            .child(div().min_w_0().truncate().child(format!(
                "{} · {} · read-only{note}",
                self.name(),
                crate::image_view::human_size(self.size as usize)
            )))
            .child(open_button(self.path.clone(), cx));
        self.frame(body, Some(bar), cx)
    }
}

impl DocView {
    fn frame(&self, body: AnyElement, bar: Option<Div>, cx: &App) -> Div {
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(wb(cx, "editor.background"))
            .text_color(wb(cx, "editor.foreground"))
            .children(bar)
            .child(div().flex_1().min_h_0().child(body))
    }
}

#[cfg(test)]
mod tests {
    use super::{Kind, kind_of};

    #[test]
    fn kinds() {
        let dir = tempfile::tempdir().unwrap();
        let kind = |name: &str, bytes: &[u8]| {
            let p = dir.path().join(name);
            std::fs::write(&p, bytes).unwrap();
            kind_of(&p)
        };
        assert_eq!(kind("a.XLSX", b""), Some(Kind::Sheet));
        assert_eq!(kind("a.csv", b"a,b"), None); // an editor with a preview
        assert_eq!(kind("b.csv", &[0xff, 0xfe, b'a', 0]), Some(Kind::Csv));
        assert_eq!(kind("main.rs", b"fn main() {}"), None);
        assert_eq!(kind("a.bin", b"\x7fELF\0\0"), Some(Kind::Other));
        assert_eq!(kind_of(&dir.path().join("missing")), None);
        assert_eq!(kind_of(dir.path()), None);
    }

    /// Draws files without a window, to look at them:
    /// `DOCS=a.pdf:b.xlsx SHOTS=/tmp/shots KEYS="end +" cargo test -p app doc_screenshots -- --ignored`
    #[test]
    #[ignore]
    #[cfg(target_os = "macos")]
    fn doc_screenshots() {
        use gpui::{AppContext as _, HeadlessAppContext, px, size};

        let docs = std::env::var("DOCS").unwrap();
        let out = std::path::PathBuf::from(std::env::var("SHOTS").unwrap());
        let text = std::sync::Arc::new(gpui_apple::AppleTextSystem::new());
        let mut cx = HeadlessAppContext::with_platform(
            text,
            std::sync::Arc::new(()),
            gpui_platform::current_headless_renderer,
        );
        cx.allow_parking();
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::vscode_assets::load(cx);
            crate::vscode_theme::apply(cx);
        });
        for path in std::env::split_paths(&docs) {
            let mut view = None;
            let window = cx
                .open_window(size(px(900.), px(640.)), |window, cx| {
                    let v = cx.new(|cx| {
                        let kind = kind_of(&path).unwrap_or(Kind::Csv);
                        let root = path.parent().unwrap().to_path_buf();
                        super::DocView::new(&path, root, kind, window, cx)
                    });
                    view = Some(v.clone());
                    cx.new(|cx| gpui_component::Root::new(v, window, cx))
                })
                .unwrap();
            // (`parse` wants a static string)
            let env: &'static str = std::env::var("KEYS").unwrap_or_default().leak();
            let keys: Vec<_> = env
                .split_whitespace()
                .map(|k| gpui::Keystroke::parse(k).ok().unwrap())
                .collect();
            for step in 0..16usize {
                cx.run_until_parked();
                std::thread::sleep(std::time::Duration::from_millis(60));
                let key = step.checked_sub(6).and_then(|k| keys.get(k)).cloned();
                let _ = cx.update_window(window.into(), |_, window, cx| {
                    // once the file is there
                    if let Some(key) = key {
                        let h = view.as_ref().unwrap().read(cx).focus_handle(cx);
                        window.focus(&h, cx);
                        let _ = window.draw(cx);
                        window.dispatch_keystroke(key, cx);
                    }
                    window.refresh();
                    let _ = window.draw(cx);
                });
            }
            let copied = cx.update(|cx| cx.read_from_clipboard().and_then(|c| c.text()));
            println!("clipboard: {copied:?}");
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let shot = cx.capture_screenshot(window.into()).unwrap();
            shot.save(out.join(format!("{name}.png"))).unwrap();
        }
    }
}
