//! PDF pages, drawn by macOS (CoreGraphics) on a thread of their own. Only the
//! pages on screen and their neighbours are kept.
//! - pinch, ⌘ + scroll, `+` / `-` zoom, `0` fits the width
//! - arrows, space, page up/down, home/end and vim's j k d u g G scroll

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::scroll::{Scrollbar, ScrollbarAxis};

use crate::ui::wb;

const GAP: f32 = 12.;
const MARGIN: f32 = 24.;
const MIN_ZOOM: f32 = 0.1;
const MAX_ZOOM: f32 = 8.;
const STEP: f32 = 1.25;
/// A page's bitmap never gets bigger (4 bytes a pixel).
const MAX_PIXELS: f32 = 12_000_000.;

/// BGRA pixels of a page.
pub struct Bitmap {
    width: u32,
    height: u32,
    data: Vec<u8>,
}

/// The thread that has the document open.
pub struct Pages {
    /// Sizes in points (1/72 inch).
    sizes: Vec<(f32, f32)>,
    requests: mpsc::Sender<(usize, u32)>,
    /// Pages and bitmap scale (in thousandths) still of interest: the rest of
    /// the queue is skipped.
    wanted: Arc<Mutex<(Range<usize>, u32)>>,
    ready: Option<tokio::sync::mpsc::UnboundedReceiver<Drawn>>,
}

struct Drawn {
    page: usize,
    scale: u32,
    /// `None`: skipped, or the page can't be drawn.
    bitmap: Option<Bitmap>,
    skipped: bool,
}

