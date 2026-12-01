//! Straight to the compositor: monitors through xdg-output, their pixels
//! through wlr-screencopy, and the frozen full-screen overlay for picking a
//! region through wlr-layer-shell, drawn in software into shared memory, so
//! no other program and no GPU start-up stand between the key and the overlay.

use crate::geom::{self, Monitor, R};
use image::RgbaImage;
use std::os::fd::{AsFd, OwnedFd};
use std::time::Instant;
use wayland_client::protocol::{
    wl_buffer::{self, WlBuffer},
    wl_callback::{self, WlCallback},
    wl_compositor::WlCompositor,
    wl_keyboard::{self, WlKeyboard},
    wl_output::{self, WlOutput},
    wl_pointer::{self, WlPointer},
    wl_registry::{self, WlRegistry},
    wl_seat::{self, WlSeat},
    wl_shm::{Format, WlShm},
    wl_shm_pool::WlShmPool,
    wl_surface::WlSurface,
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::wp::cursor_shape::v1::client::{
    wp_cursor_shape_device_v1::{Shape, WpCursorShapeDeviceV1},
    wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
};
use wayland_protocols::wp::viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter};
use wayland_protocols::xdg::xdg_output::zv1::client::{
    zxdg_output_manager_v1::ZxdgOutputManagerV1,
    zxdg_output_v1::{self, ZxdgOutputV1},
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::{Layer, ZwlrLayerShellV1},
    zwlr_layer_surface_v1::{self, Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1},
};
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
    zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
};

/// Shared memory the compositor writes into or reads from.
struct Mem {
    ptr: *mut u8,
    len: usize,
    fd: OwnedFd,
}

impl Mem {
    fn new(len: usize) -> Result<Self, String> {
        let fd = rustix::fs::memfd_create("oxishot", rustix::fs::MemfdFlags::CLOEXEC).map_err(|e| e.to_string())?;
        rustix::fs::ftruncate(&fd, len as u64).map_err(|e| e.to_string())?;
        // Safety: a fresh mapping of a file we own, unmapped only on drop.
        let ptr = unsafe { rustix::mm::mmap(std::ptr::null_mut(), len, rustix::mm::ProtFlags::READ | rustix::mm::ProtFlags::WRITE, rustix::mm::MapFlags::SHARED, &fd, 0) }.map_err(|e| e.to_string())?;
        Ok(Self { ptr: ptr.cast(), len, fd })
    }
    fn bytes(&self) -> &[u8] {
        // Safety: the mapping lives as long as self.
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }
    fn words(&mut self) -> &mut [u32] {
        // Safety: page-aligned mapping, so u32-aligned.
        unsafe { std::slice::from_raw_parts_mut(self.ptr.cast(), self.len / 4) }
    }
}

impl Drop for Mem {
    fn drop(&mut self) {
        // Safety: mapped in new with this length.
        unsafe { rustix::mm::munmap(self.ptr.cast(), self.len).ok() };
    }
}

struct Buf {
    wl: WlBuffer,
    mem: Mem,
    busy: bool,
}

fn buffer(shm: &WlShm, qh: &QueueHandle<State>, w: u32, h: u32, stride: u32, fmt: Format, tag: Tag) -> Result<Buf, String> {
    let len = (stride * h) as usize;
    let mem = Mem::new(len.max(4))?;
    let pool: WlShmPool = shm.create_pool(mem.fd.as_fd(), len as i32, qh, ());
    let wl = pool.create_buffer(0, w as i32, h as i32, stride as i32, fmt, qh, tag);
    pool.destroy();
    Ok(Buf { wl, mem, busy: false })
}

#[derive(Clone, Copy)]
enum Tag {
    Capture,
    Overlay(usize, usize),
}

#[derive(Default)]
struct Frame {
    fmt: Option<(Format, u32, u32, u32)>,
    buf: Option<Buf>,
    y_invert: bool,
    ready: bool,
    failed: bool,
}

pub struct Out {
    wl: WlOutput,
    pub name: String,
    pos: (i32, i32),
    size: (i32, i32),
    transform: u32,
    frame: Frame,
}

/// How the pointer is changing the selection.
#[derive(Clone, Copy, PartialEq)]
enum Drag {
    None,
    New { start: (f64, f64), moved: bool },
    Move { grab: (f64, f64) },
    Resize { orig: R, start: (f64, f64), l: bool, t: bool, r: bool, b: bool },
}

struct Surf {
    surface: WlSurface,
    layer: ZwlrLayerSurfaceV1,
    viewport: Option<WpViewport>,
    mon: usize,
    size: Option<(u32, u32)>,
    bufs: Vec<Buf>,
    waiting: bool,
    dirty: bool,
}

/// The overlay's colours, as 0xRRGGBB.
#[derive(Clone, Copy)]
pub struct Look {
    pub accent: u32,
    pub panel: u32,
    pub text: u32,
}

struct Overlay {
    surfs: Vec<Surf>,
    mons: Vec<Monitor>,
    bright: Vec<Vec<u32>>,
    dim: Vec<Vec<u32>>,
    wins: Vec<R>,
    edges: (Vec<f64>, Vec<f64>),
    pos: Option<(f64, f64)>,
    sel: Option<R>,
    drag: Drag,
    last_press: Option<(Instant, (f64, f64))>,
    shift: bool,
    ctrl: bool,
    done: Option<Option<R>>,
    look: Look,
    first_frame: bool,
    /// The surface the pointer is on.
    on: Option<WlSurface>,
}

