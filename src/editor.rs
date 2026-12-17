//! The editor a capture opens in: the screenshot, the annotation tools, and
//! copy / save / pin. Every annotation stays a shape that can be selected,
//! moved, reshaped, recoloured or deleted until the picture is exported.

use crate::ann::{self, Ann, Shape, Tool};
use crate::pen::{self, Pen, Phase};
use crate::theme::{Palette, Watcher};
use eframe::egui::{self, Color32, CornerRadius, Key, Margin, Mesh, Painter, Pos2, Rect, Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, Vec2, epaint, pos2, vec2};
use image::RgbaImage;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
struct Sample {
    phase: Phase,
    pos: Pos2,
    pressure: f32,
    eraser: bool,
}

enum Gesture {
    None,
    Draw(Ann),
    Move { idx: usize, last: Pos2 },
    Handle { idx: usize, h: usize },
    Crop { start: Pos2 },
    CropHandle(usize),
    /// The pen's eraser end rubs out whole annotations.
    Erase,
}

type Snapshot = (Vec<Ann>, Option<Rect>);

/// A screenshot in a tab that isn't showing, with its annotations and history.
#[derive(Default)]
struct Doc {
    base: RgbaImage,
    anns: Vec<Ann>,
    crop: Option<Rect>,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    tex: Option<(u64, TextureHandle, Option<TextureHandle>)>,
    zoom: Option<f32>,
    off: Vec2,
}

fn tab_label(img: &RgbaImage) -> String {
    format!("{}  {}×{}", chrono::Local::now().format("%H:%M:%S"), img.width(), img.height())
}

pub struct Editor {
    pal: Palette,
    watcher: Watcher,
    last_poll: Instant,
    base: RgbaImage,
    anns: Vec<Ann>,
    crop: Option<Rect>,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    /// The state before a gesture or a property change, kept until it ends.
    before: Option<Snapshot>,
    tool: Tool,
    style: HashMap<Tool, ([u8; 4], f32)>,
    sel: Option<usize>,
    gesture: Gesture,
    editing: Option<(usize, String, bool)>,
    tex: Option<(u64, TextureHandle, Option<TextureHandle>)>,
    zoom: Option<f32>,
    off: Vec2,
    pen: Option<Pen>,
    samples: Vec<Sample>,
    mouse_down: bool,
    status: Option<(String, Instant)>,
    shot: Option<(PathBuf, u32)>,
    shot_rx: Option<Receiver<Result<(), String>>>,
    last_click: Option<(Instant, Pos2)>,
    actions_w: f32,
    /// Every tab; the one showing is `cur` and its slot is empty (its state is above).
    docs: Vec<Option<Doc>>,
    labels: Vec<String>,
    cur: usize,
    /// Pictures from later captures, each becoming a tab.
    inbox: Option<(crate::tabs::Listening, Receiver<(RgbaImage, f32)>)>,
}

const SWATCHES: usize = 8;

impl Editor {
    pub fn new(cc: &eframe::CreationContext<'_>, base: RgbaImage, scale: f32, shot: Option<PathBuf>) -> Self {
        let watcher = Watcher::new();
        let pal = watcher.palette;
        pal.apply(&cc.egui_ctx);
        crate::font::install(&cc.egui_ctx);
        let labels = vec![tab_label(&base)];
        let inbox = if shot.is_none() { crate::tabs::listen(&cc.egui_ctx) } else { None };
        let mut ed = Self {
            docs: vec![None],
            labels,
            cur: 0,
            inbox,
            pal,
            watcher,
            last_poll: Instant::now(),
            base,
            anns: vec![],
            crop: None,
            undo: vec![],
            redo: vec![],
            before: None,
            tool: Tool::Arrow,
            style: defaults(&pal, scale),
            sel: None,
            gesture: Gesture::None,
            editing: None,
            tex: None,
            zoom: None,
            off: Vec2::ZERO,
            pen: if shot.is_none() { pen::start(cc) } else { None },
            samples: vec![],
            mouse_down: false,
            status: None,
            shot: shot.map(|p| (p, 0)),
            shot_rx: None,
            last_click: None,
            actions_w: 330.0,
        };
        if ed.shot.is_some() {
            ed.anns = crate::demo::annotations(&pal, scale);
            ed.sel = Some(1);
            // A second capture waiting in its own tab.
            let more = image::imageops::crop_imm(&ed.base, 240, 120, 640, 400).to_image();
            ed.labels.push(tab_label(&more));
            ed.docs.push(Some(Doc { base: more, ..Default::default() }));
        }
        ed
    }

