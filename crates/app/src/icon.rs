//! The app icon: "Fe" (a mirrored F) drawn as SVG in an accent color. Every
//! window gets its own random color (like VS Code's Peacock), and the Dock
//! icon follows the window in front, so windows are easy to tell apart.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};

/// Hue of the bundled icon (Finder / Spotlight): Claude orange.
pub const DEFAULT_HUE: f32 = 18.;

/// A hue for a new window: a random start, then golden-angle steps, so
/// windows opened one after another never get similar colors.
pub fn next_hue() -> f32 {
    static N: AtomicU32 = AtomicU32::new(0);
    static START: std::sync::LazyLock<f32> = std::sync::LazyLock::new(|| {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        ((t.as_nanos() ^ std::process::id() as u128) % 360) as f32
    });
    let n = N.fetch_add(1, Ordering::Relaxed) as f32;
    (*START + n * 137.508) % 360.
}

fn hsl(h: f32, s: f32, l: f32) -> String {
    format!("hsl({:.0},{:.0}%,{:.0}%)", h, s * 100., l * 100.)
}

/// A mirrored capital F and a lowercase e, from JetBrains Mono Regular
/// (SIL Open Font License, see NOTICE.md), placed on the 1024px grid.
const MARK: &str = r#"<path d="M38.0 -0.0L38.0 -292.0L210.0 -292.0L210.0 -259.2L73.2 -259.2L73.2 -162.4L199.6 -162.4L199.6 -129.6L74.0 -129.6L74.0 -0.0L38.0 -0.0Z" transform="translate(549.5 702.0) scale(-1.3014 1.3014)"/><path d="M120.0 4.0Q81.2 4.0 57.4 -19.4Q33.6 -42.8 33.6 -84.0L33.6 -136.0Q33.6 -177.2 57.4 -200.6Q81.2 -224.0 120.0 -224.0Q146.0 -224.0 165.4 -213.6Q184.8 -203.2 195.6 -184.4Q206.4 -165.6 206.4 -140.0L206.4 -100.8L68.8 -100.8L68.8 -80.0Q68.8 -55.6 82.8 -41.4Q96.8 -27.2 120.0 -27.2Q140.0 -27.2 153.0 -35.0Q166.0 -42.8 168.8 -56.0L204.8 -56.0Q201.2 -28.4 178.0 -12.2Q154.8 4.0 120.0 4.0ZM68.8 -128.8L171.2 -128.8L171.2 -140.0Q171.2 -166.0 157.8 -180.2Q144.4 -194.4 120.0 -194.4Q95.6 -194.4 82.2 -180.2Q68.8 -166.0 68.8 -140.0L68.8 -128.8Z" transform="translate(479.2 702.0) scale(1.3014)"/>"#;

/// The icon as SVG (1024×1024, Apple's icon grid: 824 body, r=185):
/// flat and minimal, the letters in the window's color on a dark tile.
pub fn svg(hue: f32) -> String {
    let color = hsl(hue, 0.85, 0.62);
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="1024" viewBox="0 0 1024 1024">
<rect x="100" y="100" width="824" height="824" rx="185" fill="#1c1e22"/>
<g fill="{color}">{MARK}</g>
</svg>"##
    )
}

/// Renders the icon as PNG.
pub fn png(hue: f32, size: u32) -> Option<Vec<u8>> {
    render_svg(&svg(hue), size, size)
}

/// Renders any SVG to PNG at `w`×`h` (scaled from its own size).
fn render_svg(svg: &str, w: u32, h: u32) -> Option<Vec<u8>> {
    let tree = resvg::usvg::Tree::from_str(svg, &resvg::usvg::Options::default()).ok()?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(w, h)?;
    let scale = w as f32 / tree.size().width();
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    pixmap.encode_png().ok()
}

/// Shows the icon in `hue` in the Dock (cached per hue).
pub fn set_dock(hue: f32) {
    thread_local! {
        static CACHE: RefCell<HashMap<u32, Vec<u8>>> = RefCell::new(HashMap::new());
        static SHOWN: RefCell<Option<u32>> = const { RefCell::new(None) };
    }
    let key = (hue * 10.) as u32;
    if SHOWN.with(|s| *s.borrow() == Some(key)) {
        return;
    }
    let bytes = CACHE.with(|c| {
        c.borrow_mut()
            .entry(key)
            .or_insert_with(|| png(hue, 512).unwrap_or_default())
            .clone()
    });
    if !bytes.is_empty() {
        platform_set_dock(&bytes);
        SHOWN.with(|s| *s.borrow_mut() = Some(key));
    }
}

#[cfg(target_os = "macos")]
fn platform_set_dock(png: &[u8]) {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    // SAFETY: plain AppKit calls on the main thread (gpui callbacks run there)
    unsafe {
        let data: *mut AnyObject = msg_send![class!(NSData), dataWithBytes: png.as_ptr().cast::<std::ffi::c_void>(), length: png.len()];
        let image: *mut AnyObject = msg_send![class!(NSImage), alloc];
        let image: *mut AnyObject = msg_send![image, initWithData: data];
        if image.is_null() {
            return;
        }
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let _: () = msg_send![app, setApplicationIconImage: image];
        let _: () = msg_send![image, release];
    }
}

#[cfg(not(target_os = "macos"))]
fn platform_set_dock(_png: &[u8]) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders() {
        let png = png(200., 64).expect("png");
        assert!(png.starts_with(b"\x89PNG"));
        let (a, b) = (next_hue(), next_hue());
        assert!((a - b).abs() > 30.);
    }
}