pub struct State {
    shm: Option<WlShm>,
    screencopy: Option<ZwlrScreencopyManagerV1>,
    xdg: Option<ZxdgOutputManagerV1>,
    compositor: Option<WlCompositor>,
    layer_shell: Option<ZwlrLayerShellV1>,
    viewporter: Option<WpViewporter>,
    cursor_shape: Option<WpCursorShapeManagerV1>,
    seat: Option<WlSeat>,
    pointer: Option<WlPointer>,
    keyboard: Option<WlKeyboard>,
    shape_device: Option<WpCursorShapeDeviceV1>,
    pub outs: Vec<Out>,
    ov: Option<Overlay>,
    err: Option<String>,
}

pub struct Wl {
    conn: Connection,
    queue: EventQueue<State>,
    pub st: State,
}

impl Wl {
    pub fn connect() -> Result<Self, String> {
        let conn = Connection::connect_to_env().map_err(|e| format!("no Wayland display: {e}"))?;
        let mut queue = conn.new_event_queue();
        let qh = queue.handle();
        conn.display().get_registry(&qh, ());
        let mut st = State { shm: None, screencopy: None, xdg: None, compositor: None, layer_shell: None, viewporter: None, cursor_shape: None, seat: None, pointer: None, keyboard: None, shape_device: None, outs: vec![], ov: None, err: None };
        queue.roundtrip(&mut st).map_err(|e| e.to_string())?;
        let xdg = st.xdg.clone().ok_or("the compositor has no xdg-output")?;
        for (i, o) in st.outs.iter().enumerate() {
            xdg.get_xdg_output(&o.wl, &qh, i);
        }
        queue.roundtrip(&mut st).map_err(|e| e.to_string())?;
        if st.screencopy.is_none() {
            return Err("the compositor doesn't offer wlr-screencopy".into());
        }
        Ok(Self { conn, queue, st })
    }

    /// Captures the given outputs (indexes into `st.outs`) at once.
    pub fn capture(&mut self, cursor: bool, which: &[usize]) -> Result<Vec<(Monitor, RgbaImage)>, String> {
        let qh = self.queue.handle();
        let mgr = self.st.screencopy.clone().ok_or("no screencopy")?;
        for &i in which {
            self.st.outs[i].frame = Frame::default();
            mgr.capture_output(cursor as i32, &self.st.outs[i].wl, &qh, i);
        }
        while which.iter().any(|&i| !self.st.outs[i].frame.ready && !self.st.outs[i].frame.failed) && self.st.err.is_none() {
            self.queue.blocking_dispatch(&mut self.st).map_err(|e| e.to_string())?;
        }
        if let Some(e) = self.st.err.take() {
            return Err(e);
        }
        let mut jobs = vec![];
        for &i in which {
            let o = &mut self.st.outs[i];
            if o.frame.failed {
                return Err(format!("the compositor couldn't copy {}", o.name));
            }
            let (fmt, w, h, stride) = o.frame.fmt.ok_or("no buffer")?;
            let buf = o.frame.buf.take().ok_or("no buffer")?;
            jobs.push((o.name.clone(), o.pos, o.size, fmt, w, h, stride, buf, o.frame.y_invert, o.transform));
        }
        // Every monitor's pixels are turned upright at the same time.
        let shots: Result<Vec<(Monitor, RgbaImage)>, String> = std::thread::scope(|sc| {
            let hs: Vec<_> = jobs
                .iter()
                .map(|(name, pos, size, fmt, w, h, stride, buf, inv, tr)| {
                    let bytes = buf.mem.bytes();
                    sc.spawn(move || {
                        let img = to_rgba(*fmt, *w, *h, *stride, bytes, *inv, *tr)?;
                        let mon = Monitor { name: name.clone(), rect: R::new(pos.0 as f64, pos.1 as f64, size.0 as f64, size.1 as f64), pw: img.width(), ph: img.height() };
                        Ok((mon, img))
                    })
                })
                .collect();
            hs.into_iter().map(|h| h.join().unwrap_or(Err("conversion failed".into()))).collect()
        });
        for j in jobs {
            j.7.wl.destroy();
        }
        let shots = shots?;
        Ok(shots)
    }

