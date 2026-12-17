//! Text drawn into pixels without a window: the size labels on the frozen
//! screen and text annotations in exported pictures. Labels use the desktop's
//! font; annotations keep egui's own in the editor and in the export, so a
//! picture looks the same whatever the theme is.

use ab_glyph::{Font, FontRef, PxScale, ScaleFont, point};
use eframe::egui::{Context, FontDefinitions, FontFamily, FontId};
use std::sync::OnceLock;

/// The window's fonts: the desktop's, and "note" for annotations.
pub fn install(ctx: &Context) {
    let mut f = FontDefinitions::default();
    let own = f.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    f.families.insert(FontFamily::Name("note".into()), own);
    crate::sysfont::install(ctx, f);
}

pub fn note(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("note".into()))
}

pub fn ui() -> &'static FontRef<'static> {
    static F: OnceLock<FontRef<'static>> = OnceLock::new();
    F.get_or_init(|| {
        system().filter(|f| "0123456789×".chars().all(|c| f.glyph_id(c).0 != 0)).unwrap_or_else(|| FontRef::try_from_slice(epaint_default_fonts::HACK_REGULAR).expect("bundled font"))
    })
}

fn system() -> Option<FontRef<'static>> {
    let f = crate::sysfont::with(&FontDefinitions::default(), &crate::sysfont::names());
    let face = f.font_data.get("system")?;
    FontRef::try_from_slice_and_index(Box::leak(face.bytes().to_vec().into_boxed_slice()), face.index).ok()
}

pub fn text() -> &'static FontRef<'static> {
    static F: OnceLock<FontRef<'static>> = OnceLock::new();
    F.get_or_init(|| FontRef::try_from_slice(epaint_default_fonts::UBUNTU_LIGHT).expect("bundled font"))
}

/// Height of one line of text at `size` pixels.
pub fn line_height(f: &FontRef<'static>, size: f32) -> f32 {
    let s = f.as_scaled(PxScale::from(size));
    s.height() + s.line_gap()
}

/// Width and height of (possibly several lines of) text.
pub fn measure(f: &FontRef<'static>, size: f32, s: &str) -> (f32, f32) {
    let sc = f.as_scaled(PxScale::from(size));
    let mut w: f32 = 0.0;
    let mut n = 0;
    for line in s.split('\n') {
        n += 1;
        let mut x = 0.0;
        let mut prev = None;
        for c in line.chars() {
            let id = f.glyph_id(c);
            if let Some(p) = prev {
                x += sc.kern(p, id);
            }
            x += sc.h_advance(id);
            prev = Some(id);
        }
        w = w.max(x);
    }
    (w, n as f32 * line_height(f, size))
}

/// Calls `put(x, y, coverage)` for every pixel the text touches, with its top-left at (x, y).
pub fn draw(f: &FontRef<'static>, size: f32, s: &str, x: f32, y: f32, mut put: impl FnMut(i32, i32, f32)) {
    let sc = f.as_scaled(PxScale::from(size));
    for (i, line) in s.split('\n').enumerate() {
        let base = y + i as f32 * line_height(f, size) + sc.ascent();
        let mut cx = x;
        let mut prev = None;
        for c in line.chars() {
            let id = f.glyph_id(c);
            if let Some(p) = prev {
                cx += sc.kern(p, id);
            }
            let g = id.with_scale_and_position(PxScale::from(size), point(cx, base));
            cx += sc.h_advance(id);
            prev = Some(id);
            if let Some(o) = f.outline_glyph(g) {
                let b = o.px_bounds();
                o.draw(|gx, gy, cov| put(b.min.x as i32 + gx as i32, b.min.y as i32 + gy as i32, cov));
            }
        }
    }
}
