//! VS Code's image preview: an image file opens fitted to the editor area
//! (never scaled up), with zoom and panning:
//! - pinch, ⌘/Ctrl + scroll: zoom around the pointer
//! - scroll / drag: pan
//! - `+` / `-` zoom, `0` fit, `1` actual size; the buttons at the bottom
//!   do the same.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;

use crate::ui::wb;

const MIN_ZOOM: f32 = 0.02;
const MAX_ZOOM: f32 = 32.;
const STEP: f32 = 1.25;

pub struct ImageView {
    pub path: PathBuf,
    image: Arc<Image>,
    /// width × height in pixels (SVG: its viewBox size)
    dims: (f32, f32),
    /// whether `dims` came from the file (unknown sizes are not shown)
    known_dims: bool,
    bytes: usize,
    /// `None`: fit to the view (never above 100%)
    zoom: Option<f32>,
    /// image center relative to the view center
    offset: Point<Pixels>,
    /// last drag position while panning with the mouse
    drag: Option<Point<Pixels>>,
    /// the view's bounds from the last paint
    view: Rc<Cell<Bounds<Pixels>>>,
    focus: FocusHandle,
}

/// Formats gpui can draw, by extension.
pub fn format_of(path: &Path) -> Option<ImageFormat> {
    use ImageFormat as F;
    Some(
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "png" => F::Png,
            "jpg" | "jpeg" => F::Jpeg,
            "gif" => F::Gif,
            "webp" => F::Webp,
            "svg" => F::Svg,
            "bmp" => F::Bmp,
            "tif" | "tiff" => F::Tiff,
            "ico" => F::Ico,
            _ => return None,
        },
    )
}

fn dims_of(format: ImageFormat, bytes: &[u8]) -> Option<(f32, f32)> {
    match format {
        ImageFormat::Svg => {
            let tree =
                resvg::usvg::Tree::from_data(bytes, &resvg::usvg::Options::default()).ok()?;
            Some((tree.size().width(), tree.size().height()))
        }
        _ => imagesize::blob_size(bytes)
            .ok()
            .map(|s| (s.width as f32, s.height as f32)),
    }
    .filter(|(w, h)| *w > 0. && *h > 0.)
}

impl ImageView {
    /// `None` when `path` is not an image (or can't be read).
    pub fn load(path: &Path, cx: &mut App) -> Option<Self> {
        let format = format_of(path)?;
        let bytes = std::fs::read(path).ok()?;
        let dims = dims_of(format, &bytes);
        Some(Self {
            path: path.to_path_buf(),
            known_dims: dims.is_some(),
            dims: dims.unwrap_or((800., 600.)),
            bytes: bytes.len(),
            image: Arc::new(Image::from_bytes(format, bytes)),
            zoom: None,
            offset: Point::default(),
            drag: None,
            view: Rc::new(Cell::new(Bounds::default())),
            focus: cx.focus_handle(),
        })
    }

    pub fn name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    fn fit_scale(&self) -> f32 {
        let size = self.view.get().size;
        let (w, h) = self.dims;
        let pad = 32.;
        let fit = ((f32::from(size.width) - pad) / w).min((f32::from(size.height) - pad) / h);
        if fit.is_finite() && fit > 0. {
            fit.min(1.)
        } else {
            1.
        }
    }

    fn scale(&self) -> f32 {
        self.zoom.unwrap_or_else(|| self.fit_scale())
    }

    /// Zooms to `to`, keeping the image point under `at` (window coordinates;
    /// `None`: the view center) where it is.
    fn zoom_to(&mut self, to: f32, at: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        let old = self.scale();
        let new = to.clamp(MIN_ZOOM, MAX_ZOOM);
        let center = self.view.get().center();
        let at = at.unwrap_or(center);
        // the image point under `at` stays put: offset' = q - u * new
        let q = at - center;
        let k = new / old;
        self.offset = point(
            q.x - (q.x - self.offset.x) * k,
            q.y - (q.y - self.offset.y) * k,
        );
        self.zoom = Some(new);
        cx.notify();
    }

    fn fit(&mut self, cx: &mut Context<Self>) {
        self.zoom = None;
        self.offset = Point::default();
        cx.notify();
    }

    fn actual_size(&mut self, cx: &mut Context<Self>) {
        self.zoom_to(1., None, cx);
    }

    fn on_key(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let m = &ev.keystroke.modifiers;
        if m.platform || m.control || m.alt {
            return;
        }
        match ev.keystroke.key.as_str() {
            "+" | "=" => self.zoom_to(self.scale() * STEP, None, cx),
            "-" => self.zoom_to(self.scale() / STEP, None, cx),
            "0" => self.fit(cx),
            "1" => self.actual_size(cx),
            _ => return,
        }
        cx.stop_propagation();
    }
}