    /// Shows the frozen pictures full screen on their monitors and lets the
    /// person pick a region. None when they cancel.
    pub fn select(&mut self, shots: &[(Monitor, RgbaImage)], wins: Vec<R>, look: Look, t0: Instant) -> Result<Option<R>, String> {
        let qh = self.queue.handle();
        let comp = self.st.compositor.clone().ok_or("no compositor")?;
        let shell = self.st.layer_shell.clone().ok_or("the compositor has no layer-shell")?;
        let mons: Vec<Monitor> = shots.iter().map(|s| s.0.clone()).collect();
        let mut surfs = vec![];
        for (k, m) in mons.iter().enumerate() {
            let Some(o) = self.st.outs.iter().find(|o| o.name == m.name) else { continue };
            let surface = comp.create_surface(&qh, ());
            let layer = shell.get_layer_surface(&surface, Some(&o.wl), Layer::Overlay, "oxishot".into(), &qh, k);
            layer.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
            layer.set_exclusive_zone(-1);
            layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
            let viewport = self.st.viewporter.as_ref().map(|v| v.get_viewport(&surface, &qh, ()));
            surface.commit();
            surfs.push(Surf { surface, layer, viewport, mon: k, size: None, bufs: vec![], waiting: false, dirty: true });
        }
        self.conn.flush().ok();
        // While the compositor sets the surfaces up, the pictures become overlay pixels, all monitors at once.
        let (bright, dim): (Vec<Vec<u32>>, Vec<Vec<u32>>) = std::thread::scope(|sc| {
            let hs: Vec<_> = shots
                .iter()
                .map(|s| {
                    sc.spawn(move || {
                        let n = (s.1.width() * s.1.height()) as usize;
                        let (mut b, mut d) = (Vec::with_capacity(n), Vec::with_capacity(n));
                        for p in s.1.as_raw().chunks_exact(4) {
                            let (r, g, bl) = (p[0] as u32, p[1] as u32, p[2] as u32);
                            b.push(r << 16 | g << 8 | bl);
                            d.push((r * 120 >> 8) << 16 | (g * 120 >> 8) << 8 | (bl * 120 >> 8));
                        }
                        (b, d)
                    })
                })
                .collect();
            hs.into_iter().map(|h| h.join().unwrap_or_default()).unzip()
        });
        let edges = geom::edges(&wins, &mons);
        self.st.ov = Some(Overlay { surfs, mons, bright, dim, wins, edges, pos: None, sel: None, drag: Drag::None, last_press: None, shift: false, ctrl: false, done: None, look, first_frame: true, on: None });
        let result = loop {
            if let Some(d) = self.st.ov.as_ref().and_then(|o| o.done) {
                break Ok(d);
            }
            if let Err(e) = self.draw(&qh, t0) {
                break Err(e);
            }
            self.conn.flush().ok();
            if let Err(e) = self.queue.blocking_dispatch(&mut self.st) {
                break Err(e.to_string());
            }
        };
        if let Some(ov) = self.st.ov.take() {
            for s in ov.surfs {
                s.layer.destroy();
                if let Some(v) = s.viewport {
                    v.destroy();
                }
                s.surface.destroy();
                for b in s.bufs {
                    b.wl.destroy();
                }
            }
        }
        self.queue.roundtrip(&mut self.st).ok();
        result
    }

    fn draw(&mut self, qh: &QueueHandle<State>, t0: Instant) -> Result<(), String> {
        let shm = self.st.shm.clone().ok_or("no shm")?;
        let Some(ov) = self.st.ov.as_mut() else { return Ok(()) };
        let mut drew = false;
        for si in 0..ov.surfs.len() {
            let s = &ov.surfs[si];
            let Some((lw, lh)) = s.size else { continue };
            if !s.dirty || s.waiting {
                continue;
            }
            let m = &ov.mons[s.mon];
            let (pw, ph) = (m.pw, m.ph);
            let (free, nbufs, mon) = (s.bufs.iter().position(|b| !b.busy), s.bufs.len(), s.mon);
            let free = match free {
                Some(i) => i,
                None if nbufs < 2 => {
                    let b = buffer(&shm, qh, pw, ph, pw * 4, Format::Xrgb8888, Tag::Overlay(si, nbufs))?;
                    ov.surfs[si].bufs.push(b);
                    ov.surfs[si].bufs.len() - 1
                }
                None => continue,
            };
            let mut bufs = std::mem::take(&mut ov.surfs[si].bufs);
            paint(ov, mon, bufs[free].mem.words());
            let s = &mut ov.surfs[si];
            s.bufs = bufs;
            s.bufs[free].busy = true;
            s.surface.attach(Some(&s.bufs[free].wl), 0, 0);
            if let Some(v) = &s.viewport {
                v.set_destination(lw as i32, lh as i32);
            } else {
                s.surface.set_buffer_scale((pw as f64 / lw as f64).round().max(1.0) as i32);
            }
            s.surface.damage_buffer(0, 0, pw as i32, ph as i32);
            s.surface.frame(qh, si);
            s.surface.commit();
            s.waiting = true;
            s.dirty = false;
            drew = true;
        }
        if drew && ov.first_frame && ov.surfs.iter().all(|s| !s.dirty && s.size.is_some()) {
            ov.first_frame = false;
            if std::env::var_os("OXISHOT_TIMING").is_some() {
                eprintln!("oxishot: overlay shown {:.1} ms after start", t0.elapsed().as_secs_f64() * 1000.0);
            }
            if std::env::var_os("OXISHOT_CANCEL_AFTER_FIRST_FRAME").is_some() {
                self.conn.flush().ok();
                ov.done = Some(None);
            }
        }
        Ok(())
    }
}

