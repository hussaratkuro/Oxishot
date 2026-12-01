//! Annotations on a screenshot, kept as editable shapes in picture pixels
//! until export, and the exporter that turns them into one flat picture.
//! Blur and pixelate rewrite the picture's own pixels from coarse block
//! averages, so what was under them is gone, not hidden.

use eframe::egui::{Pos2, Rect, Vec2, pos2, vec2};
use image::RgbaImage;
use tiny_skia::{FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Stroke as SkStroke, Transform};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Tool {
    Select,
    Pen,
    Marker,
    Arrow,
    Line,
    Rect,
    Ellipse,
    Text,
    Step,
    Blur,
    Pixelate,
    Crop,
}

impl Tool {
    pub const ALL: [Tool; 12] = [Tool::Select, Tool::Pen, Tool::Marker, Tool::Arrow, Tool::Line, Tool::Rect, Tool::Ellipse, Tool::Text, Tool::Step, Tool::Blur, Tool::Pixelate, Tool::Crop];
    pub fn name(self) -> &'static str {
        match self {
            Tool::Select => "Select",
            Tool::Pen => "Pen",
            Tool::Marker => "Highlighter",
            Tool::Arrow => "Arrow",
            Tool::Line => "Line",
            Tool::Rect => "Rectangle",
            Tool::Ellipse => "Ellipse",
            Tool::Text => "Text",
            Tool::Step => "Steps",
            Tool::Blur => "Blur",
            Tool::Pixelate => "Pixelate",
            Tool::Crop => "Crop",
        }
    }
    pub fn icon(self) -> &'static str {
        match self {
            Tool::Select => "⬉",
            Tool::Pen => "✏",
            Tool::Marker => "🖍",
            Tool::Arrow => "➡",
            Tool::Line => "╱",
            Tool::Rect => "⬜",
            Tool::Ellipse => "⭕",
            Tool::Text => "A",
            Tool::Step => "①",
            Tool::Blur => "💧",
            Tool::Pixelate => "▦",
            Tool::Crop => "✂",
        }
    }
    pub fn key(self) -> eframe::egui::Key {
        use eframe::egui::Key;
        match self {
            Tool::Select => Key::V,
            Tool::Pen => Key::P,
            Tool::Marker => Key::H,
            Tool::Arrow => Key::A,
            Tool::Line => Key::L,
            Tool::Rect => Key::R,
            Tool::Ellipse => Key::E,
            Tool::Text => Key::T,
            Tool::Step => Key::N,
            Tool::Blur => Key::B,
            Tool::Pixelate => Key::X,
            Tool::Crop => Key::C,
        }
    }
    /// What the thickness slider means for this tool, and its range.
    pub fn width_label(self) -> (&'static str, f32, f32) {
        match self {
            Tool::Text => ("Size", 8.0, 160.0),
            Tool::Step => ("Size", 6.0, 80.0),
            Tool::Blur => ("Strength", 4.0, 64.0),
            Tool::Pixelate => ("Block", 4.0, 64.0),
            _ => ("Thickness", 1.0, 48.0),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    /// Pen or highlighter: x, y, pressure (0.5 draws the chosen width).
    Stroke { pts: Vec<[f32; 3]>, marker: bool },
    Line,
    Arrow,
    Rect,
    Ellipse,
    Text(String),
    /// A numbered marker; its number is its place among the steps.
    Step,
    Blur,
    Pixelate,
}

/// One annotation. Points are picture pixels; `width` is the thickness, the
/// text or marker size, or the blur strength.
#[derive(Clone, Debug, PartialEq)]
pub struct Ann {
    pub shape: Shape,
    pub a: Pos2,
    pub b: Pos2,
    pub color: [u8; 4],
    pub width: f32,
}

/// How much of the chosen width a pressure draws (from Oxinotes).
pub fn factor(p: f32) -> f32 {
    (0.25 + 1.25 * p.clamp(0.0, 1.0).powf(0.8)).min(1.6)
}

/// One pass of neighbour averaging takes the jitter out of a hand-drawn line (from Oxinotes).
pub fn smooth(pts: &mut [[f32; 3]]) {
    if pts.len() < 3 {
        return;
    }
    let src = pts.to_vec();
    for i in 1..src.len() - 1 {
        pts[i][0] = (src[i - 1][0] + 2.0 * src[i][0] + src[i + 1][0]) / 4.0;
        pts[i][1] = (src[i - 1][1] + 2.0 * src[i][1] + src[i + 1][1]) / 4.0;
    }
}

pub fn dist_seg(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let len = ab.length_sq();
    if len < 1e-6 {
        return p.distance(a);
    }
    let t = ((p - a).dot(ab) / len).clamp(0.0, 1.0);
    p.distance(a + ab * t)
}

impl Ann {
    pub fn rect(&self) -> Rect {
        Rect::from_two_pos(self.a, self.b)
    }
    pub fn half(&self, p: f32) -> f32 {
        match &self.shape {
            Shape::Stroke { marker: false, .. } => self.width * factor(p) / 2.0,
            _ => self.width / 2.0,
        }
    }
    pub fn text_size(&self) -> Vec2 {
        let Shape::Text(t) = &self.shape else { return Vec2::ZERO };
        let (w, h) = crate::font::measure(crate::font::text(), self.width, if t.is_empty() { " " } else { t });
        vec2(w.max(self.width * 0.5), h)
    }
    /// What it covers, for selecting and outlining.
    pub fn bounds(&self) -> Rect {
        match &self.shape {
            Shape::Stroke { pts, .. } => {
                let mut r = Rect::NOTHING;
                for p in pts {
                    r.extend_with(pos2(p[0], p[1]));
                }
                r.expand(self.width * 0.8)
            }
            Shape::Line | Shape::Arrow => self.rect().expand(self.width.max(4.0) * 1.5),
            Shape::Rect | Shape::Ellipse => self.rect().expand(self.width / 2.0),
            Shape::Text(_) => Rect::from_min_size(self.a, self.text_size()),
            Shape::Step => Rect::from_center_size(self.a, Vec2::splat(self.width * 2.0)),
            Shape::Blur | Shape::Pixelate => self.rect(),
        }
    }
    pub fn hit(&self, p: Pos2, tol: f32) -> bool {
        if !self.bounds().expand(tol).contains(p) {
            return false;
        }
        match &self.shape {
            Shape::Stroke { pts, .. } => {
                if pts.len() == 1 {
                    return pos2(pts[0][0], pts[0][1]).distance(p) <= tol + self.half(pts[0][2]);
                }
                pts.windows(2).any(|w| dist_seg(p, pos2(w[0][0], w[0][1]), pos2(w[1][0], w[1][1])) <= tol + self.half(w[0][2]))
            }
            Shape::Line | Shape::Arrow => dist_seg(p, self.a, self.b) <= tol + self.width.max(4.0),
            Shape::Step => self.a.distance(p) <= self.width + tol,
            _ => true,
        }
    }
    pub fn translate(&mut self, d: Vec2) {
        self.a += d;
        self.b += d;
        if let Shape::Stroke { pts, .. } = &mut self.shape {
            for q in pts {
                q[0] += d.x;
                q[1] += d.y;
            }
        }
    }
    /// The points that can be dragged to reshape it.
    pub fn handles(&self) -> Vec<Pos2> {
        match self.shape {
            Shape::Line | Shape::Arrow => vec![self.a, self.b],
            Shape::Rect | Shape::Ellipse | Shape::Blur | Shape::Pixelate => vec![self.a, pos2(self.b.x, self.a.y), self.b, pos2(self.a.x, self.b.y)],
            _ => vec![],
        }
    }
    pub fn drag_handle(&mut self, i: usize, p: Pos2) {
        match (i, &self.shape) {
            (0, _) => self.a = p,
            (1, Shape::Line | Shape::Arrow) => self.b = p,
            (1, _) => (self.b.x, self.a.y) = (p.x, p.y),
            (2, _) => self.b = p,
            (3, _) => (self.a.x, self.b.y) = (p.x, p.y),
            _ => {}
        }
    }
    pub fn is_area(&self) -> bool {
        matches!(self.shape, Shape::Blur | Shape::Pixelate)
    }
}

/// The number a step marker shows: its place among the steps.
pub fn step_number(anns: &[Ann], i: usize) -> usize {
    anns[..=i].iter().filter(|a| a.shape == Shape::Step).count()
}

/// Black or white, whichever reads better on `c`.
pub fn contrast(c: [u8; 4]) -> [u8; 4] {
    let l = (299 * c[0] as u32 + 587 * c[1] as u32 + 114 * c[2] as u32) / 1000;
    if l >= 150 { [17, 17, 17, 255] } else { [255, 255, 255, 255] }
}

/// The arrow head's tip-to-base length and half width.
pub fn arrow_head(width: f32) -> (f32, f32) {
    let len = (width * 4.0).max(12.0);
    (len, len * 0.55)
}

/// The ribbon a pen stroke covers: each point with its half width, and the
/// normals at it scaled for mitred joins, as Oxinotes draws them.
pub fn ribbon(a: &Ann, pts: &[[f32; 3]]) -> Vec<(Pos2, f32, Vec2, bool)> {
    let mut v: Vec<(Pos2, f32)> = Vec::with_capacity(pts.len());
    for q in pts {
        let sp = pos2(q[0], q[1]);
        if v.last().is_none_or(|l| l.0.distance(sp) > 0.15) {
            v.push((sp, a.half(q[2]).max(0.35)));
        }
    }
    let n = v.len();
    let seg = |u: Pos2, w: Pos2| {
        let d = (w - u).normalized();
        vec2(-d.y, d.x)
    };
    (0..n)
        .map(|i| {
            let (c, w) = v[i];
            if n == 1 {
                return (c, w, Vec2::ZERO, true);
            }
            let n_in = if i > 0 { seg(v[i - 1].0, c) } else { seg(c, v[1].0) };
            let n_out = if i + 1 < n { seg(c, v[i + 1].0) } else { n_in };
            let sum = n_in + n_out;
            let (nrm, k) = if sum.length() < 0.1 { (n_in, 1.0) } else { (sum.normalized(), 1.0 / sum.normalized().dot(n_in).max(0.5)) };
            (c, w, nrm * k, n_in.dot(n_out) < 0.3)
        })
        .collect()
}

// ---- destroying pixels ---------------------------------------------------------

fn clamp_rect(img: &RgbaImage, r: Rect) -> Option<(u32, u32, u32, u32)> {
    let x0 = r.min.x.round().clamp(0.0, img.width() as f32) as u32;
    let y0 = r.min.y.round().clamp(0.0, img.height() as f32) as u32;
    let x1 = r.max.x.round().clamp(0.0, img.width() as f32) as u32;
    let y1 = r.max.y.round().clamp(0.0, img.height() as f32) as u32;
    (x1 > x0 && y1 > y0).then_some((x0, y0, x1, y1))
}

/// Averages of `block`-sized cells over the area: all that's kept of it.
fn cells(img: &RgbaImage, (x0, y0, x1, y1): (u32, u32, u32, u32), block: u32) -> (u32, u32, Vec<[f32; 4]>) {
    let (cw, ch) = ((x1 - x0).div_ceil(block), (y1 - y0).div_ceil(block));
    let mut sums = vec![[0f32; 5]; (cw * ch) as usize];
    for y in y0..y1 {
        for x in x0..x1 {
            let p = img.get_pixel(x, y).0;
            let s = &mut sums[(((y - y0) / block) * cw + (x - x0) / block) as usize];
            for k in 0..4 {
                s[k] += p[k] as f32;
            }
            s[4] += 1.0;
        }
    }
    (cw, ch, sums.iter().map(|s| [s[0] / s[4], s[1] / s[4], s[2] / s[4], s[3] / s[4]]).collect())
}

/// Every pixel of the area becomes its cell's average.
pub fn pixelate(img: &mut RgbaImage, r: Rect, block: f32) {
    let Some(area) = clamp_rect(img, r) else { return };
    let block = block.round().max(2.0) as u32;
    let (cw, _, avg) = cells(img, area, block);
    let (x0, y0, x1, y1) = area;
    for y in y0..y1 {
        for x in x0..x1 {
            let a = avg[(((y - y0) / block) * cw + (x - x0) / block) as usize];
            img.put_pixel(x, y, image::Rgba(a.map(|v| v.round() as u8)));
        }
    }
}

/// The area is shrunk to cell averages and smoothly enlarged again: it looks
/// blurred, and nothing finer than a cell can be recovered, because nothing
/// finer than a cell is left.
pub fn blur(img: &mut RgbaImage, r: Rect, strength: f32) {
    let Some(area) = clamp_rect(img, r) else { return };
    let block = strength.round().max(2.0) as u32;
    let (cw, ch, avg) = cells(img, area, block);
    // Two passes of a 3-cell box over the averages soften the cell edges.
    let mut soft = avg.clone();
    for _ in 0..2 {
        let src = soft.clone();
        for j in 0..ch as i32 {
            for i in 0..cw as i32 {
                let mut acc = [0f32; 4];
                let mut n = 0.0;
                for dj in -1..=1 {
                    for di in -1..=1 {
                        let (u, v) = (i + di, j + dj);
                        if u >= 0 && v >= 0 && u < cw as i32 && v < ch as i32 {
                            let s = src[(v as u32 * cw + u as u32) as usize];
                            for k in 0..4 {
                                acc[k] += s[k];
                            }
                            n += 1.0;
                        }
                    }
                }
                soft[(j as u32 * cw + i as u32) as usize] = acc.map(|a| a / n);
            }
        }
    }
    let (x0, y0, x1, y1) = area;
    let at = |i: i64, j: i64| soft[(j.clamp(0, ch as i64 - 1) as u32 * cw + i.clamp(0, cw as i64 - 1) as u32) as usize];
    for y in y0..y1 {
        let fy = ((y - y0) as f32 + 0.5) / block as f32 - 0.5;
        let (j, ty) = (fy.floor() as i64, fy - fy.floor());
        for x in x0..x1 {
            let fx = ((x - x0) as f32 + 0.5) / block as f32 - 0.5;
            let (i, tx) = (fx.floor() as i64, fx - fx.floor());
            let (a, b, c, d) = (at(i, j), at(i + 1, j), at(i, j + 1), at(i + 1, j + 1));
            let px: [u8; 4] = std::array::from_fn(|k| {
                let top = a[k] + (b[k] - a[k]) * tx;
                let bot = c[k] + (d[k] - c[k]) * tx;
                (top + (bot - top) * ty).round() as u8
            });
            img.put_pixel(x, y, image::Rgba(px));
        }
    }
}

/// The screenshot with blur and pixelate areas applied (what the editor shows under the shapes).
pub fn destroyed(base: &RgbaImage, anns: &[Ann]) -> RgbaImage {
    let mut img = base.clone();
    for a in anns {
        match a.shape {
            Shape::Blur => blur(&mut img, a.rect(), a.width),
            Shape::Pixelate => pixelate(&mut img, a.rect(), a.width),
            _ => {}
        }
    }
    img
}

// ---- export -------------------------------------------------------------------

fn paint(c: [u8; 4]) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8(c[0], c[1], c[2], c[3]);
    p.anti_alias = true;
    p
}

