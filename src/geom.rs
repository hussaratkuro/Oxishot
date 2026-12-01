//! Desktop geometry: monitors in the compositor's logical space, how their
//! captured pixels map onto it, snapping, and putting a region's pixels
//! together from one or several monitors.

use image::{Rgba, RgbaImage};

/// A rectangle in the desktop's logical space (what Hyprland calls the layout).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct R {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl R {
    pub fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }
    pub fn from_points(a: (f64, f64), b: (f64, f64)) -> Self {
        Self::new(a.0.min(b.0), a.1.min(b.1), (a.0 - b.0).abs(), (a.1 - b.1).abs())
    }
    pub fn right(&self) -> f64 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f64 {
        self.y + self.h
    }
    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && y >= self.y && x < self.right() && y < self.bottom()
    }
    pub fn intersect(&self, o: &R) -> Option<R> {
        let (x0, y0) = (self.x.max(o.x), self.y.max(o.y));
        let (x1, y1) = (self.right().min(o.right()), self.bottom().min(o.bottom()));
        (x1 > x0 && y1 > y0).then(|| R::new(x0, y0, x1 - x0, y1 - y0))
    }
    pub fn union(&self, o: &R) -> R {
        let (x0, y0) = (self.x.min(o.x), self.y.min(o.y));
        R::new(x0, y0, self.right().max(o.right()) - x0, self.bottom().max(o.bottom()) - y0)
    }
    pub fn inside(&self, o: &R) -> bool {
        self.x >= o.x && self.y >= o.y && self.right() <= o.right() && self.bottom() <= o.bottom()
    }
}

/// One monitor: where it sits in logical space and how many pixels its
/// capture has (already turned the way the monitor is turned).
#[derive(Clone, Debug, PartialEq)]
pub struct Monitor {
    pub name: String,
    pub rect: R,
    pub pw: u32,
    pub ph: u32,
}

impl Monitor {
    /// Pixels per logical unit, across and down (the monitor's scale).
    pub fn sx(&self) -> f64 {
        self.pw as f64 / self.rect.w
    }
    pub fn sy(&self) -> f64 {
        self.ph as f64 / self.rect.h
    }
    /// The pixel edge nearest to a logical x or y, so a selection lands on whole pixels.
    pub fn snap_x(&self, x: f64) -> f64 {
        self.rect.x + ((x - self.rect.x) * self.sx()).round() / self.sx()
    }
    pub fn snap_y(&self, y: f64) -> f64 {
        self.rect.y + ((y - self.rect.y) * self.sy()).round() / self.sy()
    }
    /// The pixel under a logical point.
    pub fn pixel(&self, x: f64, y: f64) -> (i64, i64) {
        (((x - self.rect.x) * self.sx()).floor() as i64, ((y - self.rect.y) * self.sy()).floor() as i64)
    }
    /// A logical rectangle as whole pixels of this monitor: each edge rounds on
    /// its own, so neighbouring selections share edges and nothing is off by one.
    pub fn pixels(&self, r: &R) -> (u32, u32, u32, u32) {
        let cx = |v: f64| ((v - self.rect.x) * self.sx()).round().clamp(0.0, self.pw as f64) as u32;
        let cy = |v: f64| ((v - self.rect.y) * self.sy()).round().clamp(0.0, self.ph as f64) as u32;
        let (x0, y0) = (cx(r.x), cy(r.y));
        (x0, y0, cx(r.right()) - x0, cy(r.bottom()) - y0)
    }
}

/// The monitor holding a logical point.
pub fn monitor_at(mons: &[Monitor], x: f64, y: f64) -> Option<usize> {
    mons.iter().position(|m| m.rect.contains(x, y))
}

/// Every monitor's area together.
pub fn desktop(mons: &[Monitor]) -> R {
    mons.iter().map(|m| m.rect).reduce(|a, b| a.union(&b)).unwrap_or_default()
}

/// The size in pixels a region comes out at (the sharpest monitor it touches decides).
pub fn output_size(region: &R, mons: &[Monitor]) -> (u32, u32) {
    let touched: Vec<&Monitor> = mons.iter().filter(|m| m.rect.intersect(region).is_some()).collect();
    if let [m] = touched[..] {
        if region.inside(&m.rect) {
            let (_, _, w, h) = m.pixels(region);
            return (w, h);
        }
    }
    let s = touched.iter().map(|m| m.sx().max(m.sy())).fold(0.0, f64::max).max(1.0);
    ((region.w * s).round().max(1.0) as u32, (region.h * s).round().max(1.0) as u32)
}