/// Turns what the compositor copied into upright RGBA pixels.
pub fn to_rgba(fmt: Format, w: u32, h: u32, stride: u32, data: &[u8], y_invert: bool, transform: u32) -> Result<RgbaImage, String> {
    let ten = |v: u32| ((v * 255 + 511) / 1023) as u8;
    let px = |row: &[u8], x: usize| -> [u8; 4] {
        let word = |i: usize| u32::from_le_bytes([row[i], row[i + 1], row[i + 2], row[i + 3]]);
        match fmt {
            Format::Argb8888 | Format::Xrgb8888 => [row[x * 4 + 2], row[x * 4 + 1], row[x * 4], 255],
            Format::Abgr8888 | Format::Xbgr8888 => [row[x * 4], row[x * 4 + 1], row[x * 4 + 2], 255],
            Format::Rgb888 => [row[x * 3 + 2], row[x * 3 + 1], row[x * 3], 255],
            Format::Bgr888 => [row[x * 3], row[x * 3 + 1], row[x * 3 + 2], 255],
            Format::Xrgb2101010 | Format::Argb2101010 => {
                let v = word(x * 4);
                [ten(v >> 20 & 0x3ff), ten(v >> 10 & 0x3ff), ten(v & 0x3ff), 255]
            }
            _ => {
                let v = word(x * 4);
                [ten(v & 0x3ff), ten(v >> 10 & 0x3ff), ten(v >> 20 & 0x3ff), 255]
            }
        }
    };
    if !matches!(fmt, Format::Argb8888 | Format::Xrgb8888 | Format::Abgr8888 | Format::Xbgr8888 | Format::Rgb888 | Format::Bgr888 | Format::Xrgb2101010 | Format::Argb2101010 | Format::Xbgr2101010 | Format::Abgr2101010) {
        return Err(format!("unsupported pixel format {fmt:?}"));
    }
    if data.len() < (stride * h) as usize {
        return Err("short buffer".into());
    }
    let mut out = vec![0u8; (w * h * 4) as usize];
    for (y, dst) in out.chunks_exact_mut((w * 4) as usize).enumerate() {
        let y = y as u32;
        let sy = if y_invert { h - 1 - y } else { y };
        let row = &data[(sy * stride) as usize..];
        if matches!(fmt, Format::Argb8888 | Format::Xrgb8888) {
            for (d, s) in dst.chunks_exact_mut(4).zip(row.chunks_exact(4)) {
                d.copy_from_slice(&[s[2], s[1], s[0], 255]);
            }
        } else {
            for (x, d) in dst.chunks_exact_mut(4).enumerate() {
                d.copy_from_slice(&px(row, x));
            }
        }
    }
    let raw = RgbaImage::from_raw(w, h, out).ok_or("bad size")?;
    Ok(match transform {
        0 => raw,
        1 => image::imageops::rotate90(&raw),
        2 => image::imageops::rotate180(&raw),
        3 => image::imageops::rotate270(&raw),
        4 => image::imageops::flip_horizontal(&raw),
        5 => image::imageops::rotate90(&image::imageops::flip_horizontal(&raw)),
        6 => image::imageops::flip_vertical(&raw),
        _ => image::imageops::rotate270(&image::imageops::flip_horizontal(&raw)),
    })
}

// ---- drawing the overlay --------------------------------------------------

struct Cv<'a> {
    px: &'a mut [u32],
    w: i32,
    h: i32,
}

fn blend(d: u32, c: u32, a: f32) -> u32 {
    let ch = |s: u32| -> u32 {
        let (x, y) = ((d >> s & 255) as f32, (c >> s & 255) as f32);
        ((x + (y - x) * a).round() as u32) << s
    };
    ch(16) | ch(8) | ch(0)
}

impl Cv<'_> {
    fn fill(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, c: u32, a: f32) {
        for y in y0.max(0)..y1.min(self.h) {
            for x in x0.max(0)..x1.min(self.w) {
                let i = (y * self.w + x) as usize;
                self.px[i] = if a >= 1.0 { c } else { blend(self.px[i], c, a) };
            }
        }
    }
    /// An outline drawn just outside the rectangle, so every selected pixel stays visible.
    fn frame(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, t: i32, c: u32) {
        self.fill(x0 - t, y0 - t, x1 + t, y0, c, 1.0);
        self.fill(x0 - t, y1, x1 + t, y1 + t, c, 1.0);
        self.fill(x0 - t, y0, x0, y1, c, 1.0);
        self.fill(x1, y0, x1 + t, y1, c, 1.0);
    }
    fn text(&mut self, x: f32, y: f32, size: f32, c: u32, s: &str) {
        let (w, h) = (self.w, self.h);
        crate::font::draw(crate::font::ui(), size, s, x, y, |px, py, cov| {
            if px >= 0 && py >= 0 && px < w && py < h {
                let i = (py * w + px) as usize;
                self.px[i] = blend(self.px[i], c, cov.min(1.0));
            }
        });
    }
    /// A label in a rounded-off box, placed with its top-left at (x, y).
    fn label(&mut self, x: f32, y: f32, size: f32, look: Look, s: &str) -> (f32, f32) {
        let (tw, th) = crate::font::measure(crate::font::ui(), size, s);
        let pad = size * 0.4;
        let (bw, bh) = (tw + pad * 2.0, th + pad);
        let x = x.clamp(0.0, (self.w as f32 - bw).max(0.0));
        let y = y.clamp(0.0, (self.h as f32 - bh).max(0.0));
        self.fill(x as i32, y as i32, (x + bw) as i32, (y + bh) as i32, look.panel, 0.88);
        self.text(x + pad, y + pad / 2.0, size, look.text, s);
        (bw, bh)
    }
}