    /// Packs the showing tab away.
    fn take_doc(&mut self) -> Doc {
        self.finish_edit();
        self.commit();
        self.gesture = Gesture::None;
        self.sel = None;
        Doc {
            base: std::mem::take(&mut self.base),
            anns: std::mem::take(&mut self.anns),
            crop: self.crop.take(),
            undo: std::mem::take(&mut self.undo),
            redo: std::mem::take(&mut self.redo),
            tex: self.tex.take(),
            zoom: self.zoom.take(),
            off: std::mem::take(&mut self.off),
        }
    }
    fn put_doc(&mut self, d: Doc) {
        (self.base, self.anns, self.crop, self.undo, self.redo, self.tex, self.zoom, self.off) = (d.base, d.anns, d.crop, d.undo, d.redo, d.tex, d.zoom, d.off);
    }
    fn switch_tab(&mut self, i: usize) {
        if i == self.cur || i >= self.docs.len() {
            return;
        }
        let d = self.take_doc();
        self.docs[self.cur] = Some(d);
        self.cur = i;
        let d = self.docs[i].take().unwrap_or_default();
        self.put_doc(d);
    }
    fn add_tab(&mut self, img: RgbaImage) {
        let d = self.take_doc();
        self.docs[self.cur] = Some(d);
        self.labels.push(tab_label(&img));
        self.docs.push(None);
        self.cur = self.docs.len() - 1;
        self.put_doc(Doc { base: img, ..Default::default() });
    }
    /// Closes a tab; the last one closes the window.
    fn close_tab(&mut self, i: usize, ctx: &egui::Context) {
        if self.docs.len() <= 1 {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if i == self.cur {
            self.take_doc();
            self.docs.remove(i);
            self.labels.remove(i);
            self.cur = i.min(self.docs.len() - 1);
            let d = self.docs[self.cur].take().unwrap_or_default();
            self.put_doc(d);
        } else {
            self.docs.remove(i);
            self.labels.remove(i);
            if i < self.cur {
                self.cur -= 1;
            }
        }
    }
    /// New captures arrive as tabs, and the window comes to the front.
    fn take_arrivals(&mut self, ctx: &egui::Context) {
        let Some((_, rx)) = &self.inbox else { return };
        let got: Vec<(RgbaImage, f32)> = rx.try_iter().collect();
        if got.is_empty() {
            return;
        }
        for (img, _scale) in got {
            self.add_tab(img);
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        if let Some(addr) = crate::hypr::window_of(std::process::id()) {
            let w = format!("address:{addr}");
            crate::hypr::dispatch(&format!("hl.dsp.focus({{ window = \"{w}\" }})"), &format!("focuswindow {w}"));
        }
        self.say("New screenshot in a new tab");
    }

    fn snapshot(&self) -> Snapshot {
        (self.anns.clone(), self.crop)
    }
    fn begin(&mut self) {
        if self.before.is_none() {
            self.before = Some(self.snapshot());
        }
    }
    /// Ends a change: keeps the state from before it for undo, if anything changed.
    fn commit(&mut self) {
        if let Some(b) = self.before.take() {
            if b != self.snapshot() {
                self.undo.push(b);
                self.redo.clear();
            }
        }
    }
    fn undo(&mut self) {
        self.commit();
        if let Some(s) = self.undo.pop() {
            self.redo.push(self.snapshot());
            (self.anns, self.crop) = s;
            self.sel = None;
            self.editing = None;
        }
    }
    fn redo(&mut self) {
        self.commit();
        if let Some(s) = self.redo.pop() {
            self.undo.push(self.snapshot());
            (self.anns, self.crop) = s;
            self.sel = None;
            self.editing = None;
        }
    }
    fn delete_selected(&mut self) {
        if let Some(i) = self.sel.take() {
            self.begin();
            self.anns.remove(i);
            self.commit();
        }
    }

    pub fn export(&self) -> RgbaImage {
        ann::export(&self.base, &self.anns, self.crop)
    }

    fn say(&mut self, s: impl Into<String>) {
        self.status = Some((s.into(), Instant::now()));
    }

    fn act(&mut self, a: Action, ctx: &egui::Context) {
        self.finish_edit();
        let img = self.export();
        let r = match a {
            Action::Copy => crate::output::copy(&img).map(|_| "Copied to the clipboard".to_string()),
            Action::Save => crate::output::save_default(&img).map(|p| format!("Saved {}", p.display())),
            Action::SaveAs => match rfd::FileDialog::new().set_directory(crate::output::screenshot_dir()).set_file_name(crate::output::file_name()).add_filter("PNG", &["png"]).save_file() {
                Some(p) => crate::output::save(&img, &p).map(|_| format!("Saved {}", p.display())),
                None => return,
            },
            Action::Pin => crate::output::pin(&img).map(|_| "Pinned".to_string()),
            Action::CopySaveClose => {
                let r = crate::output::copy(&img).and_then(|_| crate::output::save_default(&img));
                if let Ok(p) = &r {
                    crate::output::notify("Screenshot copied and saved", &p.display().to_string(), Some(p));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                r.map(|p| format!("Saved {}", p.display()))
            }
        };
        match r {
            Ok(s) => self.say(s),
            Err(e) => self.say(format!("Couldn't do that: {e}")),
        }
    }

    fn style(&self, t: Tool) -> ([u8; 4], f32) {
        self.style.get(&t).copied().unwrap_or(([255, 0, 0, 255], 4.0))
    }

    fn finish_edit(&mut self) {
        if let Some((i, text, _)) = self.editing.take() {
            if i < self.anns.len() {
                if text.trim().is_empty() {
                    self.anns.remove(i);
                    self.sel = None;
                } else {
                    self.anns[i].shape = Shape::Text(text);
                }
            }
            self.commit();
        }
    }

    fn texture(&mut self, ctx: &egui::Context, nearest: bool) -> TextureHandle {
        let areas: Vec<&Ann> = self.anns.iter().filter(|a| a.is_area()).collect();
        let key = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            for a in &areas {
                (a.shape == Shape::Blur, a.a.x.to_bits(), a.a.y.to_bits(), a.b.x.to_bits(), a.b.y.to_bits(), a.width.to_bits()).hash(&mut h);
            }
            h.finish()
        };
        // While an area is being dragged its effect waits until it's let go.
        let busy = matches!(&self.gesture, Gesture::Move { idx, .. } | Gesture::Handle { idx, .. } if self.anns.get(*idx).is_some_and(Ann::is_area)) || matches!(&self.gesture, Gesture::Draw(a) if a.is_area());
        if self.tex.as_ref().is_none_or(|t| t.0 != key && !busy) {
            let img = ann::destroyed(&self.base, &self.anns);
            let ci = egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw());
            let lin = ctx.load_texture("shot", ci, TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear)));
            self.tex = Some((key, lin, None));
        }
        let t = self.tex.as_mut().unwrap();
        if !nearest {
            return t.1.clone();
        }
        if t.2.is_none() {
            let img = ann::destroyed(&self.base, &self.anns);
            let ci = egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw());
            t.2 = Some(ctx.load_texture("shot-nearest", ci, TextureOptions::NEAREST));
        }
        t.2.clone().unwrap()
    }

    fn screenshot(&mut self, ctx: &egui::Context) {
        let Some((path, frames)) = &mut self.shot else { return };
        *frames += 1;
        ctx.request_repaint();
        if *frames == 120 {
            let (tx, rx) = channel();
            let path = path.clone();
            ctx.request_screenshot(move |img| {
                let bytes: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_array()).collect();
                tx.send(image::save_buffer(&path, &bytes, img.size[0] as u32, img.size[1] as u32, image::ExtendedColorType::Rgba8).map_err(|e| e.to_string())).ok();
            });
            self.shot_rx = Some(rx);
        }
        if let Some(r) = self.shot_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            if let Err(e) = r {
                eprintln!("oxishot: screenshot failed: {e}");
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

#[derive(Clone, Copy)]
enum Action {
    Copy,
    Save,
    SaveAs,
    Pin,
    CopySaveClose,
}

/// Each tool's colour and thickness to start with, from the theme; sizes grow
/// with the monitor's scale so they look the same on any screen.
fn defaults(p: &Palette, scale: f32) -> HashMap<Tool, ([u8; 4], f32)> {
    let c = |c: Color32| [c.r(), c.g(), c.b(), 255];
    let hl = |c: Color32| [c.r(), c.g(), c.b(), 110];
    let s = scale.max(1.0);
    HashMap::from([
        (Tool::Pen, (c(p.red), 3.0 * s)),
        (Tool::Marker, (hl(p.yellow), 18.0 * s)),
        (Tool::Arrow, (c(p.red), 4.0 * s)),
        (Tool::Line, (c(p.red), 3.0 * s)),
        (Tool::Rect, (c(p.mauve), 3.0 * s)),
        (Tool::Ellipse, (c(p.mauve), 3.0 * s)),
        (Tool::Text, (c(p.red), 24.0 * s)),
        (Tool::Step, (c(p.mauve), 14.0 * s)),
        (Tool::Blur, (c(p.text), 12.0 * s)),
        (Tool::Pixelate, (c(p.text), 10.0 * s)),
    ])
}

/// Picture ↔ screen for this frame.
#[derive(Clone, Copy)]
struct Map {
    origin: Pos2,
    z: f32,
}

impl Map {
    fn screen(&self, p: Pos2) -> Pos2 {
        self.origin + p.to_vec2() * self.z
    }
    fn image(&self, s: Pos2) -> Pos2 {
        ((s - self.origin) / self.z).to_pos2()
    }
    fn rect(&self, r: Rect) -> Rect {
        Rect::from_min_max(self.screen(r.min), self.screen(r.max))
    }
}

fn col(c: [u8; 4]) -> Color32 {
    Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3])
}

