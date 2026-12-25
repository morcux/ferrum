//! VS Code's Markdown preview: the open file rendered instead of its source,
//! following the buffer (unsaved edits and changes on disk).
//! - links to files open them (`file.rs#L10` at the line), `#heading` scrolls,
//!   web links open in the browser
//! - images next to the file load; ones from the web don't (no HTTP client)
//! - arrows, space, page up/down, home/end and vim's j k d u g G scroll

use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use gpui::*;
use gpui_component::input::EditorState;
use gpui_component::text::{
    FrontmatterPlugin, MarkdownExtensions, TextView, TextViewState, TextViewStyle,
};

use crate::ui::{self, wb};

/// The text column, as wide as is still comfortable to read.
const COLUMN: f32 = 820.;
const MIN_MARGIN: f32 = 28.;

pub enum MarkdownEvent {
    /// A link to a file, with the line (from 1) it asks for.
    Open(PathBuf, Option<u32>),
}

type ImageCache = Arc<Mutex<HashMap<SharedUri, Arc<Image>>>>;

pub struct MarkdownView {
    path: PathBuf,
    /// Links starting with `/` are relative to the opened folder.
    root: PathBuf,
    /// The Markdown file's editor; `None` for text that doesn't change by itself.
    editor: Option<Entity<EditorState>>,
    text: Entity<TextViewState>,
    /// The source last handed to `text`.
    shown: SharedString,
    /// Images written into the document (`data:` URLs), decoded once, and the
    /// ones of a converted document.
    embedded: ImageCache,
    /// the view's bounds from the last paint
    view: Rc<Cell<Bounds<Pixels>>>,
    _sub: Option<Subscription>,
}

impl EventEmitter<MarkdownEvent> for MarkdownView {}

pub fn is_markdown(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "md" | "markdown" | "mdown"))
}

impl MarkdownView {
    pub fn new(
        path: PathBuf,
        root: PathBuf,
        editor: Entity<EditorState>,
        cx: &mut Context<Self>,
    ) -> Self {
        let shown = editor.read(cx).value();
        let text = cx.new(|cx| TextViewState::markdown(&shown, cx));
        let sub = cx.observe(&editor, |_, _, cx| cx.notify());
        Self {
            path,
            root,
            editor: Some(editor),
            text,
            shown,
            embedded: Default::default(),
            view: Default::default(),
            _sub: Some(sub),
        }
    }

    /// Markdown or HTML made from another file (Word, PowerPoint), with its images.
    pub fn fixed(
        path: PathBuf,
        root: PathBuf,
        source: SharedString,
        html: bool,
        images: HashMap<String, Arc<Image>>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            path,
            root,
            editor: None,
            text: cx.new(|cx| match html {
                true => TextViewState::html(&source, cx),
                false => TextViewState::markdown(&source, cx),
            }),
            shown: source,
            embedded: Arc::new(Mutex::new(by_uri(images))),
            view: Default::default(),
            _sub: None,
        }
    }

    pub fn set_fixed(
        &mut self,
        source: SharedString,
        images: HashMap<String, Arc<Image>>,
        cx: &mut Context<Self>,
    ) {
        *self.embedded.lock().unwrap() = by_uri(images);
        self.text.update(cx, |s, cx| s.set_text(&source, cx));
        self.shown = source;
        cx.notify();
    }

    pub fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.text.read(cx).focus_handle().clone()
    }

    fn on_link(&mut self, url: &str, cx: &mut Context<Self>) {
        match resolve_link(url, &self.path, &self.root) {
            Some(Link::Web) => cx.open_url(url),
            Some(Link::Heading(slug)) => self.scroll_to_heading(&slug, cx),
            Some(Link::File(path, line)) => cx.emit(MarkdownEvent::Open(path, line)),
            None => {}
        }
    }

    fn scroll_to_heading(&mut self, slug: &str, cx: &mut Context<Self>) {
        self.text.update(cx, |s, cx| {
            let rendered = s.rendered_text();
            let Some(range) = heading_range(rendered.source(), slug)
                .and_then(|source| rendered.range_for_source(source))
            else {
                return;
            };
            // coming from below, the heading lands at the top of the view
            s.list_state().scroll_to_end();
            let _ = s.reveal_range(range, cx);
        });
    }

    fn on_key(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let m = &ev.keystroke.modifiers;
        if m.platform || m.control || m.alt {
            return;
        }
        let page = self.view.get().size.height * 0.9;
        let line = px(48.);
        let list = self.text.read(cx).list_state().clone();
        match (ev.keystroke.key.as_str(), m.shift) {
            ("down" | "j", false) => list.scroll_by(line),
            ("up" | "k", false) => list.scroll_by(-line),
            ("pagedown" | "space", false) => list.scroll_by(page),
            ("pageup", false) | ("space", true) => list.scroll_by(-page),
            ("d", false) => list.scroll_by(page / 2.),
            ("u", false) => list.scroll_by(-page / 2.),
            ("home" | "g", false) => list.scroll_to(ListOffset::default()),
            ("end", false) | ("g", true) => list.scroll_to_end(),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }
}