fn paint(ov: &Overlay, mi: usize, out: &mut [u32]) {
    let m = &ov.mons[mi];
    let (w, h) = (m.pw as i32, m.ph as i32);
    let n = (w * h) as usize;
    out[..n].copy_from_slice(&ov.dim[mi][..n]);
    let ui = m.sx().max(1.0) as f32;
    let mut cv = Cv { px: out, w, h };
    let look = ov.look;
    let bright = &ov.bright[mi];
    let show = |cv: &mut Cv, r: &R| -> Option<(i32, i32, i32, i32)> {
        let part = r.intersect(&m.rect)?;
        let (x, y, pw, ph) = m.pixels(&part);
        for yy in y..y + ph {
            let s = (yy * m.pw + x) as usize;
            cv.px[s..s + pw as usize].copy_from_slice(&bright[s..s + pw as usize]);
        }
        let (x0, y0) = (((r.x - m.rect.x) * m.sx()).round() as i32, ((r.y - m.rect.y) * m.sy()).round() as i32);
        let (x1, y1) = (((r.right() - m.rect.x) * m.sx()).round() as i32, ((r.bottom() - m.rect.y) * m.sy()).round() as i32);
        Some((x0, y0, x1, y1))
    };
    let t = (2.0 * ui).round() as i32;
    let hover_win = match (ov.sel, ov.drag, ov.pos) {
        (None, Drag::None, Some(p)) => geom::window_at(&ov.wins, p.0, p.1),
        _ => None,
    };
    if let Some(r) = hover_win {
        if let Some((x0, y0, x1, y1)) = show(&mut cv, &r) {
            cv.frame(x0, y0, x1, y1, t, look.accent);
        }
    }
    if let Some(r) = ov.sel {
        if let Some((x0, y0, x1, y1)) = show(&mut cv, &r) {
            cv.frame(x0, y0, x1, y1, t, look.accent);
            if ov.drag == Drag::None {
                let hs = (8.0 * ui) as i32;
                for (hx, hy) in [(x0, y0), ((x0 + x1) / 2, y0), (x1, y0), (x1, (y0 + y1) / 2), (x1, y1), ((x0 + x1) / 2, y1), (x0, y1), (x0, (y0 + y1) / 2)] {
                    cv.fill(hx - hs / 2 - t, hy - hs / 2 - t, hx + hs / 2 + t, hy + hs / 2 + t, look.panel, 1.0);
                    cv.fill(hx - hs / 2, hy - hs / 2, hx + hs / 2, hy + hs / 2, look.accent, 1.0);
                }
            }
        }
        // The size label goes under the selection on the monitor holding its bottom-left corner.
        if m.rect.contains(r.x + 0.01, r.bottom() - 0.01) {
            let (ow, oh) = geom::output_size(&r, &ov.mons);
            let lx = ((r.x - m.rect.x) * m.sx()) as f32;
            let ly = ((r.bottom() - m.rect.y) * m.sy()) as f32 + 6.0 * ui;
            let size = 15.0 * ui;
            let ly = if ly + size * 1.6 > h as f32 { ((r.y - m.rect.y) * m.sy()) as f32 - size * 1.8 } else { ly };
            cv.label(lx, ly, size, look, &format!("{ow} × {oh}"));
        }
    }
    let Some(p) = ov.pos.filter(|p| m.rect.contains(p.0, p.1)) else {
        return;
    };
    let (cx, cy) = m.pixel(p.0, p.1);
    let (cx, cy) = (cx as i32, cy as i32);
    // Crosshair across the monitor.
    if !matches!(ov.drag, Drag::Move { .. }) {
        cv.fill(0, cy, w, cy + 1, 0xffffff, 0.35);
        cv.fill(cx, 0, cx + 1, h, 0xffffff, 0.35);
    }
    // Hints at the top.
    let hint = if ov.sel.is_some() { "Enter or double-click: capture   drag: move / resize   arrows: nudge   Esc: cancel" } else { "Drag: capture a region   click: capture a window   Shift: adjust first   Ctrl: no snapping   Esc: cancel" };
    cv.label((w as f32 - crate::font::measure(crate::font::ui(), 13.0 * ui, hint).0) / 2.0 - 8.0 * ui, 14.0 * ui, 13.0 * ui, look, hint);
    // Magnifier: the pixels around the pointer, big, with the one under it outlined.
    let cells = 15;
    let cell = (8.0 * ui).round() as i32;
    let side = cells * cell;
    let off = (28.0 * ui) as i32;
    let mx = if cx + off + side + 4 < w { cx + off } else { cx - off - side };
    let room = (40.0 * ui) as i32;
    let my = if cy + off + side + room < h { cy + off } else { cy - off - side - (30.0 * ui) as i32 };
    cv.fill(mx - t, my - t, mx + side + t, my + side + t, look.accent, 1.0);
    let half = cells / 2;
    for j in 0..cells {
        for i in 0..cells {
            let (sx, sy) = (cx + i - half, cy + j - half);
            let c = if sx >= 0 && sy >= 0 && sx < w && sy < h { bright[(sy * w + sx) as usize] } else { 0 };
            cv.fill(mx + i * cell, my + j * cell, mx + (i + 1) * cell, my + (j + 1) * cell, c, 1.0);
        }
    }
    for k in 1..cells {
        cv.fill(mx + k * cell, my, mx + k * cell + 1, my + side, 0x000000, 0.12);
        cv.fill(mx, my + k * cell, mx + side, my + k * cell + 1, 0x000000, 0.12);
    }
    let (ix, iy) = (mx + half * cell, my + half * cell);
    cv.frame(ix, iy, ix + cell, iy + cell, 1, 0x000000);
    cv.frame(ix - 1, iy - 1, ix + cell + 1, iy + cell + 1, 1, 0xffffff);
    let c = if cx >= 0 && cy >= 0 && cx < w && cy < h { bright[(cy * w + cx) as usize] } else { 0 };
    cv.label(mx as f32, (my + side + t) as f32 + 4.0 * ui, 12.0 * ui, look, &format!("{cx}, {cy}  #{c:06X}"));
}

// ---- input -------------------------------------------------------------------

const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;