impl Pages {
    /// Opens the file; blocks until its pages are known.
    pub fn open(path: &Path) -> Result<Self, String> {
        let (requests, queue) = mpsc::channel::<(usize, u32)>();
        let (opened, sizes) = mpsc::channel();
        let (done, ready) = tokio::sync::mpsc::unbounded_channel();
        let wanted = Arc::new(Mutex::new((0..0, 0)));
        let (path, still) = (path.to_path_buf(), wanted.clone());
        std::thread::Builder::new()
            .name("pdf".into())
            .spawn(move || {
                let doc = match native::Pdf::open(&path) {
                    Ok(d) => d,
                    Err(e) => return drop(opened.send(Err(e))),
                };
                if opened.send(Ok(doc.sizes())).is_err() {
                    return;
                }
                // ends when the view is gone
                while let Ok((page, scale)) = queue.recv() {
                    let skipped = {
                        let w = still.lock().unwrap();
                        !w.0.contains(&page) || w.1 != scale
                    };
                    let bitmap = (!skipped)
                        .then(|| doc.draw(page, scale as f32 / 1000.))
                        .flatten();
                    let drawn = Drawn {
                        page,
                        scale,
                        bitmap,
                        skipped,
                    };
                    if done.send(drawn).is_err() {
                        return;
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        let sizes = sizes
            .recv()
            .map_err(|_| "The file can't be read.".to_string())??;
        Ok(Self {
            sizes,
            requests,
            wanted,
            ready: Some(ready),
        })
    }
}

struct Shown {
    image: Arc<RenderImage>,
    scale: u32,
}

pub struct PdfView {
    pages: Pages,
    shown: HashMap<usize, Shown>,
    asked: HashSet<(usize, u32)>,
    /// Pages that can't be drawn, not asked for again.
    failed: HashSet<usize>,
    /// `None`: the page width fits the view
    zoom: Option<f32>,
    /// Bitmap scale to ask for; follows the zoom once it settles.
    scale: u32,
    settle: Option<Task<()>>,
    scroll: ScrollHandle,
    /// the view's bounds from the last paint
    view: Rc<Cell<Bounds<Pixels>>>,
    focus: FocusHandle,
    _ready: Task<()>,
}

impl PdfView {
    pub fn new(pages: Pages, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| this.forget_all(cx)).detach();
        let mut this = Self {
            pages,
            shown: HashMap::new(),
            asked: HashSet::new(),
            failed: HashSet::new(),
            zoom: None,
            scale: 0,
            settle: None,
            scroll: ScrollHandle::new(),
            view: Default::default(),
            focus: cx.focus_handle(),
            _ready: Task::ready(()),
        };
        this.listen(cx);
        this
    }

    /// The file changed (a rebuilt LaTeX document): same place, new pages.
    pub fn replace(&mut self, pages: Pages, cx: &mut Context<Self>) {
        self.pages = pages;
        self.forget_all(cx);
        self.asked.clear();
        self.failed.clear();
        self.listen(cx);
        cx.notify();
    }

    fn listen(&mut self, cx: &mut Context<Self>) {
        let Some(mut ready) = self.pages.ready.take() else {
            return;
        };
        self._ready = cx.spawn(async move |this, cx| {
            while let Some(drawn) = ready.recv().await {
                if this
                    .update(cx, |this, cx| this.on_drawn(drawn, cx))
                    .is_err()
                {
                    return;
                }
            }
        });
    }

    fn on_drawn(&mut self, drawn: Drawn, cx: &mut Context<Self>) {
        self.asked.remove(&(drawn.page, drawn.scale));
        // (a skipped page that is wanted again is asked for on this repaint)
        cx.notify();
        let Some(b) = drawn.bitmap else {
            if !drawn.skipped {
                self.failed.insert(drawn.page);
            }
            return;
        };
        let Some(image) = render_image(b) else { return };
        let new = Shown {
            image,
            scale: drawn.scale,
        };
        if let Some(old) = self.shown.insert(drawn.page, new) {
            cx.drop_image(old.image, None);
        }
    }

    /// Textures stay on the GPU until told otherwise.
    fn forget_all(&mut self, cx: &mut App) {
        for (_, s) in self.shown.drain() {
            cx.drop_image(s.image, None);
        }
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    fn widest(&self) -> f32 {
        self.pages.sizes.iter().map(|s| s.0).fold(1., f32::max)
    }

    fn fit_zoom(&self) -> f32 {
        let room = f32::from(self.view.get().size.width) - 2. * MARGIN;
        // as wide as is still comfortable to read
        (room / self.widest()).clamp(MIN_ZOOM, 1.6)
    }

    fn current_zoom(&self) -> f32 {
        self.zoom.unwrap_or_else(|| self.fit_zoom())
    }

    /// Top of every page, and the height of them all.
    fn layout(&self, zoom: f32) -> (Vec<f32>, f32) {
        let mut y = GAP;
        let tops = self
            .pages
            .sizes
            .iter()
            .map(|s| {
                let top = y;
                y += s.1 * zoom + GAP;
                top
            })
            .collect();
        (tops, y)
    }

    /// Keeps the point under `at` (window coordinates; `None`: the center).
    fn zoom_to(&mut self, to: Option<f32>, at: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        let old = self.current_zoom();
        self.zoom = to.map(|z| z.clamp(MIN_ZOOM, MAX_ZOOM));
        let new = self.current_zoom();
        let view = self.view.get();
        let at = at.unwrap_or(view.center()) - view.origin;
        let offset = self.scroll.offset();
        // the gaps between the pages don't scale
        let y = f32::from(at.y - offset.y);
        let (before, _) = self.layout(old);
        let (after, _) = self.layout(new);
        let page = before.iter().rposition(|t| *t <= y).unwrap_or(0);
        let (from, to) = (
            before.get(page).copied().unwrap_or(0.),
            after.get(page).copied().unwrap_or(0.),
        );
        let top = to + (y - from) * new / old - f32::from(at.y);
        // pages are centered while they fit
        let width = |z: f32| self.widest() * z + 2. * MARGIN;
        let room = f32::from(view.size.width);
        let pad = |z: f32| ((room - width(z)) / 2.).max(0.) + MARGIN;
        let x = f32::from(at.x - offset.x) - pad(old);
        let left =
            (pad(new) + x * new / old - f32::from(at.x)).clamp(0., (width(new) - room).max(0.));
        self.scroll.set_offset(point(px(-left), px(-top.max(0.))));
        cx.notify();
    }

    fn visible(&self, tops: &[f32]) -> Range<usize> {
        let top = -f32::from(self.scroll.offset().y);
        let bottom = top + f32::from(self.view.get().size.height);
        let first = tops.partition_point(|t| *t <= top).saturating_sub(1);
        let last = tops.partition_point(|t| *t < bottom).max(first + 1);
        first..last.min(tops.len())
    }

    /// Asks for what is on screen first, then for its neighbours.
    fn request(&mut self, visible: Range<usize>, cx: &mut Context<Self>) {
        let count = self.pages.sizes.len();
        let near = visible.start.saturating_sub(1)..(visible.end + 1).min(count);
        *self.pages.wanted.lock().unwrap() = (near.clone(), self.scale);
        let gone: Vec<_> = self
            .shown
            .keys()
            .filter(|p| !near.contains(*p))
            .copied()
            .collect();
        for p in gone {
            if let Some(s) = self.shown.remove(&p) {
                // it may be on screen until this frame is done
                cx.defer(move |cx| cx.drop_image(s.image, None));
            }
        }
        let rest = near.filter(|p| !visible.contains(p));
        for p in visible.clone().chain(rest) {
            let key = (p, self.scale);
            let fresh = self.shown.get(&p).is_some_and(|s| s.scale == self.scale);
            if fresh || self.failed.contains(&p) || !self.asked.insert(key) {
                continue;
            }
            let _ = self.pages.requests.send(key);
        }
    }

    fn scroll_by(&self, dy: Pixels) {
        let o = self.scroll.offset();
        let y = (o.y - dy).clamp(-self.scroll.max_offset().y.abs(), px(0.));
        self.scroll.set_offset(point(o.x, y));
    }

    fn on_key(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let m = &ev.keystroke.modifiers;
        if m.platform || m.control || m.alt {
            return;
        }
        let page = self.view.get().size.height * 0.9;
        let line = px(48.);
        let all = px(1e9);
        match (ev.keystroke.key.as_str(), m.shift) {
            ("+" | "=", _) => self.zoom_to(Some(self.current_zoom() * STEP), None, cx),
            ("-", _) => self.zoom_to(Some(self.current_zoom() / STEP), None, cx),
            ("0", false) => self.zoom_to(None, None, cx),
            ("down" | "j", false) => self.scroll_by(line),
            ("up" | "k", false) => self.scroll_by(-line),
            ("pagedown" | "space", false) => self.scroll_by(page),
            ("pageup", false) | ("space", true) => self.scroll_by(-page),
            ("d", false) => self.scroll_by(page / 2.),
            ("u", false) => self.scroll_by(-page / 2.),
            ("home" | "g", false) => self.scroll_by(-all),
            ("end", false) | ("g", true) => self.scroll_by(all),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }
}

fn render_image(b: Bitmap) -> Option<Arc<RenderImage>> {
    #[cfg(target_os = "macos")]
    {
        // BGRA in an "RGBA" buffer is what gpui wants
        let buffer = image::RgbaImage::from_raw(b.width, b.height, b.data)?;
        Some(Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (b.width, b.height, b.data);
        None
    }
}

impl Render for PdfView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let secondary = wb(cx, "descriptionForeground");
        let fg = wb(cx, "foreground");
        let hover = wb(cx, "toolbar.hoverBackground");
        let zoom = self.current_zoom();
        let (tops, height) = self.layout(zoom);
        let size = self.view.get().size;
        let painted = size.width > px(0.);
        let visible = self.visible(&tops);
        if painted {
            let scale = (zoom * window.scale_factor() * 1000.) as u32;
            if self.scale == 0 {
                self.scale = scale;
            } else if self.scale != scale {
                // pinching: the old bitmaps stretch until the zoom settles
                self.settle = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(120))
                        .await;
                    let _ = this.update(cx, |this, cx| {
                        this.scale = scale;
                        cx.notify();
                    });
                }));
            } else {
                self.settle = None;
            }
            self.request(visible.clone(), cx);
        }

        let width = (self.widest() * zoom + 2. * MARGIN).max(f32::from(size.width));
        let near = visible.start.saturating_sub(1)..(visible.end + 1).min(tops.len());
        let sheets = near.filter(|_| painted).map(|p| {
            let (w, h) = self.pages.sizes[p];
            let (w, h) = (w * zoom, h * zoom);
            div()
                .absolute()
                .left(px((width - w) / 2.))
                .top(px(tops[p]))
                .w(px(w))
                .h(px(h))
                .bg(white())
                .shadow_sm()
                .when_some(self.shown.get(&p), |d, s| {
                    d.child(img(s.image.clone()).size_full().object_fit(ObjectFit::Fill))
                })
                .when(self.failed.contains(&p), |d| {
                    d.flex()
                        .items_center()
                        .justify_center()
                        .text_color(black())
                        .child("This page can't be shown")
                })
        });
        let sheets: Vec<_> = sheets.collect();
        let view = self.view.clone();
        let stage = div()
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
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
            .child(
                div()
                    .id("pdf-pages")
                    .size_full()
                    .overflow_scroll()
                    .track_scroll(&self.scroll)
                    .child(
                        div()
                            .relative()
                            .flex_none()
                            .w(px(width))
                            .h(px(height))
                            .children(sheets),
                    )
                    // which pages are visible depends on the offset
                    .on_scroll(cx.listener(|_, _, _, cx| cx.notify())),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .child(Scrollbar::new(&self.scroll).axis(ScrollbarAxis::Both)),
            )
            .on_pinch(cx.listener(|this, ev: &PinchEvent, _, cx| {
                this.zoom_to(
                    Some(this.current_zoom() * (1. + ev.delta)),
                    Some(ev.position),
                    cx,
                );
            }))
            .capture_any_mouse_down(cx.listener(|this, _, window, cx| {
                window.focus(&this.focus, cx);
            }));

        let button = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .px(px(6.))
                .rounded(px(3.))
                .cursor_pointer()
                .text_color(fg)
                .hover(move |s| s.bg(hover))
                .child(label)
        };
        // the page at the middle of the view
        let middle = -f32::from(self.scroll.offset().y) + f32::from(size.height) / 2.;
        let page = tops.partition_point(|t| *t <= middle).max(1);
        let bar = div()
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .h(px(26.))
            .border_t_1()
            .border_color(wb(cx, "editorGroup.border").opacity(0.5))
            .text_size(px(12.))
            .text_color(secondary)
            .child(format!("Page {page} of {}", tops.len()))
            .child(div().w(px(12.)))
            .child(
                button("pdf-out", "−").on_click(cx.listener(|this, _, _, cx| {
                    this.zoom_to(Some(this.current_zoom() / STEP), None, cx)
                })),
            )
            .child(
                div()
                    .w(px(44.))
                    .flex()
                    .justify_center()
                    .text_color(fg)
                    .child(format!("{:.0}%", zoom * 100.)),
            )
            .child(
                button("pdf-in", "+").on_click(cx.listener(|this, _, _, cx| {
                    this.zoom_to(Some(this.current_zoom() * STEP), None, cx)
                })),
            )
            .child(
                button("pdf-fit", "Fit Width")
                    .on_click(cx.listener(|this, _, _, cx| this.zoom_to(None, None, cx))),
            );