impl Render for ImageView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let secondary = wb(cx, "descriptionForeground");
        let fg = wb(cx, "foreground");
        let hover = wb(cx, "toolbar.hoverBackground");
        let s = self.scale();
        let (w, h) = (self.dims.0 * s, self.dims.1 * s);
        let size = self.view.get().size;
        let left = f32::from(size.width) / 2. + f32::from(self.offset.x) - w / 2.;
        let top = f32::from(size.height) / 2. + f32::from(self.offset.y) - h / 2.;
        let view = self.view.clone();
        let painted = size.width > px(0.);

        let stage = div()
            .id("image-stage")
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .cursor(if self.drag.is_some() {
                CursorStyle::ClosedHand
            } else {
                CursorStyle::OpenHand
            })
            // remember the view size; the first frame lays out before it's known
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
            .when(painted, |d| {
                d.child(
                    div()
                        .absolute()
                        .left(px(left))
                        .top(px(top))
                        .w(px(w))
                        .h(px(h))
                        .child(
                            img(self.image.clone())
                                .size_full()
                                .object_fit(ObjectFit::Fill),
                        ),
                )
            })
            .on_pinch(cx.listener(|this, ev: &PinchEvent, _, cx| {
                this.zoom_to(this.scale() * (1. + ev.delta), Some(ev.position), cx);
            }))
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                let d = ev.delta.pixel_delta(px(20.));
                if ev.modifiers.platform || ev.modifiers.control {
                    let factor = (1. + f32::from(d.y) / 200.).clamp(0.5, 2.);
                    this.zoom_to(this.scale() * factor, Some(ev.position), cx);
                } else {
                    this.offset += d;
                    if this.zoom.is_none() {
                        this.zoom = Some(this.scale());
                    }
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    if ev.click_count == 2 {
                        // double-click: fit <-> actual size
                        if this.zoom.is_none() {
                            this.actual_size(cx)
                        } else {
                            this.fit(cx)
                        }
                        return;
                    }
                    this.drag = Some(ev.position);
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                let Some(last) = this.drag else { return };
                if ev.pressed_button != Some(MouseButton::Left) {
                    this.drag = None;
                    cx.notify();
                    return;
                }
                this.offset += ev.position - last;
                if this.zoom.is_none() {
                    this.zoom = Some(this.scale());
                }
                this.drag = Some(ev.position);
                cx.notify();
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.drag = None;
                    cx.notify();
                }),
            );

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
        let mut info = vec![self.name()];
        if self.known_dims {
            info.push(format!("{} × {}", self.dims.0.round(), self.dims.1.round()));
        }
        info.push(human_size(self.bytes));
        let bar = div()
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .py(px(4.))
            .text_size(px(12.))
            .text_color(secondary)
            .child(info.join(" · "))
            .child(div().w(px(12.)))
            .child(button("img-out", "−").on_click(
                cx.listener(|this, _, _, cx| this.zoom_to(this.scale() / STEP, None, cx)),
            ))
            .child(
                div()
                    .w(px(44.))
                    .flex()
                    .justify_center()
                    .text_color(fg)
                    .child(format!("{:.0}%", s * 100.)),
            )
            .child(button("img-in", "+").on_click(
                cx.listener(|this, _, _, cx| this.zoom_to(this.scale() * STEP, None, cx)),
            ))
            .child(button("img-fit", "Fit").on_click(cx.listener(|this, _, _, cx| this.fit(cx))))
            .child(
                button("img-100", "100%")
                    .on_click(cx.listener(|this, _, _, cx| this.actual_size(cx))),
            )
            .child(div().w(px(12.)))
            .child(crate::doc::open_button(self.path.clone(), cx));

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

pub fn human_size(bytes: usize) -> String {
    let b = bytes as f64;
    if b < 1024. {
        format!("{bytes} B")
    } else if b < 1024. * 1024. {
        format!("{:.1} KB", b / 1024.)
    } else {
        format!("{:.1} MB", b / 1024. / 1024.)
    }
}

#[cfg(test)]
mod tests {
    use super::{Path, format_of, human_size};

    #[test]
    fn formats_and_sizes() {
        assert!(format_of(Path::new("a/B.PNG")).is_some());
        assert!(format_of(Path::new("logo.svg")).is_some());
        assert!(format_of(Path::new("main.rs")).is_none());
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(2048), "2.0 KB");
        assert_eq!(human_size(3 * 1024 * 1024), "3.0 MB");
    }
}