impl Overlay {
    fn mon_at(&self, p: (f64, f64)) -> Option<&Monitor> {
        geom::monitor_at(&self.mons, p.0, p.1).map(|i| &self.mons[i])
    }
    /// A point snapped to window and monitor edges (unless Ctrl is held), then to whole pixels.
    fn snapped(&self, p: (f64, f64)) -> (f64, f64) {
        let tol = 10.0;
        let (mut x, mut y) = p;
        if !self.ctrl {
            x = geom::snap(x, &self.edges.0, tol);
            y = geom::snap(y, &self.edges.1, tol);
        }
        match self.mon_at(p) {
            Some(m) => (m.snap_x(x), m.snap_y(y)),
            None => (x.round(), y.round()),
        }
    }
    fn dirty(&mut self) {
        for s in &mut self.surfs {
            s.dirty = true;
        }
    }
    fn press(&mut self) {
        let Some(p) = self.pos else { return };
        let now = Instant::now();
        let double = self.last_press.is_some_and(|(t, q)| now.duration_since(t).as_millis() < 400 && (q.0 - p.0).abs() < 4.0 && (q.1 - p.1).abs() < 4.0);
        self.last_press = Some((now, p));
        if let Some(r) = self.sel {
            if double && r.contains(p.0, p.1) {
                self.done = Some(Some(r));
                return;
            }
            let tol = 8.0;
            let near = |v: f64, e: f64| (v - e).abs() <= tol;
            let inside_x = p.0 >= r.x - tol && p.0 <= r.right() + tol;
            let inside_y = p.1 >= r.y - tol && p.1 <= r.bottom() + tol;
            let (l, rr) = (inside_y && near(p.0, r.x), inside_y && near(p.0, r.right()));
            let (t, b) = (inside_x && near(p.1, r.y), inside_x && near(p.1, r.bottom()));
            if l || rr || t || b {
                self.drag = Drag::Resize { orig: r, start: p, l, t, r: rr && !l, b: b && !t };
                return;
            }
            if r.contains(p.0, p.1) {
                self.drag = Drag::Move { grab: (p.0 - r.x, p.1 - r.y) };
                return;
            }
        }
        self.sel = None;
        self.drag = Drag::New { start: self.snapped(p), moved: false };
    }
    fn motion(&mut self) {
        let Some(p) = self.pos else { return };
        match self.drag {
            Drag::None => {}
            Drag::New { start, moved } => {
                let moved = moved || (p.0 - start.0).abs() > 3.0 || (p.1 - start.1).abs() > 3.0;
                self.drag = Drag::New { start, moved };
                if moved {
                    let q = self.snapped(p);
                    self.sel = Some(R::from_points(start, q)).filter(|r| r.w > 0.0 && r.h > 0.0);
                }
            }
            Drag::Move { grab } => {
                let Some(r) = self.sel else { return };
                let moved = R::new(p.0 - grab.0, p.1 - grab.1, r.w, r.h);
                let moved = if self.ctrl { moved } else { geom::snap_move(moved, &self.edges.0, &self.edges.1, 10.0) };
                let (x, y) = self.snapped_grid((moved.x, moved.y));
                self.sel = Some(R::new(x, y, r.w, r.h));
            }
            Drag::Resize { orig, start, l, t, r, b } => {
                let (dx, dy) = (p.0 - start.0, p.1 - start.1);
                let (mut x0, mut y0, mut x1, mut y1) = (orig.x, orig.y, orig.right(), orig.bottom());
                if l {
                    x0 = self.snapped((x0 + dx, p.1)).0;
                }
                if r {
                    x1 = self.snapped((x1 + dx, p.1)).0;
                }
                if t {
                    y0 = self.snapped((p.0, y0 + dy)).1;
                }
                if b {
                    y1 = self.snapped((p.0, y1 + dy)).1;
                }
                self.sel = Some(R::from_points((x0, y0), (x1, y1))).filter(|r| r.w > 0.0 && r.h > 0.0).or(self.sel);
            }
        }
    }
    fn snapped_grid(&self, p: (f64, f64)) -> (f64, f64) {
        match self.mon_at(p) {
            Some(m) => (m.snap_x(p.0), m.snap_y(p.1)),
            None => (p.0.round(), p.1.round()),
        }
    }
    fn release(&mut self) {
        let fresh = matches!(self.drag, Drag::New { .. });
        if let (Drag::New { moved: false, .. }, Some(p)) = (self.drag, self.pos) {
            // A click picks the window under it, or the whole monitor.
            self.sel = geom::window_at(&self.wins, p.0, p.1).or_else(|| self.mon_at(p).map(|m| m.rect)).and_then(|w| {
                let d = geom::desktop(&self.mons);
                w.intersect(&d)
            });
        }
        self.drag = Drag::None;
        // Letting go of a new selection captures it at once; with Shift held it
        // stays, to be moved or resized and then taken with Enter.
        if fresh && !self.shift {
            if let Some(r) = self.sel {
                self.done = Some(Some(r));
            }
        }
    }
    fn key(&mut self, key: u32) {
        let step = |o: &Overlay, r: &R| o.mon_at((r.x, r.y)).map(|m| 1.0 / m.sx()).unwrap_or(1.0);
        match key {
            1 => self.done = Some(None),
            28 | 96 | 57 => {
                if let Some(r) = self.sel {
                    self.done = Some(Some(r));
                }
            }
            103 | 105 | 106 | 108 => {
                let Some(mut r) = self.sel else { return };
                let s = step(self, &r);
                let (dx, dy) = match key {
                    103 => (0.0, -s),
                    108 => (0.0, s),
                    105 => (-s, 0.0),
                    _ => (s, 0.0),
                };
                if self.shift {
                    r.w = (r.w + dx).max(s);
                    r.h = (r.h + dy).max(s);
                } else {
                    r.x += dx;
                    r.y += dy;
                }
                self.sel = Some(r);
            }
            _ => {}
        }
    }
}

// ---- protocol plumbing --------------------------------------------------------