/// Text into a premultiplied pixmap.
fn text_into(pm: &mut Pixmap, size: f32, s: &str, x: f32, y: f32, c: [u8; 4]) {
    let (w, h) = (pm.width() as i32, pm.height() as i32);
    let data = pm.data_mut();
    crate::font::draw(crate::font::text(), size, s, x, y, |px, py, cov| {
        if px < 0 || py < 0 || px >= w || py >= h {
            return;
        }
        let i = ((py * w + px) * 4) as usize;
        let a = cov.min(1.0) * c[3] as f32 / 255.0;
        for k in 0..3 {
            data[i + k] = (c[k] as f32 * a + data[i + k] as f32 * (1.0 - a)).round() as u8;
        }
        data[i + 3] = (255.0 * a + data[i + 3] as f32 * (1.0 - a)).round() as u8;
    });
}

fn draw(pm: &mut Pixmap, anns: &[Ann], i: usize) {
    let a = &anns[i];
    let t = Transform::identity();
    let line = |w: f32, cap: LineCap, join: LineJoin| SkStroke { width: w.max(0.5), line_cap: cap, line_join: join, ..Default::default() };
    match &a.shape {
        Shape::Stroke { pts, marker: false } => {
            let r = ribbon(a, pts);
            let mut pb = PathBuilder::new();
            if r.len() > 1 {
                pb.move_to(r[0].0.x + r[0].2.x * r[0].1, r[0].0.y + r[0].2.y * r[0].1);
                for q in &r[1..] {
                    pb.line_to(q.0.x + q.2.x * q.1, q.0.y + q.2.y * q.1);
                }
                for q in r.iter().rev() {
                    pb.line_to(q.0.x - q.2.x * q.1, q.0.y - q.2.y * q.1);
                }
                pb.close();
            }
            // Round ends and sharp turns, as in Oxinotes.
            for (k, q) in r.iter().enumerate() {
                if q.3 || k == 0 || k + 1 == r.len() {
                    pb.push_circle(q.0.x, q.0.y, q.1);
                }
            }
            if let Some(p) = pb.finish() {
                pm.fill_path(&p, &paint(a.color), FillRule::Winding, t, None);
            }
        }
        Shape::Stroke { pts, marker: true } => {
            let mut pb = PathBuilder::new();
            if pts.len() == 1 {
                pb.push_circle(pts[0][0], pts[0][1], a.width / 2.0);
                if let Some(p) = pb.finish() {
                    pm.fill_path(&p, &paint(a.color), FillRule::Winding, t, None);
                }
                return;
            }
            pb.move_to(pts[0][0], pts[0][1]);
            for q in &pts[1..] {
                pb.line_to(q[0], q[1]);
            }
            if let Some(p) = pb.finish() {
                pm.stroke_path(&p, &paint(a.color), &line(a.width, LineCap::Butt, LineJoin::Round), t, None);
            }
        }
        Shape::Line | Shape::Arrow => {
            let mut end = a.b;
            let d = a.b - a.a;
            if a.shape == Shape::Arrow && d.length() > 0.5 {
                let (len, half) = arrow_head(a.width);
                let len = len.min(d.length());
                let u = d.normalized();
                let n = vec2(-u.y, u.x);
                let base = a.b - u * len;
                end = a.b - u * (len * 0.6);
                let mut pb = PathBuilder::new();
                pb.move_to(a.b.x, a.b.y);
                let (l, r) = (base + n * half, base - n * half);
                pb.line_to(l.x, l.y);
                pb.line_to(r.x, r.y);
                pb.close();
                if let Some(p) = pb.finish() {
                    pm.fill_path(&p, &paint(a.color), FillRule::Winding, t, None);
                }
            }
            let mut pb = PathBuilder::new();
            pb.move_to(a.a.x, a.a.y);
            pb.line_to(end.x, end.y);
            if let Some(p) = pb.finish() {
                pm.stroke_path(&p, &paint(a.color), &line(a.width, LineCap::Round, LineJoin::Round), t, None);
            }
        }
        Shape::Rect => {
            let r = a.rect();
            if let Some(p) = tiny_skia::Rect::from_ltrb(r.min.x, r.min.y, r.max.x, r.max.y).map(PathBuilder::from_rect) {
                pm.stroke_path(&p, &paint(a.color), &line(a.width, LineCap::Butt, LineJoin::Miter), t, None);
            }
        }
        Shape::Ellipse => {
            let r = a.rect();
            if let Some(p) = tiny_skia::Rect::from_ltrb(r.min.x, r.min.y, r.max.x.max(r.min.x + 0.5), r.max.y.max(r.min.y + 0.5)).and_then(PathBuilder::from_oval) {
                pm.stroke_path(&p, &paint(a.color), &line(a.width, LineCap::Butt, LineJoin::Round), t, None);
            }
        }
        Shape::Text(s) => text_into(pm, a.width, s, a.a.x, a.a.y, a.color),
        Shape::Step => {
            let mut pb = PathBuilder::new();
            pb.push_circle(a.a.x, a.a.y, a.width);
            if let Some(p) = pb.finish() {
                pm.fill_path(&p, &paint(a.color), FillRule::Winding, t, None);
            }
            let n = step_number(anns, i).to_string();
            let size = a.width * 1.15;
            let (w, h) = crate::font::measure(crate::font::text(), size, &n);
            text_into(pm, size, &n, a.a.x - w / 2.0, a.a.y - h / 2.0, contrast(a.color));
        }
        Shape::Blur | Shape::Pixelate => {}
    }
}