impl Render for MarkdownView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let source = self.editor.as_ref().map(|e| e.read(cx).value());
        if let Some(source) = source
            && source != self.shown
        {
            self.text.update(cx, |s, cx| s.set_text(&source, cx));
            self.shown = source;
        }

        let margin = {
            let w = f32::from(self.view.get().size.width);
            px(((w - COLUMN) / 2.).max(MIN_MARGIN))
        };
        let mut code = StyleRefinement::default()
            .text_size(px(13.))
            .line_height(relative(1.55));
        code.padding.left = Some(px(14.).into());
        code.padding.right = Some(px(14.).into());
        code.padding.top = Some(px(10.).into());
        code.padding.bottom = Some(px(10.).into());
        // wide tables scroll instead of squeezing their columns
        let mut table = StyleRefinement::default();
        table.overflow.x = Some(Overflow::Scroll);

        let (dir, root) = (
            self.path.parent().unwrap_or(&self.root).to_path_buf(),
            self.root.clone(),
        );
        let embedded = self.embedded.clone();
        let weak = cx.entity().downgrade();
        let body = TextView::new(&self.text)
            .style(TextViewStyle::default().code_block(code).table(table))
            .markdown_extensions(MarkdownExtensions::default().frontmatter())
            .plugin(FrontmatterPlugin::new())
            .selectable(true)
            .scrollable(true)
            .image_source(move |uri| image_source(uri, &dir, &root, &embedded))
            .on_link_click(move |url, _, _, cx| {
                let _ = weak.update(cx, |this, cx| this.on_link(url, cx));
            })
            .code_block_actions(|block, _, cx| {
                let code = block.code().to_string();
                let hover = wb(cx, "toolbar.hoverBackground");
                div()
                    .id("copy-code")
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(22.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .child(ui::codicon_sized(
                        cx,
                        "copy",
                        14.,
                        wb(cx, "descriptionForeground"),
                    ))
                    .on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(code.clone()))
                    })
            })
            .px(margin)
            .pt(px(12.));

        let view = self.view.clone();
        div()
            .id("markdown-view")
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(wb(cx, "editor.background"))
            .text_color(wb(cx, "editor.foreground"))
            .text_size(px(15.))
            .on_key_down(cx.listener(Self::on_key))
            // the list only covers the text column: scroll from the margins too
            .on_scroll(cx.listener(move |this, ev: &ScrollEvent, _, cx| {
                let b = this.view.get();
                if ev.position.x < b.left() + margin || ev.position.x > b.right() - margin {
                    let dy = ev.delta.pixel_delta(px(20.)).y;
                    this.text.read(cx).list_state().scroll_by(-dy);
                    cx.notify();
                }
            }))
            .child(
                canvas(
                    move |bounds, window, _| {
                        if view.get() != bounds {
                            view.set(bounds);
                            window.refresh();
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(body)
    }
}

#[derive(Debug, PartialEq)]
enum Link {
    Web,
    Heading(String),
    File(PathBuf, Option<u32>),
}

/// What a link in the file `from` points at. Unknown schemes and files that
/// don't exist are `None`.
fn resolve_link(url: &str, from: &Path, root: &Path) -> Option<Link> {
    let lower = url.to_ascii_lowercase();
    if ["http://", "https://", "mailto:"]
        .iter()
        .any(|s| lower.starts_with(s))
    {
        return Some(Link::Web);
    }
    let (file, fragment) = url.split_once('#').unwrap_or((url, ""));
    if file.is_empty() {
        return Some(Link::Heading(crate::percent_decode(fragment)));
    }
    let path = local_path(file, from.parent()?, root)?;
    let line = fragment
        .strip_prefix('L')
        .and_then(|l| l.split(['-', 'C']).next()?.parse().ok());
    Some(Link::File(path, line))
}

/// The existing file a relative (or `/`, from the opened folder) URL names.
fn local_path(url: &str, dir: &Path, root: &Path) -> Option<PathBuf> {
    let url = crate::percent_decode(url.split(['?', '#']).next()?);
    let path = match url.strip_prefix('/') {
        Some(rel) => root.join(rel),
        None => dir.join(&url),
    };
    let path = path.canonicalize().ok()?;
    path.is_file().then_some(path)
}

fn by_uri(images: HashMap<String, Arc<Image>>) -> HashMap<SharedUri, Arc<Image>> {
    images.into_iter().map(|(k, v)| (k.into(), v)).collect()
}

fn image_source(uri: &SharedUri, dir: &Path, root: &Path, cache: &ImageCache) -> ImageSource {
    let mut cache = cache.lock().unwrap();
    if let Some(image) = cache.get(uri) {
        return image.clone().into();
    }
    if uri.starts_with("data:") {
        if let Some(image) = data_image(uri) {
            let image = Arc::new(image);
            cache.insert(uri.clone(), image.clone());
            return image.into();
        }
    } else if let Some(path) = local_path(uri, dir, root) {
        return path.into();
    }
    uri.clone().into()
}

/// `data:image/png;base64,…`
fn data_image(url: &str) -> Option<Image> {
    let (mime, data) = url.strip_prefix("data:")?.split_once(";base64,")?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data.trim())
        .ok()?;
    Some(Image::from_bytes(ImageFormat::from_mime_type(mime)?, bytes))
}

/// Where the text of the heading GitHub gives the anchor `slug` is.
fn heading_range(source: &str, slug: &str) -> Option<std::ops::Range<usize>> {
    let slug = slug.to_lowercase();
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut fence: Option<&str> = None;
    let mut at = 0;
    for line in source.split_inclusive('\n') {
        let start = at;
        at += line.len();
        let t = line.trim();
        if let Some(f) = fence {
            if t.starts_with(f) {
                fence = None;
            }
            continue;
        }
        if let Some(f) = ["```", "~~~"].into_iter().find(|f| t.starts_with(f)) {
            fence = Some(f);
            continue;
        }
        let title = t.trim_start_matches('#');
        let level = t.len() - title.len();
        if !(1..=6).contains(&level) || !title.starts_with([' ', '\t']) {
            continue;
        }
        let title = title.trim().trim_end_matches('#').trim_end();
        let base = slug_of(title);
        let n = seen.entry(base.clone()).or_default();
        let this = if *n == 0 { base } else { format!("{base}-{n}") };
        *n += 1;
        if this == slug {
            let from = start + line.find(title)?;
            return Some(from..from + title.len());
        }
    }
    None
}

fn slug_of(title: &str) -> String {
    title
        .to_lowercase()
        .chars()
        .filter_map(|c| match c {
            ' ' => Some('-'),
            '-' | '_' => Some(c),
            c if c.is_alphanumeric() => Some(c),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    // not `super::*`: gpui exports a `test` macro of its own
    use super::{Link, Path, data_image, heading_range, is_markdown, resolve_link};

    #[test]
    fn headings_by_anchor() {
        let src = "# Вступ\n```\n# Setup\n```\n## Setup & `run`!\ntext\n## Setup & run\n";
        let at = |slug: &str| heading_range(src, slug).map(|r| &src[r]);
        assert_eq!(at("вступ"), Some("Вступ"));
        assert_eq!(at("setup--run"), Some("Setup & `run`!"));
        assert_eq!(at("setup--run-1"), Some("Setup & run"));
        assert_eq!(at("setup"), None); // inside a code block
    }

    #[test]
    fn links() {
        let dir = std::env::temp_dir().join(format!("ferrum-md-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("docs")).unwrap();
        let root = dir.canonicalize().unwrap();
        std::fs::write(root.join("my file.rs"), "").unwrap();
        let from = root.join("docs/a.md");
        let link = |u: &str| resolve_link(u, &from, &root);
        let file = |l| Some(Link::File(root.join("my file.rs"), l));
        assert_eq!(link("../my%20file.rs#L10-L20"), file(Some(10)));
        assert_eq!(link("/my%20file.rs"), file(None));
        assert_eq!(link("missing.md"), None);
        assert_eq!(link("javascript:alert(1)"), None);
        assert_eq!(link("https://example.com/#a"), Some(Link::Web));
        assert_eq!(link("#a-b"), Some(Link::Heading("a-b".into())));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn markdown_files() {
        assert!(is_markdown(Path::new("a/README.MD")));
        assert!(!is_markdown(Path::new("a/main.rs")));
        assert!(data_image("data:image/png;base64,aGk=").is_some());
    }
}