/// The region's pixels. Inside one monitor that's an exact crop of what it
/// showed. Across monitors the sharpest one keeps its pixels and the others
/// are enlarged by repeating pixels (never smoothed, so nothing blurs); the
/// gaps between monitors stay transparent.
pub fn compose(region: &R, mons: &[Monitor], imgs: &[&RgbaImage]) -> RgbaImage {
    let touched: Vec<usize> = (0..mons.len()).filter(|&i| mons[i].rect.intersect(region).is_some()).collect();
    if let [i] = touched[..] {
        if region.inside(&mons[i].rect) {
            let (x, y, w, h) = mons[i].pixels(region);
            return image::imageops::crop_imm(imgs[i], x, y, w.max(1), h.max(1)).to_image();
        }
    }
    let (w, h) = output_size(region, mons);
    let (sx, sy) = (w as f64 / region.w, h as f64 / region.h);
    let mut out = RgbaImage::from_pixel(w, h, Rgba([0, 0, 0, 0]));
    let mut last = 0usize;
    for oy in 0..h {
        let gy = region.y + (oy as f64 + 0.5) / sy;
        for ox in 0..w {
            let gx = region.x + (ox as f64 + 0.5) / sx;
            if !mons.get(last).is_some_and(|m| m.rect.contains(gx, gy)) {
                match monitor_at(mons, gx, gy) {
                    Some(i) => last = i,
                    None => continue,
                }
            }
            let (px, py) = mons[last].pixel(gx, gy);
            let img = imgs[last];
            let (px, py) = (px.clamp(0, img.width() as i64 - 1) as u32, py.clamp(0, img.height() as i64 - 1) as u32);
            out.put_pixel(ox, oy, *img.get_pixel(px, py));
        }
    }
    out
}

/// The nearest edge within `tol` of `v`, or `v`.
pub fn snap(v: f64, edges: &[f64], tol: f64) -> f64 {
    edges.iter().copied().filter(|e| (e - v).abs() <= tol).min_by(|a, b| (a - v).abs().total_cmp(&(b - v).abs())).unwrap_or(v)
}

/// The edges a selection can snap to: every window's and monitor's sides.
pub fn edges(wins: &[R], mons: &[Monitor]) -> (Vec<f64>, Vec<f64>) {
    let rects = wins.iter().chain(mons.iter().map(|m| &m.rect));
    let (mut xs, mut ys) = (vec![], vec![]);
    for r in rects {
        xs.extend([r.x, r.right()]);
        ys.extend([r.y, r.bottom()]);
    }
    (xs, ys)
}

/// Moves a whole rectangle so whichever of its sides is closest to an edge
/// lands on it; the size stays.
pub fn snap_move(r: R, xs: &[f64], ys: &[f64], tol: f64) -> R {
    let best = |a: f64, b: f64, es: &[f64]| {
        let da = snap(a, es, tol) - a;
        let db = snap(b, es, tol) - b;
        match (da != 0.0, db != 0.0) {
            (true, true) if db.abs() < da.abs() => db,
            (true, _) => da,
            (_, true) => db,
            _ => 0.0,
        }
    };
    R::new(r.x + best(r.x, r.right(), xs), r.y + best(r.y, r.bottom(), ys), r.w, r.h)
}