/// The flat picture: destroyed areas, every shape drawn in order, then cropped.
pub fn export(base: &RgbaImage, anns: &[Ann], crop: Option<Rect>) -> RgbaImage {
    let img = destroyed(base, anns);
    let (w, h) = img.dimensions();
    let mut pm = Pixmap::new(w, h).expect("non-empty picture");
    for (d, s) in pm.data_mut().chunks_exact_mut(4).zip(img.pixels()) {
        let a = s[3] as u32;
        d.copy_from_slice(&[(s[0] as u32 * a / 255) as u8, (s[1] as u32 * a / 255) as u8, (s[2] as u32 * a / 255) as u8, s[3]]);
    }
    for i in 0..anns.len() {
        draw(&mut pm, anns, i);
    }
    let mut out = RgbaImage::new(w, h);
    for (d, s) in out.pixels_mut().zip(pm.pixels()) {
        let c = s.demultiply();
        *d = image::Rgba([c.red(), c.green(), c.blue(), c.alpha()]);
    }
    match crop.and_then(|c| clamp_rect(&out, c)) {
        Some((x0, y0, x1, y1)) => image::imageops::crop_imm(&out, x0, y0, x1 - x0, y1 - y0).to_image(),
        None => out,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ann(shape: Shape, a: (f32, f32), b: (f32, f32), color: [u8; 4], width: f32) -> Ann {
        Ann { shape, a: pos2(a.0, a.1), b: pos2(b.0, b.1), color, width }
    }

    /// A busy, repeatable picture: every pixel different from its neighbours.
    fn noise(w: u32, h: u32, seed: u32) -> RgbaImage {
        let mut s = seed.wrapping_mul(2654435761).max(1);
        RgbaImage::from_fn(w, h, |_, _| {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            image::Rgba([s as u8, (s >> 8) as u8, (s >> 16) as u8, 255])
        })
    }

    fn backdrop() -> RgbaImage {
        RgbaImage::from_fn(96, 64, |x, y| if (x / 8 + y / 8) % 2 == 0 { image::Rgba([40, 44, 52, 255]) } else { image::Rgba([60, 64, 72, 255]) })
    }

    /// Compares with the stored picture in tests/golden, writing it the first time
    /// (or with OXISHOT_BLESS=1) so a person can look at it.
    fn golden(name: &str, img: &RgbaImage) {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden").join(format!("{name}.png"));
        if std::env::var_os("OXISHOT_BLESS").is_some() || !path.exists() {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            img.save(&path).unwrap();
        }
        let want = image::open(&path).unwrap().into_rgba8();
        assert_eq!(want.dimensions(), img.dimensions(), "{name}: size");
        let diff = want.pixels().zip(img.pixels()).filter(|(a, b)| a != b).count();
        assert_eq!(diff, 0, "{name}: {diff} pixels differ from {}", path.display());
    }

    const RED: [u8; 4] = [243, 139, 168, 255];
    const YELLOW: [u8; 4] = [249, 226, 175, 110];
    const MAUVE: [u8; 4] = [203, 166, 247, 255];

    #[test]
    fn golden_pictures_of_every_tool() {
        let pen_pts: Vec<[f32; 3]> = (0..40).map(|i| {
            let t = i as f32 / 39.0;
            [10.0 + t * 76.0, 32.0 + (t * 9.0).sin() * 16.0, 0.15 + t * 0.85]
        }).collect();
        let cases: Vec<(&str, Vec<Ann>)> = vec![
            ("pen", vec![ann(Shape::Stroke { pts: pen_pts.clone(), marker: false }, (0.0, 0.0), (0.0, 0.0), RED, 6.0)]),
            ("highlighter", vec![ann(Shape::Stroke { pts: vec![[8.0, 20.0, 0.5], [50.0, 24.0, 0.5], [88.0, 44.0, 0.5]], marker: true }, (0.0, 0.0), (0.0, 0.0), YELLOW, 14.0)]),
            ("arrow", vec![ann(Shape::Arrow, (10.0, 54.0), (84.0, 12.0), RED, 4.0)]),
            ("line", vec![ann(Shape::Line, (10.0, 10.0), (86.0, 54.0), RED, 3.0)]),
            ("rectangle", vec![ann(Shape::Rect, (12.5, 10.5), (83.5, 53.5), MAUVE, 3.0)]),
            ("ellipse", vec![ann(Shape::Ellipse, (10.0, 8.0), (86.0, 56.0), MAUVE, 3.0)]),
            ("text", vec![ann(Shape::Text("Hi!\nOxi".into()), (8.0, 4.0), (8.0, 4.0), RED, 22.0)]),
            ("steps", vec![ann(Shape::Step, (22.0, 32.0), (22.0, 32.0), MAUVE, 12.0), ann(Shape::Step, (50.0, 32.0), (50.0, 32.0), MAUVE, 12.0), ann(Shape::Step, (78.0, 32.0), (78.0, 32.0), RED, 12.0)]),
            ("blur", vec![ann(Shape::Blur, (16.0, 8.0), (80.0, 56.0), RED, 8.0)]),
            ("pixelate", vec![ann(Shape::Pixelate, (16.0, 8.0), (80.0, 56.0), RED, 8.0)]),
        ];
        for (name, anns) in cases {
            golden(name, &export(&backdrop(), &anns, None));
        }
        // Crop keeps just its part, drawn shapes included.
        let anns = vec![ann(Shape::Rect, (12.5, 10.5), (83.5, 53.5), MAUVE, 3.0)];
        let full = export(&backdrop(), &anns, None);
        let cropped = export(&backdrop(), &anns, Some(Rect::from_min_max(pos2(10.0, 8.0), pos2(50.0, 40.0))));
        assert_eq!(cropped.dimensions(), (40, 32));
        assert_eq!(cropped.get_pixel(0, 0), full.get_pixel(10, 8));
        assert_eq!(cropped.get_pixel(39, 31), full.get_pixel(49, 39));
        golden("crop", &cropped);
    }

    #[test]
    fn steps_count_up_and_renumber() {
        let s = |x| ann(Shape::Step, (x, 0.0), (x, 0.0), RED, 10.0);
        let mut v = vec![s(0.0), ann(Shape::Line, (0.0, 0.0), (1.0, 1.0), RED, 1.0), s(1.0), s(2.0)];
        assert_eq!((step_number(&v, 0), step_number(&v, 2), step_number(&v, 3)), (1, 2, 3));
        v.remove(0);
        assert_eq!((step_number(&v, 1), step_number(&v, 2)), (1, 2));
    }

    #[test]
    fn blurred_areas_hold_no_original_pixels_and_cannot_be_recovered() {
        let area = Rect::from_min_max(pos2(16.0, 16.0), pos2(112.0, 80.0));
        for shape in [Shape::Blur, Shape::Pixelate] {
            let anns = vec![ann(shape.clone(), (16.0, 16.0), (112.0, 80.0), RED, 8.0)];
            let a = noise(128, 96, 7);
            let out = export(&a, &anns, None);
            let (mut same, mut total) = (0, 0);
            for y in 16..80 {
                for x in 16..112 {
                    total += 1;
                    same += (out.get_pixel(x, y) == a.get_pixel(x, y)) as u32;
                }
            }
            assert_eq!(same, 0, "{shape:?}: {same} of {total} original pixels survived");
            // Outside it nothing changed.
            assert_eq!(out.get_pixel(5, 5), a.get_pixel(5, 5));
            assert_eq!(out.get_pixel(127, 95), a.get_pixel(127, 95));
            // A different picture with the same cell averages gives the very same
            // export, so no method can tell which one was there: within each 8x8
            // cell, swap pixels around (the average stays, the detail changes).
            let mut b = a.clone();
            for cy in (16..80).step_by(8) {
                for cx in (16..112).step_by(8) {
                    for k in 0..32u32 {
                        let (x1, y1) = (cx + k % 8, cy + k / 8);
                        let (x2, y2) = (cx + 7 - k % 8, cy + 7 - k / 8);
                        let (p, q) = (*b.get_pixel(x1, y1), *b.get_pixel(x2, y2));
                        b.put_pixel(x1, y1, q);
                        b.put_pixel(x2, y2, p);
                    }
                }
            }
            assert_ne!(a, b);
            let out_b = export(&b, &anns, None);
            let crop = |i: &RgbaImage| image::imageops::crop_imm(i, 16, 16, 96, 64).to_image();
            assert!(crop(&out) == crop(&out_b), "{shape:?}: the export still depends on detail inside a cell");
            let _ = area;
        }
    }

    #[test]
    fn handles_reshape() {
        let mut r = ann(Shape::Rect, (10.0, 10.0), (50.0, 40.0), RED, 2.0);
        r.drag_handle(1, pos2(60.0, 5.0));
        assert_eq!((r.a, r.b), (pos2(10.0, 5.0), pos2(60.0, 40.0)));
        r.translate(vec2(1.0, 2.0));
        assert_eq!(r.a, pos2(11.0, 7.0));
        assert!(r.hit(pos2(30.0, 30.0), 2.0));
        let l = ann(Shape::Line, (0.0, 0.0), (100.0, 0.0), RED, 2.0);
        assert!(l.hit(pos2(50.0, 3.0), 2.0) && !l.hit(pos2(50.0, 30.0), 2.0));
    }
}