        div()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .size_full()
            .flex()
            .flex_col()
            .bg(wb(cx, "editor.background"))
            .child(stage)
            .child(bar)
    }
}

/// Pixels for a page at `scale`, within [`MAX_PIXELS`].
fn pixel_size((w, h): (f32, f32), scale: f32) -> (u32, u32) {
    let k = scale.min((MAX_PIXELS / (w * h)).sqrt());
    let side = |v: f32| (v * k).round().clamp(1., 16_000.) as u32;
    (side(w), side(h))
}

#[cfg(target_os = "macos")]
mod native {
    use std::ffi::c_void;
    use std::path::Path;

    use objc2_core_foundation::{CFRetained, CFURL, CGPoint, CGRect, CGSize};
    use objc2_core_graphics::{
        CGBitmapContextCreate, CGColorSpace, CGContext, CGImageAlphaInfo, CGImageByteOrderInfo,
        CGPDFBox, CGPDFDocument, CGPDFPage,
    };

    use super::{Bitmap, pixel_size};

    /// Used on the thread that opened it only.
    pub struct Pdf(CFRetained<CGPDFDocument>);

    impl Pdf {
        pub fn open(path: &Path) -> Result<Self, String> {
            let url = CFURL::from_file_path(path);
            let doc = CGPDFDocument::with_url(url.as_deref()).ok_or("The file is damaged.")?;
            // (an empty password has been tried already)
            if !CGPDFDocument::is_unlocked(Some(&doc)) {
                return Err("The file is protected with a password.".into());
            }
            if CGPDFDocument::number_of_pages(Some(&doc)) == 0 {
                return Err("The file has no pages.".into());
            }
            Ok(Self(doc))
        }