/// A pen stroke as a feathered ribbon whose width follows the pressure (Oxinotes' pen canvas).
fn paint_stroke(p: &Painter, a: &Ann, pts: &[[f32; 3]], map: Map, feather: f32) {
    let colr = col(a.color);
    let ribbon = ann::ribbon(a, pts);
    let pts: Vec<(Pos2, f32, Vec2, bool)> = ribbon.into_iter().map(|(c, w, n, j)| (map.screen(c), w * map.z, n, j)).collect();
    if pts.len() == 1 {
        p.circle_filled(pts[0].0, pts[0].1, colr);
        return;
    }
    let clear = Color32::from_rgba_premultiplied(0, 0, 0, 0);
    let mut m = Mesh::default();
    let mut joints = vec![];
    for (i, &(c, w, nk, sharp)) in pts.iter().enumerate() {
        if sharp {
            joints.push((c, w));
        }
        let k = nk.length().max(1e-3);
        let nrm = nk / k;
        let inner = (w - feather / 2.0).max(0.0) * k;
        let outer = (w + feather / 2.0) * k;
        let base = m.vertices.len() as u32;
        m.colored_vertex(c + nrm * outer, clear);
        m.colored_vertex(c + nrm * inner, colr);
        m.colored_vertex(c - nrm * inner, colr);
        m.colored_vertex(c - nrm * outer, clear);
        if i > 0 {
            let pb = base - 4;
            for k in 0..3 {
                m.add_triangle(pb + k, pb + k + 1, base + k);
                m.add_triangle(pb + k + 1, base + k + 1, base + k);
            }
        }
    }
    p.add(egui::Shape::mesh(m));
    for (c, w) in joints {
        p.circle_filled(c, w, colr);
    }
    let n = pts.len();
    p.circle_filled(pts[0].0, pts[0].1, colr);
    p.circle_filled(pts[n - 1].0, pts[n - 1].1, colr);
}

fn paint_ann(p: &Painter, anns: &[Ann], i: usize, a: &Ann, map: Map, ppp: f32, pal: &Palette) {
    let z = map.z;
    let c = col(a.color);
    match &a.shape {
        Shape::Stroke { pts, marker: false } => paint_stroke(p, a, pts, map, 1.0 / ppp),
        Shape::Stroke { pts, marker: true } => {
            let v: Vec<Pos2> = pts.iter().map(|q| map.screen(pos2(q[0], q[1]))).collect();
            if v.len() == 1 {
                p.circle_filled(v[0], a.width * z / 2.0, c);
            } else {
                p.add(epaint::PathShape::line(v, Stroke::new(a.width * z, c)));
            }
        }
        Shape::Line | Shape::Arrow => {
            let (s, e) = (map.screen(a.a), map.screen(a.b));
            let mut end = e;
            let d = a.b - a.a;
            if a.shape == Shape::Arrow && d.length() > 0.5 {
                let (len, half) = ann::arrow_head(a.width);
                let len = len.min(d.length());
                let u = d.normalized();
                let n = vec2(-u.y, u.x);
                let base = a.b - u * len;
                end = map.screen(a.b - u * (len * 0.6));
                p.add(egui::Shape::convex_polygon(vec![e, map.screen(base + n * half), map.screen(base - n * half)], c, Stroke::NONE));
            }
            p.line_segment([s, end], Stroke::new(a.width * z, c));
            p.circle_filled(s, a.width * z / 2.0, c);
            if a.shape == Shape::Line {
                p.circle_filled(e, a.width * z / 2.0, c);
            }
        }
        Shape::Rect => {
            p.rect_stroke(map.rect(a.rect()), 0.0, Stroke::new(a.width * z, c), StrokeKind::Middle);
        }
        Shape::Ellipse => {
            let r = map.rect(a.rect());
            p.add(egui::Shape::ellipse_stroke(r.center(), r.size() / 2.0, Stroke::new(a.width * z, c)));
        }
        Shape::Text(t) => text_lines(p, t, a.a, a.width, c, map),
        Shape::Step => {
            let ctr = map.screen(a.a);
            p.circle_filled(ctr, a.width * z, c);
            let n = ann::step_number(anns, i).to_string();
            let size = a.width * 1.15;
            let (w, h) = crate::font::measure(crate::font::text(), size, &n);
            text_lines(p, &n, a.a - vec2(w / 2.0, h / 2.0), size, col(ann::contrast(a.color)), map);
        }
        Shape::Blur | Shape::Pixelate => {
            let r = map.rect(a.rect());
            p.rect_stroke(r, 0.0, Stroke::new(1.0, pal.overlay0.gamma_multiply(0.7)), StrokeKind::Outside);
        }
    }
}