/// The topmost window under a point (windows come topmost first).
pub fn window_at(wins: &[R], x: f64, y: f64) -> Option<R> {
    wins.iter().find(|w| w.contains(x, y)).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mon(name: &str, x: f64, y: f64, pw: u32, ph: u32, scale: f64) -> Monitor {
        Monitor { name: name.into(), rect: R::new(x, y, pw as f64 / scale, ph as f64 / scale), pw, ph }
    }

    /// A picture whose every pixel says which monitor and pixel it is.
    fn pattern(id: u8, w: u32, h: u32) -> RgbaImage {
        RgbaImage::from_fn(w, h, |x, y| Rgba([(x % 256) as u8, (y % 256) as u8, id, ((x / 256 + y / 256 * 16) % 255) as u8]))
    }

    #[test]
    fn fractional_scale_crops_land_on_whole_pixels() {
        // 2560x1600 at 1.25 is 2048x1280 logical, left of the main monitor.
        let m = mon("DP-2", -2048.0, 0.0, 2560, 1600, 1.25);
        assert_eq!((m.rect.w, m.rect.h), (2048.0, 1280.0));
        assert_eq!(m.pixel(-2048.0, 0.0), (0, 0));
        assert_eq!(m.pixel(-0.01, 1279.99), (2559, 1599));
        // A region from logical -2000.4 snaps to a pixel edge before cropping.
        let x = m.snap_x(-2000.4);
        assert!(((x - m.rect.x) * 1.25 - ((x - m.rect.x) * 1.25).round()).abs() < 1e-9);
        let r = R::new(m.snap_x(-2000.4), m.snap_y(10.3), 100.0, 80.0);
        let (px, py, pw, ph) = m.pixels(&r);
        assert_eq!((px, py, pw, ph), (59, 13, 125, 100));
        // Two halves of a region together make the whole, with no pixel lost or doubled.
        let left = R::new(r.x, r.y, 33.3, r.h);
        let right = R::new(r.x + 33.3, r.y, r.w - 33.3, r.h);
        assert_eq!(m.pixels(&left).2 + m.pixels(&right).2, pw);
    }

    #[test]
    fn whole_monitor_is_an_exact_copy() {
        let m = mon("eDP-1", -1280.0, -720.0, 2560, 1440, 2.0);
        let img = pattern(1, 2560, 1440);
        let out = compose(&m.rect, std::slice::from_ref(&m), &[&img]);
        assert_eq!(out.dimensions(), (2560, 1440));
        assert!(out == img, "every pixel unchanged");
        // One logical pixel in from the corner is two real ones at scale 2.
        let r = R::new(-1279.0, -719.0, 10.0, 10.0);
        let out = compose(&r, std::slice::from_ref(&m), &[&img]);
        assert_eq!(out.dimensions(), (20, 20));
        assert_eq!(out.get_pixel(0, 0), img.get_pixel(2, 2));
        assert_eq!(out.get_pixel(19, 19), img.get_pixel(21, 21));
    }

    #[test]
    fn mixed_scales_with_negative_offsets() {
        // A 1.5-scaled laptop left of and above a scale-1 monitor at the origin.
        let a = mon("eDP-1", -1920.0, -200.0, 2880, 1800, 1.5);
        let b = mon("DP-1", 0.0, 0.0, 2560, 1440, 1.0);
        let (ia, ib) = (pattern(1, 2880, 1800), pattern(2, 2560, 1440));
        let mons = [a.clone(), b.clone()];
        let all = desktop(&mons);
        assert_eq!(all, R::new(-1920.0, -200.0, 4480.0, 1640.0));
        let out = compose(&all, &mons, &[&ia, &ib]);
        // The sharpest monitor (1.5) decides the size.
        assert_eq!(out.dimensions(), (6720, 2460));
        // The laptop's pixels come out exactly as captured.
        for (x, y) in [(0, 0), (2879, 1799), (1234, 567)] {
            assert_eq!(out.get_pixel(x, y), ia.get_pixel(x, y), "laptop pixel {x},{y}");
        }
        // The other monitor's pixels are repeated, never mixed: each output pixel is one input pixel.
        let ox = 2880 + 300; // logical 200 into DP-1
        let oy = 300 + 150; // logical 100 into DP-1
        let p = out.get_pixel(ox, oy);
        assert_eq!(p[2], 2);
        assert_eq!(p, ib.get_pixel(200, 100));
        // Above DP-1 (y < 0) there's no monitor: transparent.
        assert_eq!(out.get_pixel(2880 + 10, 10)[3], 0);
        // A region across the seam keeps both sides sharp.
        let seam = R::new(-10.0, 0.0, 20.0, 10.0);
        let o = compose(&seam, &mons, &[&ia, &ib]);
        assert_eq!(o.dimensions(), (30, 15));
        assert_eq!(o.get_pixel(0, 0)[2], 1);
        assert_eq!(o.get_pixel(29, 0)[2], 2);
    }

    #[test]
    fn region_inside_a_scale_1_monitor_is_its_pixels() {
        let b = mon("DP-1", 0.0, 0.0, 3440, 1440, 1.0);
        let e = mon("eDP-1", 760.0, 1440.0, 1920, 1200, 1.0);
        let ib = pattern(1, 3440, 1440);
        let ie = pattern(2, 1920, 1200);
        let r = R::new(800.0, 1500.0, 7.0, 3.0);
        let out = compose(&r, &[b, e], &[&ib, &ie]);
        assert_eq!(out.dimensions(), (7, 3));
        assert_eq!(out.get_pixel(0, 0), ie.get_pixel(40, 60));
        assert_eq!(out.get_pixel(6, 2), ie.get_pixel(46, 62));
    }

    #[test]
    fn snapping_to_window_edges() {
        let wins = [R::new(100.0, 100.0, 400.0, 300.0), R::new(-500.0, 0.0, 200.0, 200.0)];
        let mons = [mon("A", -1000.0, 0.0, 1000, 800, 1.0)];
        let (xs, ys) = edges(&wins, &mons);
        assert_eq!(snap(104.0, &xs, 8.0), 100.0);
        assert_eq!(snap(496.0, &xs, 8.0), 500.0);
        assert_eq!(snap(-304.0, &xs, 8.0), -300.0);
        assert_eq!(snap(120.0, &xs, 8.0), 120.0, "too far: unchanged");
        assert_eq!(snap(-996.0, &xs, 8.0), -1000.0, "monitor edges too");
        assert_eq!(snap(395.0, &ys, 8.0), 400.0);
        // Moving keeps the size and snaps the closer side.
        let m = snap_move(R::new(97.0, 50.0, 50.0, 50.0), &xs, &ys, 8.0);
        assert_eq!(m, R::new(100.0, 50.0, 50.0, 50.0));
        let m = snap_move(R::new(445.0, 50.0, 51.0, 50.0), &xs, &ys, 8.0);
        assert_eq!(m.right(), 500.0);
        assert_eq!(window_at(&wins, 150.0, 150.0), Some(wins[0]));
        assert_eq!(window_at(&wins, 0.0, 500.0), None);
    }
}