        fn page(&self, ix: usize) -> Option<CFRetained<CGPDFPage>> {
            CGPDFDocument::page(Some(&self.0), ix + 1)
        }

        pub fn sizes(&self) -> Vec<(f32, f32)> {
            (0..CGPDFDocument::number_of_pages(Some(&self.0)))
                .map(|ix| self.page(ix).map_or((612., 792.), |p| size(&p)))
                .collect()
        }

        pub fn draw(&self, ix: usize, scale: f32) -> Option<Bitmap> {
            let page = self.page(ix)?;
            let points = size(&page);
            let (width, height) = pixel_size(points, scale);
            let stride = width as usize * 4;
            let mut data = vec![0u8; stride * height as usize];
            let space = CGColorSpace::new_device_rgb()?;
            // SAFETY: `data` has `stride * height` bytes and outlives the
            // context, which is dropped before it is read.
            let context = unsafe {
                CGBitmapContextCreate(
                    data.as_mut_ptr().cast::<c_void>(),
                    width as usize,
                    height as usize,
                    8,
                    stride,
                    Some(&space),
                    // BGRA in memory
                    CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0,
                )
            }?;
            let c = Some(&*context);
            let all = CGRect::new(
                CGPoint::new(0., 0.),
                CGSize::new(width as f64, height as f64),
            );
            CGContext::set_rgb_fill_color(c, 1., 1., 1., 1.);
            CGContext::fill_rect(c, all);
            CGContext::scale_ctm(
                c,
                width as f64 / points.0 as f64,
                height as f64 / points.1 as f64,
            );
            // at the page's own size it only moves and rotates (it never
            // scales up, hence the scale above)
            let own = CGRect::new(
                CGPoint::new(0., 0.),
                CGSize::new(points.0 as f64, points.1 as f64),
            );
            let fit = CGPDFPage::drawing_transform(Some(&page), CGPDFBox::CropBox, own, 0, false);
            CGContext::concat_ctm(c, fit);
            CGContext::draw_pdf_page(c, Some(&page));
            drop(context);
            Some(Bitmap {
                width,
                height,
                data,
            })
        }
    }