/// Text placed line by line where the exporter puts it.
fn text_lines(p: &Painter, t: &str, at: Pos2, size: f32, c: Color32, map: Map) {
    let lh = crate::font::line_height(crate::font::text(), size);
    for (k, line) in t.split('\n').enumerate() {
        p.text(map.screen(at + vec2(0.0, k as f32 * lh)), egui::Align2::LEFT_TOP, line, crate::font::note(size * map.z), c);
    }
}

fn dashed(p: &Painter, r: Rect, c: Color32) {
    let pts = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
    p.extend(egui::Shape::dashed_line(&pts, Stroke::new(1.0, c), 5.0, 4.0));
}

fn handle_box(p: &Painter, at: Pos2, pal: &Palette) {
    let r = Rect::from_center_size(at, Vec2::splat(9.0));
    p.rect_filled(r, 2.0, pal.mauve);
    p.rect_stroke(r, 2.0, Stroke::new(1.0, pal.crust), StrokeKind::Outside);
}

impl eframe::App for Editor {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        // Mouse and touchpad as samples at full rate, then the pen with its pressure.
        for ev in &raw.events {
            match ev {
                egui::Event::PointerMoved(p) => self.samples.push(Sample { phase: if self.mouse_down { Phase::Move } else { Phase::Hover }, pos: *p, pressure: 0.5, eraser: false }),
                egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, .. } => {
                    self.mouse_down = *pressed;
                    self.samples.push(Sample { phase: if *pressed { Phase::Down } else { Phase::Up }, pos: *pos, pressure: 0.5, eraser: false });
                }
                _ => {}
            }
        }
        if let Some(rx) = self.pen.as_ref().map(|p| &p.rx) {
            let zoom = ctx.zoom_factor();
            let mods = ctx.input(|i| i.modifiers);
            let evs: Vec<pen::PenEvent> = rx.try_iter().collect();
            for e in evs {
                let pos = pos2(e.x / zoom, e.y / zoom);
                self.samples.push(Sample { phase: e.phase, pos, pressure: e.pressure, eraser: e.eraser });
                raw.events.extend(pen::as_pointer(&e, zoom, mods));
            }
        }
        // Touchpad pinches zoom like Ctrl+wheel.
        if let Some(p) = &self.pen {
            raw.events.extend(p.pinch.try_iter().map(egui::Event::Zoom));
        }
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.last_poll.elapsed() >= Duration::from_secs(2) {
            self.last_poll = Instant::now();
            if self.watcher.poll() {
                self.pal = self.watcher.palette;
                self.pal.apply(ctx);
            }
        }
        self.take_arrivals(ctx);
        self.screenshot(ctx);
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let pal = self.pal;
        self.keys(&ctx);
        if self.docs.len() > 1 {
            egui::Panel::top("tabs").frame(egui::Frame::NONE.fill(pal.crust).inner_margin(Margin::symmetric(8, 4))).show_separator_line(false).show(ui, |ui| self.tab_bar(ui, &ctx));
        }
        egui::Panel::top("tools").frame(egui::Frame::NONE.fill(pal.mantle).inner_margin(Margin::symmetric(10, 6))).show_separator_line(false).show(ui, |ui| self.toolbar(ui, &ctx));
        egui::Panel::bottom("status").exact_size(26.0).frame(egui::Frame::NONE.fill(pal.mantle).inner_margin(Margin::symmetric(10, 4))).show_separator_line(false).show(ui, |ui| self.statusbar(ui));
        egui::CentralPanel::default().frame(egui::Frame::NONE.fill(pal.crust)).show(ui, |ui| self.canvas(ui, &ctx));
        self.samples.clear();
    }
}

impl Editor {
    fn keys(&mut self, ctx: &egui::Context) {
        let typing = self.editing.is_some() || ctx.egui_wants_keyboard_input();
        let (cmd, shift) = ctx.input(|i| (i.modifiers.command, i.modifiers.shift));
        let pressed = |k: Key| ctx.input(|i| i.key_pressed(k));
        if typing {
            if pressed(Key::Escape) {
                self.finish_edit();
            }
            return;
        }
        if cmd {
            if pressed(Key::Z) && shift || pressed(Key::Y) {
                self.redo();
            } else if pressed(Key::Z) {
                self.undo();
            }
            if pressed(Key::C) {
                self.act(Action::Copy, ctx);
            }
            if pressed(Key::S) {
                self.act(if shift { Action::SaveAs } else { Action::Save }, ctx);
            }
            if pressed(Key::P) {
                self.act(Action::Pin, ctx);
            }
            if pressed(Key::Enter) {
                self.act(Action::CopySaveClose, ctx);
            }
            if pressed(Key::Q) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            if pressed(Key::W) {
                self.close_tab(self.cur, ctx);
            }
            if pressed(Key::Tab) || pressed(Key::PageDown) || pressed(Key::PageUp) {
                let n = self.docs.len();
                let back = shift || pressed(Key::PageUp);
                self.switch_tab(if back { (self.cur + n - 1) % n } else { (self.cur + 1) % n });
            }
            return;
        }
        for t in Tool::ALL {
            if pressed(t.key()) {
                self.tool = t;
            }
        }
        if pressed(Key::Delete) || pressed(Key::Backspace) {
            self.delete_selected();
        }
        if pressed(Key::Escape) {
            self.sel = None;
        }
        if pressed(Key::Num0) {
            self.zoom = None;
        }
        if pressed(Key::Num1) {
            self.zoom = Some(1.0 / ctx.pixels_per_point());
        }
    }

