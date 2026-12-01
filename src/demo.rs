//! A made-up screenshot with a few annotations, for `--screenshot` checks
//! and for trying the editor without capturing anything.

use crate::ann::{Ann, Shape};
use crate::theme::Palette;
use eframe::egui::{Color32, pos2};
use image::{Rgba, RgbaImage};

fn rgba(c: Color32) -> Rgba<u8> {
    Rgba([c.r(), c.g(), c.b(), 255])
}

fn fill(img: &mut RgbaImage, x0: u32, y0: u32, x1: u32, y1: u32, c: Rgba<u8>) {
    for y in y0..y1.min(img.height()) {
        for x in x0..x1.min(img.width()) {
            img.put_pixel(x, y, c);
        }
    }
}

fn text(img: &mut RgbaImage, x: f32, y: f32, size: f32, c: Color32, s: &str) {
    let (w, h) = (img.width() as i32, img.height() as i32);
    crate::font::draw(crate::font::text(), size, s, x, y, |px, py, cov| {
        if px >= 0 && py >= 0 && px < w && py < h {
            let d = img.get_pixel_mut(px as u32, py as u32);
            let a = cov.min(1.0);
            for (k, v) in [c.r(), c.g(), c.b()].into_iter().enumerate() {
                d[k] = (d[k] as f32 + (v as f32 - d[k] as f32) * a) as u8;
            }
        }
    });
}

/// A desktop with a window on it.
pub fn picture(p: &Palette) -> RgbaImage {
    let (w, h) = (1600, 900);
    let mut img = RgbaImage::from_fn(w, h, |x, y| {
        let t = (x as f32 / w as f32 + y as f32 / h as f32) / 2.0;
        let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t) as u8;
        Rgba([mix(p.mauve.r() / 2, p.blue.r() / 3), mix(p.mauve.g() / 3, p.teal.g() / 2), mix(p.mauve.b() / 2, p.blue.b() / 2), 255])
    });
    fill(&mut img, 0, 0, w, 34, rgba(p.crust));
    text(&mut img, 16.0, 6.0, 18.0, p.subtext1, "1  2  3  4");
    text(&mut img, 1480.0, 6.0, 18.0, p.subtext1, "14:02");
    // The window.
    fill(&mut img, 240, 120, 1360, 800, rgba(p.base));
    fill(&mut img, 240, 120, 1360, 164, rgba(p.mantle));
    text(&mut img, 264.0, 130.0, 22.0, p.text, "Settings — Account");
    for (i, c) in [p.red, p.yellow, p.green].into_iter().enumerate() {
        fill(&mut img, 1280 + i as u32 * 26, 134, 1296 + i as u32 * 26, 150, rgba(c));
    }
    fill(&mut img, 240, 164, 520, 800, rgba(p.mantle));
    for (i, s) in ["Profile", "Account", "Security", "Notifications", "Privacy"].iter().enumerate() {
        text(&mut img, 280.0, 200.0 + i as f32 * 48.0, 22.0, if i == 1 { p.mauve } else { p.subtext0 }, s);
    }
    text(&mut img, 570.0, 200.0, 32.0, p.text, "Account");
    let rows = [("Name", "Ada Example"), ("E-mail", "ada@example.org"), ("API key", "demo-0000-0000-0000"), ("Plan", "Team, 5 seats")];
    for (i, (k, v)) in rows.iter().enumerate() {
        let y = 270.0 + i as f32 * 64.0;
        text(&mut img, 570.0, y, 20.0, p.subtext0, k);
        fill(&mut img, 720, y as u32 - 6, 1300, y as u32 + 34, rgba(p.surface0));
        text(&mut img, 736.0, y, 22.0, p.text, v);
    }
    fill(&mut img, 570, 560, 760, 610, rgba(p.mauve));
    text(&mut img, 600.0, 570.0, 22.0, p.on_accent, "Save changes");
    img
}

pub fn annotations(p: &Palette, s: f32) -> Vec<Ann> {
    let c = |c: Color32| [c.r(), c.g(), c.b(), 255];
    let pts: Vec<[f32; 3]> = (0..60)
        .map(|i| {
            let t = i as f32 / 59.0;
            [560.0 + t * 230.0, 640.0 + (t * 6.0).sin() * 10.0, 0.2 + 0.8 * (t * 3.1).sin().abs()]
        })
        .collect();
    vec![
        Ann { shape: Shape::Blur, a: pos2(720.0, 386.0), b: pos2(1300.0, 426.0), color: c(p.text), width: 12.0 * s },
        Ann { shape: Shape::Arrow, a: pos2(1080.0, 680.0), b: pos2(780.0, 600.0), color: c(p.red), width: 5.0 * s },
        Ann { shape: Shape::Rect, a: pos2(560.0, 552.0), b: pos2(770.0, 618.0), color: c(p.mauve), width: 3.0 * s },
        Ann { shape: Shape::Step, a: pos2(700.0, 262.0), b: pos2(700.0, 262.0), color: c(p.mauve), width: 14.0 * s },
        Ann { shape: Shape::Step, a: pos2(700.0, 518.0), b: pos2(700.0, 518.0), color: c(p.mauve), width: 14.0 * s },
        Ann { shape: Shape::Stroke { pts: vec![[730.0, 284.0, 0.5], [960.0, 284.0, 0.5]], marker: true }, a: pos2(0.0, 0.0), b: pos2(0.0, 0.0), color: [p.yellow.r(), p.yellow.g(), p.yellow.b(), 110], width: 26.0 * s },
        Ann { shape: Shape::Stroke { pts, marker: false }, a: pos2(0.0, 0.0), b: pos2(0.0, 0.0), color: c(p.red), width: 4.0 * s },
        Ann { shape: Shape::Text("Click here to keep it".into()), a: pos2(1090.0, 666.0), b: pos2(1090.0, 666.0), color: c(p.red), width: 28.0 * s },
        Ann { shape: Shape::Ellipse, a: pos2(1270.0, 124.0), b: pos2(1352.0, 160.0), color: c(p.peach), width: 3.0 * s },
    ]
}

#[cfg(test)]
mod tests {
    /// `cargo test -- --ignored demo_export` writes shots/demo-export.png, to compare by eye with the editor.
    #[test]
    #[ignore]
    fn demo_export() {
        let p = crate::theme::Palette::mocha();
        let img = crate::ann::export(&super::picture(&p), &super::annotations(&p, 1.0), None);
        img.save(concat!(env!("CARGO_MANIFEST_DIR"), "/shots/demo-export.png")).unwrap();
    }
}