    /// As shown: cropped and rotated.
    fn size(page: &CGPDFPage) -> (f32, f32) {
        let r = CGPDFPage::box_rect(Some(page), CGPDFBox::CropBox);
        let (w, h) = (r.size.width as f32, r.size.height as f32);
        if !(w >= 1. && h >= 1.) {
            return (612., 792.);
        }
        match CGPDFPage::rotation_angle(Some(page)).rem_euclid(180) {
            90 => (h, w),
            _ => (w, h),
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod native {
    use std::path::Path;

    use super::Bitmap;

    pub struct Pdf;

    impl Pdf {
        pub fn open(_: &Path) -> Result<Self, String> {
            Err("PDF files have no preview on this system.".into())
        }
        pub fn sizes(&self) -> Vec<(f32, f32)> {
            vec![]
        }
        pub fn draw(&self, _: usize, _: f32) -> Option<Bitmap> {
            None
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::pixel_size;

    /// Two pages, 200 × 100 points: a red square in the lower left corner; the
    /// second one is turned by 90°.
    pub fn sample_pdf() -> Vec<u8> {
        let draw = "1 0 0 rg 0 0 50 50 re f";
        let page = |extra: &str| {
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 5 0 R {extra} >>"
            )
        };
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_string(),
            page(""),
            page("/Rotate 90"),
            format!("<< /Length {} >>\nstream\n{draw}\nendstream", draw.len()),
        ];
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut at = Vec::new();
        for (i, o) in objects.iter().enumerate() {
            at.push(out.len());
            out.extend(format!("{} 0 obj\n{o}\nendobj\n", i + 1).bytes());
        }
        let xref = out.len();
        out.extend(b"xref\n0 6\n0000000000 65535 f \n");
        at.iter()
            .for_each(|a| out.extend(format!("{a:010} 00000 n \n").bytes()));
        out.extend(
            format!("trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").bytes(),
        );
        out
    }

    #[test]
    fn bitmaps_stay_small() {
        assert_eq!(pixel_size((612., 792.), 2.), (1224, 1584));
        let (w, h) = pixel_size((612., 792.), 16.);
        assert!(w * h <= 12_100_000);
        assert_eq!(pixel_size((0.5, 0.5), 0.1), (1, 1));
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn draws_pages() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.pdf");
        std::fs::write(&p, sample_pdf()).unwrap();
        let pdf = super::native::Pdf::open(&p).unwrap();
        assert_eq!(pdf.sizes(), [(200., 100.), (100., 200.)]);
        let at = |page: usize, x: u32, y: u32| {
            let b = pdf.draw(page, 2.).unwrap();
            let i = ((y * b.width + x) * 4) as usize;
            let px = &b.data[i..i + 4];
            assert_eq!(px[3], 255);
            // BGRA: red or white
            (px[2] > 200 && px[0] < 100, px[0] > 200 && px[1] > 200)
        };
        assert_eq!(at(0, 20, 180), (true, false)); // bottom left
        assert_eq!(at(0, 380, 20), (false, true)); // top right
        assert_eq!(at(1, 20, 20), (true, false)); // turned clockwise: top left
        assert_eq!(at(1, 180, 380), (false, true));
        assert!(pdf.draw(9, 1.).is_none());

        std::fs::write(&p, "%PDF-1.4 nothing").unwrap();
        assert!(super::native::Pdf::open(&p).is_err());
    }
}