    fn toolbar(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let pal = self.pal;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
            for t in Tool::ALL {
                let on = self.tool == t;
                let b = egui::Button::new(egui::RichText::new(t.icon()).size(16.0).color(if on { pal.on_accent } else { pal.text }))
                    .fill(if on { pal.mauve } else { pal.surface0 })
                    .corner_radius(CornerRadius::same(6))
                    .min_size(vec2(32.0, 30.0));
                if ui.add(b).on_hover_text(format!("{} ({})", t.name(), t.key().name())).clicked() {
                    self.finish_edit();
                    self.tool = t;
                }
            }
            ui.add_space(8.0);
            if ui.add_enabled(!self.undo.is_empty() || self.before.is_some(), egui::Button::new("Undo").min_size(vec2(0.0, 30.0))).on_hover_text("Undo (Ctrl+Z)").clicked() {
                self.undo();
            }
            if ui.add_enabled(!self.redo.is_empty(), egui::Button::new("Redo").min_size(vec2(0.0, 30.0))).on_hover_text("Redo (Ctrl+Shift+Z)").clicked() {
                self.redo();
            }
            if ui.add_enabled(self.sel.is_some(), egui::Button::new("🗑").min_size(vec2(30.0, 30.0))).on_hover_text("Delete the selected annotation (Del)").clicked() {
                self.delete_selected();
            }
            ui.end_row();
            // Colour and thickness: the selected annotation's, or the tool's for new ones.
            let target = self.sel.filter(|&i| i < self.anns.len());
            let kind = target.map(|i| tool_of(&self.anns[i])).unwrap_or(self.tool);
            if kind != Tool::Select && kind != Tool::Crop {
                let (mut c, mut w) = match target {
                    Some(i) => (self.anns[i].color, self.anns[i].width),
                    None => self.style(kind),
                };
                let (c0, w0) = (c, w);
                if !matches!(kind, Tool::Blur | Tool::Pixelate) {
                    let alpha = c[3];
                    for sw in swatches(&pal).iter().take(SWATCHES) {
                        let sc = [sw.r(), sw.g(), sw.b(), alpha];
                        let (rect, resp) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::click());
                        ui.painter().circle_filled(rect.center(), 8.0, *sw);
                        if c[..3] == sc[..3] {
                            ui.painter().circle_stroke(rect.center(), 10.0, Stroke::new(2.0, pal.text));
                        }
                        if resp.clicked() {
                            c = sc;
                        }
                    }
                    ui.color_edit_button_srgba_unmultiplied(&mut c).on_hover_text("Any colour");
                }
                let (label, lo, hi) = kind.width_label();
                ui.label(label);
                let slider = ui.add(egui::Slider::new(&mut w, lo..=hi).max_decimals(0));
                if c != c0 || w != w0 {
                    match target {
                        Some(i) => {
                            self.begin();
                            self.anns[i].color = c;
                            self.anns[i].width = w;
                            if !slider.dragged() {
                                self.commit();
                            }
                        }
                        None => {
                            self.style.insert(kind, (c, w));
                        }
                    }
                }
                if slider.drag_stopped() {
                    self.commit();
                }
            }
            // The output buttons sit at the right end when there's room, else on the next line.
            let room = ui.max_rect().right() - ui.cursor().min.x - self.actions_w - 2.0 * ui.spacing().item_spacing.x;
            if room > 4.0 {
                ui.add_space(room);
            }
            let start = ui.cursor().min.x;
            let act = |ui: &mut Ui, label: &str, tip: &str, primary: bool| {
                let b = egui::Button::new(egui::RichText::new(label).color(if primary { pal.on_accent } else { pal.text })).fill(if primary { pal.mauve } else { pal.surface0 }).min_size(vec2(0.0, 30.0));
                ui.add(b).on_hover_text(tip)
            };
            if act(ui, "📋 Copy", "To the clipboard (Ctrl+C)", true).clicked() {
                self.act(Action::Copy, ctx);
            }
            if act(ui, "💾 Save", "To your Screenshots folder (Ctrl+S)", false).clicked() {
                self.act(Action::Save, ctx);
            }
            if act(ui, "Save as…", "Choose where (Ctrl+Shift+S)", false).clicked() {
                self.act(Action::SaveAs, ctx);
            }
            let last = act(ui, "📌 Pin", "Keep it on top of everything (Ctrl+P)", false);
            if last.clicked() {
                self.act(Action::Pin, ctx);
            }
            if last.rect.min.x >= start {
                self.actions_w = last.rect.max.x - start;
            }
        });
    }

    fn tab_bar(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let pal = self.pal;
        let (mut open, mut close) = (None, None);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
            for (i, label) in self.labels.iter().enumerate() {
                let on = i == self.cur;
                egui::Frame::NONE.fill(if on { pal.base } else { pal.mantle }).corner_radius(CornerRadius::same(6)).inner_margin(Margin::symmetric(8, 3)).stroke(Stroke::new(1.0, if on { pal.mauve } else { pal.surface0 })).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let text = egui::RichText::new(label).color(if on { pal.text } else { pal.subtext0 });
                        if ui.add(egui::Label::new(text).sense(Sense::click())).clicked() {
                            open = Some(i);
                        }
                        if ui.add(egui::Button::new(egui::RichText::new("✕").size(11.0)).frame(false)).on_hover_text("Close this tab").clicked() {
                            close = Some(i);
                        }
                    });
                });
            }
        });
        if let Some(i) = open {
            self.switch_tab(i);
        }
        if let Some(i) = close {
            self.close_tab(i, ctx);
        }
    }

    fn statusbar(&mut self, ui: &mut Ui) {
        let pal = self.pal;
        ui.horizontal_centered(|ui| {
            let out = self.crop.map(|c| c.size()).unwrap_or(vec2(self.base.width() as f32, self.base.height() as f32));
            ui.label(egui::RichText::new(format!("{} × {} px", out.x.round(), out.y.round())).color(pal.subtext0));
            let z = self.zoom.unwrap_or(0.0) * ui.ctx().pixels_per_point();
            ui.label(egui::RichText::new(if self.zoom.is_some() { format!("{:.0}%", z * 100.0) } else { "fit".into() }).color(pal.subtext0));
            if let Some((s, t)) = &self.status {
                if t.elapsed() < Duration::from_secs(6) {
                    ui.label(egui::RichText::new(s).color(pal.green));
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(egui::RichText::new("Ctrl+Enter: copy, save and close   0: fit   1: 100%   Ctrl+wheel: zoom").color(pal.overlay1));
            });
        });
    }

    fn canvas(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let pal = self.pal;
        let area = ui.max_rect();
        let ppp = ctx.pixels_per_point();
        let size = vec2(self.base.width() as f32, self.base.height() as f32);
        let resp = ui.allocate_rect(area, Sense::click_and_drag());
        // Zoom: fit (never larger than 100%), or chosen with Ctrl+wheel around the pointer.
        let fit = ((area.width() - 32.0) / size.x).min((area.height() - 32.0) / size.y).min(1.0 / ppp).max(0.01);
        let (scroll, zoom_delta, hover) = ctx.input(|i| (i.smooth_scroll_delta, i.zoom_delta(), i.pointer.hover_pos()));
        if resp.hovered() && zoom_delta != 1.0 {
            let old = self.zoom.unwrap_or(fit);
            let new = (old * zoom_delta).clamp(0.02, 32.0);
            if self.zoom.is_none() {
                self.off = (area.center() - size * old / 2.0) - area.min;
            }
            if let Some(h) = hover {
                let rel = h - area.min - self.off;
                self.off += rel - rel * (new / old);
            }
            self.zoom = Some(new);
        } else if resp.hovered() && self.zoom.is_some() && scroll != Vec2::ZERO {
            self.off += scroll;
        }
        if resp.dragged_by(egui::PointerButton::Middle) || resp.dragged_by(egui::PointerButton::Secondary) {
            if self.zoom.is_none() {
                self.off = (area.center() - size * fit / 2.0) - area.min;
                self.zoom = Some(fit);
            }
            self.off += resp.drag_delta();
        }
        let z = self.zoom.unwrap_or(fit);
        let origin = match self.zoom {
            None => area.center() - size * z / 2.0,
            Some(_) => area.min + self.off,
        };
        // Whole device pixels, so at 100% every screenshot pixel is one screen pixel.
        let origin = pos2((origin.x * ppp).round() / ppp, (origin.y * ppp).round() / ppp);
        let map = Map { origin, z };
        let painter = ui.painter_at(area);
        let nearest = z * ppp >= 0.999;
        let tex = self.texture(ctx, nearest);
        painter.rect_filled(map.rect(Rect::from_min_size(Pos2::ZERO, size)).expand(1.0), 0.0, pal.surface0);
        painter.image(tex.id(), map.rect(Rect::from_min_size(Pos2::ZERO, size)), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);

        self.input(ctx, map, area);

        for (i, a) in self.anns.iter().enumerate() {
            if self.editing.as_ref().is_some_and(|e| e.0 == i) {
                continue;
            }
            paint_ann(&painter, &self.anns, i, a, map, ppp, &pal);
        }
        if let Gesture::Draw(a) = &self.gesture {
            let mut v = self.anns.clone();
            v.push(a.clone());
            paint_ann(&painter, &v, v.len() - 1, a, map, ppp, &pal);
            if a.is_area() {
                painter.rect_filled(map.rect(a.rect()), 0.0, pal.text.gamma_multiply(0.15));
            }
        }
        // Crop: what's left out is dimmed.
        if let Some(c) = self.crop {
            let full = map.rect(Rect::from_min_size(Pos2::ZERO, size));
            let c = map.rect(c);
            let dim = Color32::from_black_alpha(150);
            for r in [Rect::from_min_max(full.min, pos2(full.max.x, c.min.y)), Rect::from_min_max(pos2(full.min.x, c.max.y), full.max), Rect::from_min_max(pos2(full.min.x, c.min.y), pos2(c.min.x, c.max.y)), Rect::from_min_max(pos2(c.max.x, c.min.y), pos2(full.max.x, c.max.y))] {
                painter.rect_filled(r, 0.0, dim);
            }
            painter.rect_stroke(c, 0.0, Stroke::new(1.5, pal.mauve), StrokeKind::Outside);
            if self.tool == Tool::Crop {
                for h in [c.left_top(), c.right_top(), c.right_bottom(), c.left_bottom()] {
                    handle_box(&painter, h, &pal);
                }
            }
        }
        if let Some(i) = self.sel.filter(|&i| i < self.anns.len()) {
            let a = &self.anns[i];
            dashed(&painter, map.rect(a.bounds()).expand(3.0), pal.text.gamma_multiply(0.8));
            for h in a.handles() {
                handle_box(&painter, map.screen(h), &pal);
            }
        }
        self.text_editor(ctx, map);
        let hover_cursor = match self.tool {
            Tool::Select => egui::CursorIcon::Default,
            Tool::Text => egui::CursorIcon::Text,
            _ => egui::CursorIcon::Crosshair,
        };
        if resp.hovered() {
            ctx.set_cursor_icon(hover_cursor);
        }
    }

    fn input(&mut self, ctx: &egui::Context, map: Map, area: Rect) {
        let samples = std::mem::take(&mut self.samples);
        let shift = ctx.input(|i| i.modifiers.shift);
        let tol = 6.0 / map.z;
        for s in &samples {
            let l = map.image(s.pos);
            match s.phase {
                Phase::Down => {
                    if !area.contains(s.pos) || ctx.layer_id_at(s.pos).is_some_and(|l| l.order != egui::Order::Background) {
                        continue;
                    }
                    let now = Instant::now();
                    let double = self.last_click.is_some_and(|(t, q)| now.duration_since(t) < Duration::from_millis(400) && q.distance(s.pos) < 6.0);
                    self.last_click = Some((now, s.pos));
                    if self.editing.is_some() {
                        self.finish_edit();
                    }
                    if s.eraser {
                        self.begin();
                        self.gesture = Gesture::Erase;
                        self.erase(l, tol);
                    } else {
                        self.down(l, s.pressure, tol, double);
                    }
                }
                Phase::Move if matches!(self.gesture, Gesture::Erase) => self.erase(l, tol),
                Phase::Move => self.moved(l, s.pressure, shift),
                Phase::Up | Phase::Leave => self.up(),
                Phase::Hover => {}
            }
        }
        if !matches!(self.gesture, Gesture::None) {
            ctx.request_repaint();
        }
    }

    fn down(&mut self, l: Pos2, pressure: f32, tol: f32, double: bool) {
        // A handle of the selected annotation, whatever the tool.
        if let Some(i) = self.sel.filter(|&i| i < self.anns.len()) {
            if let Some(h) = self.anns[i].handles().iter().position(|h| h.distance(l) <= tol * 1.6) {
                self.begin();
                self.gesture = Gesture::Handle { idx: i, h };
                return;
            }
        }
        let hit = (0..self.anns.len()).rev().find(|&i| self.anns[i].hit(l, tol));
        let (color, width) = self.style(self.tool);
        let new = |shape| Ann { shape, a: l, b: l, color, width };
        match self.tool {
            Tool::Select => {
                self.sel = hit;
                if let Some(i) = hit {
                    if double && matches!(self.anns[i].shape, Shape::Text(_)) {
                        self.edit_text(i);
                        return;
                    }
                    self.begin();
                    self.gesture = Gesture::Move { idx: i, last: l };
                }
            }
            Tool::Crop => {
                self.begin();
                if let Some(c) = self.crop {
                    let corners = [c.left_top(), c.right_top(), c.right_bottom(), c.left_bottom()];
                    if let Some(h) = corners.iter().position(|p| p.distance(l) <= tol * 2.0) {
                        self.gesture = Gesture::CropHandle(h);
                        return;
                    }
                }
                self.gesture = Gesture::Crop { start: self.clamp(l) };
            }
            Tool::Text => {
                if let Some(i) = hit.filter(|&i| matches!(self.anns[i].shape, Shape::Text(_))) {
                    self.edit_text(i);
                    return;
                }
                self.begin();
                let mut a = new(Shape::Text(String::new()));
                a.a.y -= width * 0.6;
                self.anns.push(a);
                self.edit_text(self.anns.len() - 1);
            }
            Tool::Step => {
                if let Some(i) = hit.filter(|&i| self.anns[i].shape == Shape::Step) {
                    self.sel = Some(i);
                    self.begin();
                    self.gesture = Gesture::Move { idx: i, last: l };
                    return;
                }
                self.begin();
                self.anns.push(new(Shape::Step));
                self.sel = Some(self.anns.len() - 1);
                self.commit();
            }
            Tool::Pen | Tool::Marker => {
                self.sel = None;
                let p = if self.tool == Tool::Pen { pressure } else { 0.5 };
                self.gesture = Gesture::Draw(new(Shape::Stroke { pts: vec![[l.x, l.y, p]], marker: self.tool == Tool::Marker }));
            }
            t => {
                let shape = match t {
                    Tool::Line => Shape::Line,
                    Tool::Rect => Shape::Rect,
                    Tool::Ellipse => Shape::Ellipse,
                    Tool::Blur => Shape::Blur,
                    Tool::Pixelate => Shape::Pixelate,
                    _ => Shape::Arrow,
                };
                self.sel = None;
                let a = if matches!(t, Tool::Blur | Tool::Pixelate) { self.clamp(l) } else { l };
                self.gesture = Gesture::Draw(Ann { a, b: a, ..new(shape) });
            }
        }
    }

    fn erase(&mut self, l: Pos2, tol: f32) {
        let before = self.anns.len();
        self.anns.retain(|a| a.is_area() || !a.hit(l, tol));
        if self.anns.len() != before {
            self.sel = None;
        }
    }

    fn clamp(&self, p: Pos2) -> Pos2 {
        pos2(p.x.clamp(0.0, self.base.width() as f32).round(), p.y.clamp(0.0, self.base.height() as f32).round())
    }

    fn moved(&mut self, l: Pos2, pressure: f32, shift: bool) {
        let clamped = self.clamp(l);
        match &mut self.gesture {
            Gesture::None => {}
            Gesture::Draw(a) => match &mut a.shape {
                Shape::Stroke { pts, marker } => pts.push([l.x, l.y, if *marker { 0.5 } else { pressure }]),
                Shape::Blur | Shape::Pixelate => a.b = clamped,
                shape => {
                    let mut b = l;
                    if shift {
                        let d = l - a.a;
                        b = match shape {
                            // Lines keep to steps of 45°; boxes and ellipses stay square.
                            Shape::Line | Shape::Arrow => {
                                let ang = (d.y.atan2(d.x) / std::f32::consts::FRAC_PI_4).round() * std::f32::consts::FRAC_PI_4;
                                a.a + Vec2::angled(ang) * d.length()
                            }
                            _ => {
                                let m = d.x.abs().max(d.y.abs());
                                a.a + vec2(m * d.x.signum(), m * d.y.signum())
                            }
                        };
                    }
                    a.b = b;
                }
            },
            Gesture::Move { idx, last } => {
                let d = l - *last;
                *last = l;
                if let Some(a) = self.anns.get_mut(*idx) {
                    a.translate(d);
                }
            }
            Gesture::Handle { idx, h } => {
                let p = if self.anns.get(*idx).is_some_and(Ann::is_area) { clamped } else { l };
                if let Some(a) = self.anns.get_mut(*idx) {
                    a.drag_handle(*h, p);
                }
            }
            Gesture::Crop { start } => self.crop = Some(Rect::from_two_pos(*start, clamped)),
            Gesture::Erase => {}
            Gesture::CropHandle(h) => {
                if let Some(c) = self.crop {
                    let (mut a, mut b) = (c.min, c.max);
                    match h {
                        0 => a = clamped,
                        1 => (b.x, a.y) = (clamped.x, clamped.y),
                        2 => b = clamped,
                        _ => (a.x, b.y) = (clamped.x, clamped.y),
                    }
                    self.crop = Some(Rect::from_two_pos(a, b));
                }
            }
        }
    }

    fn up(&mut self) {
        match std::mem::replace(&mut self.gesture, Gesture::None) {
            Gesture::Draw(mut a) => {
                let keep = match &mut a.shape {
                    Shape::Stroke { pts, .. } => {
                        ann::smooth(pts);
                        true
                    }
                    Shape::Blur | Shape::Pixelate => a.rect().width() >= 2.0 && a.rect().height() >= 2.0,
                    _ => a.a.distance(a.b) >= 2.0,
                };
                if keep {
                    self.begin();
                    let stroke = matches!(a.shape, Shape::Stroke { .. });
                    self.anns.push(a);
                    if !stroke {
                        self.sel = Some(self.anns.len() - 1);
                    }
                    self.commit();
                }
            }
            Gesture::Crop { .. } | Gesture::CropHandle(_) => {
                if self.crop.is_some_and(|c| c.width() < 2.0 || c.height() < 2.0) {
                    self.crop = None;
                }
                self.commit();
            }
            Gesture::None => {}
            _ => self.commit(),
        }
    }

    fn edit_text(&mut self, i: usize) {
        self.begin();
        self.sel = Some(i);
        let t = match &self.anns[i].shape {
            Shape::Text(t) => t.clone(),
            _ => String::new(),
        };
        self.editing = Some((i, t, true));
    }

    fn text_editor(&mut self, ctx: &egui::Context, map: Map) {
        let Some((i, text, first)) = self.editing.as_mut() else { return };
        let Some(a) = self.anns.get(*i).cloned() else {
            self.editing = None;
            return;
        };
        let font = crate::font::note(a.width * map.z);
        let out = egui::Area::new(egui::Id::unique("text-edit")).fixed_pos(map.screen(a.a)).order(egui::Order::Foreground).show(ctx, |ui| {
            let te = egui::TextEdit::multiline(text).font(font).text_color(col(a.color)).frame(egui::Frame::NONE).background_color(Color32::TRANSPARENT).desired_rows(1).desired_width((a.text_size().x * map.z + a.width * map.z * 2.0).max(40.0)).hint_text("Type here");
            let r = ui.add(te);
            if *first {
                r.request_focus();
                *first = false;
            }
            ui.painter().rect_stroke(r.rect.expand(3.0), 3.0, Stroke::new(1.0, self.pal.mauve), StrokeKind::Outside);
            r
        });
        let t = text.clone();
        self.anns[*i].shape = Shape::Text(t);
        if out.inner.lost_focus() && !ctx.input(|i| i.key_pressed(Key::Enter)) {
            self.finish_edit();
        }
    }
}

