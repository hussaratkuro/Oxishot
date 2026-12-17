//! A pinned screenshot: a small borderless window that Hyprland keeps
//! floating above everything on every workspace. Drag to move, wheel to
//! resize, right-click for copy / save / close, double-click or Esc closes.

use crate::theme::Watcher;
use eframe::egui::{self, Color32, Sense, Stroke, StrokeKind, TextureOptions, Vec2, vec2};
use image::RgbaImage;
use std::path::PathBuf;
use std::time::Instant;

struct Pin {
    img: RgbaImage,
    tex: Option<egui::TextureHandle>,
    size: Vec2,
    placed: Option<Instant>,
    tries: u32,
    msg: Option<(String, Instant)>,
    pal: crate::theme::Palette,
}

pub fn run(path: PathBuf) -> Result<(), String> {
    let img = image::open(&path).map_err(|e| format!("{}: {e}", path.display()))?.into_rgba8();
    // The file was only a hand-over from the editor.
    if path.file_name().is_some_and(|n| n.to_string_lossy().starts_with("oxishot-pin-")) {
        std::fs::remove_file(&path).ok();
    }
    let (w, h) = (img.width() as f32, img.height() as f32);
    let k = (480.0 / w).min(360.0 / h).min(1.0);
    let size = vec2((w * k).max(48.0), (h * k).max(48.0));
    let viewport = egui::ViewportBuilder::default().with_title("Oxishot pin").with_app_id("oxishot-pin").with_inner_size(size).with_min_inner_size([32.0, 32.0]).with_decorations(false).with_always_on_top();
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    let pal = Watcher::new().palette;
    eframe::run_native("oxishot-pin", options, Box::new(move |cc| {
        pal.apply(&cc.egui_ctx);
        crate::font::install(&cc.egui_ctx);
        Ok(Box::new(Pin { img, tex: None, size, placed: None, tries: 0, msg: None, pal }))
    }))
    .map_err(|e| e.to_string())
}

impl Pin {
    /// Hyprland: float this window, pin it to every workspace and size it.
    fn place(&mut self) {
        let Some(addr) = crate::hypr::window_of(std::process::id()) else { return };
        let w = format!("address:{addr}");
        crate::hypr::dispatch(&format!("hl.dsp.window.float({{ action = \"enable\", window = \"{w}\" }})"), &format!("setfloating {w}"));
        crate::hypr::dispatch(&format!("hl.dsp.window.pin({{ action = \"enable\", window = \"{w}\" }})"), &format!("pin {w}"));
        let (sw, sh) = (self.size.x.round() as i32, self.size.y.round() as i32);
        crate::hypr::dispatch(&format!("hl.dsp.window.resize({{ x = {sw}, y = {sh}, relative = false, window = \"{w}\" }})"), &format!("resizewindowpixel exact {sw} {sh},{w}"));
        self.placed = Some(Instant::now());
    }
}

impl eframe::App for Pin {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.placed.is_none() && self.tries < 60 {
            self.tries += 1;
            self.place();
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
        let tex = self.tex.get_or_insert_with(|| {
            let ci = egui::ColorImage::from_rgba_unmultiplied([self.img.width() as usize, self.img.height() as usize], self.img.as_raw());
            ctx.load_texture("pin", ci, TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear)))
        });
        let id = tex.id();
        egui::CentralPanel::default().frame(egui::Frame::NONE.fill(Color32::BLACK)).show(ui, |ui| {
            let r = ui.max_rect();
            let resp = ui.allocate_rect(r, Sense::click_and_drag());
            ui.painter().image(id, r, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
            ui.painter().rect_stroke(r, 0.0, Stroke::new(1.0, self.pal.mauve), StrokeKind::Inside);
            if resp.drag_started_by(egui::PointerButton::Primary) {
                ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
            }
            if resp.double_clicked() || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            let scroll: f32 = ctx.input(|i| i.smooth_scroll_delta.y + i.zoom_delta().ln() * 300.0);
            if resp.hovered() && scroll.abs() > 0.5 {
                let k = (1.0 + scroll / 600.0).clamp(0.5, 2.0);
                let aspect = self.img.width() as f32 / self.img.height() as f32;
                let w = (self.size.x * k).clamp(48.0, 4000.0);
                self.size = vec2(w, w / aspect);
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(self.size));
            }
            resp.context_menu(|ui| {
                if ui.button("📋 Copy").clicked() {
                    self.msg = Some((crate::output::copy(&self.img).map(|_| "Copied".to_string()).unwrap_or_else(|e| e), Instant::now()));
                    ui.close();
                }
                if ui.button("💾 Save").clicked() {
                    self.msg = Some((crate::output::save_default(&self.img).map(|p| format!("Saved {}", p.display())).unwrap_or_else(|e| e), Instant::now()));
                    ui.close();
                }
                if ui.button("✏ Edit").clicked() {
                    let img = self.img.clone();
                    if let Ok(p) = std::env::temp_dir().canonicalize().map(|d| d.join(format!("oxishot-edit-{}.png", std::process::id()))) {
                        if crate::output::save(&img, &p).is_ok() {
                            if let Ok(exe) = std::env::current_exe() {
                                use std::os::unix::process::CommandExt;
                                std::process::Command::new(exe).arg("edit").arg(&p).process_group(0).spawn().ok();
                            }
                        }
                    }
                    ui.close();
                }
                if ui.button("✕ Close").clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
            if let Some((m, t)) = &self.msg {
                if t.elapsed().as_secs() < 3 {
                    let g = ui.painter().layout_no_wrap(m.clone(), egui::FontId::proportional(13.0), self.pal.text);
                    let at = r.left_bottom() + vec2(6.0, -g.size().y - 6.0);
                    ui.painter().rect_filled(egui::Rect::from_min_size(at, g.size()).expand(4.0), 4.0, self.pal.mantle);
                    ui.painter().galley(at, g, self.pal.text);
                    ctx.request_repaint_after(std::time::Duration::from_millis(500));
                }
            }
        });
    }
}