impl Dispatch<WlRegistry, ()> for State {
    fn event(st: &mut Self, reg: &WlRegistry, event: wl_registry::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        let wl_registry::Event::Global { name, interface, version } = event else { return };
        match interface.as_str() {
            "wl_shm" => st.shm = Some(reg.bind(name, 1, qh, ())),
            "wl_compositor" => st.compositor = Some(reg.bind(name, version.min(4), qh, ())),
            "zwlr_screencopy_manager_v1" => st.screencopy = Some(reg.bind(name, version.min(3), qh, ())),
            "zxdg_output_manager_v1" => st.xdg = Some(reg.bind(name, version.min(3), qh, ())),
            "zwlr_layer_shell_v1" => st.layer_shell = Some(reg.bind(name, version.min(4), qh, ())),
            "wp_viewporter" => st.viewporter = Some(reg.bind(name, 1, qh, ())),
            "wp_cursor_shape_manager_v1" => st.cursor_shape = Some(reg.bind(name, 1, qh, ())),
            "wl_seat" if st.seat.is_none() => st.seat = Some(reg.bind(name, version.min(5), qh, ())),
            "wl_output" => {
                let i = st.outs.len();
                let wl = reg.bind(name, version.min(4), qh, i);
                st.outs.push(Out { wl, name: String::new(), pos: (0, 0), size: (0, 0), transform: 0, frame: Frame::default() });
            }
            _ => {}
        }
    }
}

impl Dispatch<WlOutput, usize> for State {
    fn event(st: &mut Self, _: &WlOutput, event: wl_output::Event, i: &usize, _: &Connection, _: &QueueHandle<Self>) {
        let Some(o) = st.outs.get_mut(*i) else { return };
        match event {
            wl_output::Event::Name { name } => o.name = name,
            wl_output::Event::Geometry { transform: WEnum::Value(t), .. } => o.transform = t as u32,
            _ => {}
        }
    }
}

impl Dispatch<ZxdgOutputV1, usize> for State {
    fn event(st: &mut Self, _: &ZxdgOutputV1, event: zxdg_output_v1::Event, i: &usize, _: &Connection, _: &QueueHandle<Self>) {
        let Some(o) = st.outs.get_mut(*i) else { return };
        match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => o.pos = (x, y),
            zxdg_output_v1::Event::LogicalSize { width, height } => o.size = (width, height),
            zxdg_output_v1::Event::Name { name } if o.name.is_empty() => o.name = name,
            _ => {}
        }
    }
}

impl Dispatch<ZwlrScreencopyFrameV1, usize> for State {
    fn event(st: &mut Self, frame: &ZwlrScreencopyFrameV1, event: zwlr_screencopy_frame_v1::Event, i: &usize, _: &Connection, qh: &QueueHandle<Self>) {
        use zwlr_screencopy_frame_v1::Event as E;
        let v3 = frame.version() >= 3;
        let start = |st: &mut State| {
            let Some(shm) = st.shm.clone() else { return };
            let o = &mut st.outs[*i];
            let Some((fmt, w, h, stride)) = o.frame.fmt else { return };
            match buffer(&shm, qh, w, h, stride, fmt, Tag::Capture) {
                Ok(b) => {
                    frame.copy(&b.wl);
                    o.frame.buf = Some(b);
                }
                Err(e) => st.err = Some(e),
            }
        };
        match event {
            E::Buffer { format: WEnum::Value(fmt), width, height, stride } => {
                let f = &mut st.outs[*i].frame;
                // Prefer plain 8-bit formats when several are offered.
                let plain = |f: Format| matches!(f, Format::Argb8888 | Format::Xrgb8888 | Format::Abgr8888 | Format::Xbgr8888);
                if f.fmt.is_none_or(|(old, ..)| !plain(old) && plain(fmt)) {
                    f.fmt = Some((fmt, width, height, stride));
                }
                if !v3 {
                    start(st);
                }
            }
            E::BufferDone => start(st),
            E::Flags { flags: WEnum::Value(fl) } => st.outs[*i].frame.y_invert = fl.contains(zwlr_screencopy_frame_v1::Flags::YInvert),
            E::Ready { .. } => {
                st.outs[*i].frame.ready = true;
                frame.destroy();
            }
            E::Failed => {
                st.outs[*i].frame.failed = true;
                frame.destroy();
            }
            _ => {}
        }
    }
}