/// Which tool an annotation was made with, for its colour and size controls.
fn tool_of(a: &Ann) -> Tool {
    match a.shape {
        Shape::Stroke { marker: false, .. } => Tool::Pen,
        Shape::Stroke { marker: true, .. } => Tool::Marker,
        Shape::Line => Tool::Line,
        Shape::Arrow => Tool::Arrow,
        Shape::Rect => Tool::Rect,
        Shape::Ellipse => Tool::Ellipse,
        Shape::Text(_) => Tool::Text,
        Shape::Step => Tool::Step,
        Shape::Blur => Tool::Blur,
        Shape::Pixelate => Tool::Pixelate,
    }
}

fn swatches(p: &Palette) -> [Color32; SWATCHES] {
    [p.red, p.peach, p.yellow, p.green, p.blue, p.mauve, p.text, p.crust]
}

/// The editor in a window, until it closes.
pub fn run(img: RgbaImage, scale: f32, shot: Option<PathBuf>) -> Result<(), String> {
    // An editor that's already open takes it as a new tab.
    if shot.is_none() && crate::tabs::hand_over(&img, scale) {
        return Ok(());
    }
    let (w, h) = (img.width() as f32 / scale.max(1.0), img.height() as f32 / scale.max(1.0));
    let size = [(w + 40.0).clamp(760.0, 1500.0), (h + 120.0).clamp(480.0, 980.0)];
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Oxishot")
        .with_app_id("oxishot")
        .with_inner_size(size)
        .with_min_inner_size([560.0, 360.0])
        .with_icon(std::sync::Arc::new(eframe::icon_data::from_png_bytes(include_bytes!("../oxishot.png")).unwrap_or_default()));
    if shot.is_some() {
        // A check doesn't take focus from what the person is doing.
        viewport = viewport.with_active(false).with_inner_size([1280.0, 800.0]);
        #[cfg(windows)]
        {
            viewport = viewport.with_window_level(egui::WindowLevel::AlwaysOnBottom);
        }
    }
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native("oxishot", options, Box::new(move |cc| Ok(Box::new(Editor::new(cc, img, scale, shot))))).map_err(|e| e.to_string())
}