impl Dispatch<WlBuffer, Tag> for State {
    fn event(st: &mut Self, _: &WlBuffer, event: wl_buffer::Event, tag: &Tag, _: &Connection, _: &QueueHandle<Self>) {
        if let (wl_buffer::Event::Release, Tag::Overlay(s, b)) = (event, *tag) {
            if let Some(b) = st.ov.as_mut().and_then(|o| o.surfs.get_mut(s)).and_then(|s| s.bufs.get_mut(b)) {
                b.busy = false;
            }
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, usize> for State {
    fn event(st: &mut Self, layer: &ZwlrLayerSurfaceV1, event: zwlr_layer_surface_v1::Event, k: &usize, _: &Connection, _: &QueueHandle<Self>) {
        let Some(ov) = st.ov.as_mut() else { return };
        match event {
            zwlr_layer_surface_v1::Event::Configure { serial, width, height } => {
                layer.ack_configure(serial);
                if let Some(s) = ov.surfs.iter_mut().find(|s| s.mon == *k) {
                    let m = &ov.mons[*k];
                    let (w, h) = if width == 0 || height == 0 { (m.rect.w as u32, m.rect.h as u32) } else { (width, height) };
                    s.size = Some((w, h));
                    s.dirty = true;
                }
            }
            zwlr_layer_surface_v1::Event::Closed => ov.done = Some(None),
            _ => {}
        }
    }
}

impl Dispatch<WlCallback, usize> for State {
    fn event(st: &mut Self, _: &WlCallback, event: wl_callback::Event, si: &usize, _: &Connection, _: &QueueHandle<Self>) {
        if let wl_callback::Event::Done { .. } = event {
            if let Some(s) = st.ov.as_mut().and_then(|o| o.surfs.get_mut(*si)) {
                s.waiting = false;
            }
        }
    }
}

impl Dispatch<WlSeat, ()> for State {
    fn event(st: &mut Self, seat: &WlSeat, event: wl_seat::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        if let wl_seat::Event::Capabilities { capabilities: WEnum::Value(c) } = event {
            if c.contains(wl_seat::Capability::Pointer) && st.pointer.is_none() {
                let p = seat.get_pointer(qh, ());
                st.shape_device = st.cursor_shape.as_ref().map(|m| m.get_pointer(&p, qh, ()));
                st.pointer = Some(p);
            }
            if c.contains(wl_seat::Capability::Keyboard) && st.keyboard.is_none() {
                st.keyboard = Some(seat.get_keyboard(qh, ()));
            }
        }
    }
}

impl Dispatch<WlPointer, ()> for State {
    fn event(st: &mut Self, _: &WlPointer, event: wl_pointer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        let shape = st.shape_device.clone();
        let Some(ov) = st.ov.as_mut() else { return };
        let to_global = |ov: &Overlay, surface: Option<&WlSurface>, x: f64, y: f64| -> Option<(f64, f64)> {
            let s = ov.surfs.iter().find(|s| Some(&s.surface) == surface)?;
            let m = &ov.mons[s.mon];
            Some((m.rect.x + x, m.rect.y + y))
        };
        match event {
            wl_pointer::Event::Enter { serial, surface, surface_x, surface_y } => {
                if let Some(d) = &shape {
                    d.set_shape(serial, Shape::Crosshair);
                }
                ov.pos = to_global(ov, Some(&surface), surface_x, surface_y);
                ov.on = Some(surface);
                ov.motion();
                ov.dirty();
            }
            wl_pointer::Event::Motion { surface_x, surface_y, .. } => {
                ov.pos = to_global(ov, ov.on.as_ref(), surface_x, surface_y).or(ov.pos);
                ov.motion();
                ov.dirty();
            }
            wl_pointer::Event::Button { button, state: WEnum::Value(s), .. } => {
                let down = s == wl_pointer::ButtonState::Pressed;
                match (button, down) {
                    (BTN_LEFT, true) => ov.press(),
                    (BTN_LEFT, false) => ov.release(),
                    (BTN_RIGHT, true) => {
                        if ov.sel.is_some() {
                            ov.sel = None;
                            ov.drag = Drag::None;
                        } else {
                            ov.done = Some(None);
                        }
                    }
                    _ => {}
                }
                ov.dirty();
            }
            _ => {}
        }
    }
}

impl Dispatch<WlKeyboard, ()> for State {
    fn event(st: &mut Self, _: &WlKeyboard, event: wl_keyboard::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        let Some(ov) = st.ov.as_mut() else { return };
        match event {
            wl_keyboard::Event::Key { key, state: WEnum::Value(wl_keyboard::KeyState::Pressed), .. } => {
                ov.key(key);
                ov.dirty();
            }
            wl_keyboard::Event::Modifiers { mods_depressed, .. } => {
                ov.shift = mods_depressed & 1 != 0;
                ov.ctrl = mods_depressed & 4 != 0;
            }
            _ => {}
        }
    }
}

delegate_noop!(State: ignore WlShm);
delegate_noop!(State: ignore WlShmPool);
delegate_noop!(State: ignore WlCompositor);
delegate_noop!(State: ignore WlSurface);
delegate_noop!(State: ignore ZxdgOutputManagerV1);
delegate_noop!(State: ignore ZwlrScreencopyManagerV1);
delegate_noop!(State: ignore ZwlrLayerShellV1);
delegate_noop!(State: ignore WpViewporter);
delegate_noop!(State: ignore WpViewport);
delegate_noop!(State: ignore WpCursorShapeManagerV1);
delegate_noop!(State: ignore WpCursorShapeDeviceV1);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixel_formats_give_the_right_colours() {
        // One orange pixel (r=255, g=128, b=1) in each layout, two rows, the second blue.
        let px = |f: Format| -> Vec<u8> {
            match f {
                Format::Xrgb8888 => vec![1, 128, 255, 0, 255, 0, 0, 0],
                Format::Xbgr8888 => vec![255, 128, 1, 0, 0, 0, 255, 0],
                Format::Xrgb2101010 => [(1023u32 << 20 | 514 << 10 | 4), 1023].iter().flat_map(|v| v.to_le_bytes()).collect(),
                _ => unreachable!(),
            }
        };
        for f in [Format::Xrgb8888, Format::Xbgr8888, Format::Xrgb2101010] {
            let img = to_rgba(f, 1, 2, 4, &px(f), false, 0).unwrap();
            assert_eq!(img.get_pixel(0, 0).0, [255, 128, 1, 255], "{f:?}");
            assert_eq!(img.get_pixel(0, 1).0, [0, 0, 255, 255], "{f:?}");
            let inv = to_rgba(f, 1, 2, 4, &px(f), true, 0).unwrap();
            assert_eq!(inv.get_pixel(0, 0).0, [0, 0, 255, 255], "y-inverted {f:?}");
        }
        // Rows wider than the picture (stride) are skipped over, and sideways monitors turn.
        let data = [1u8, 2, 3, 0, 4, 5, 6, 0, 9, 9, 9, 9];
        let img = to_rgba(Format::Xrgb8888, 2, 1, 12, &data, false, 1).unwrap();
        assert_eq!(img.dimensions(), (1, 2));
    }
}
