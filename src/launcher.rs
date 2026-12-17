//! Started from the app launcher: a small window to choose what to capture,
//! with a delay and the mouse pointer. It closes itself and a capture runs.

use crate::theme::Watcher;
use eframe::egui::{self, CornerRadius, RichText, vec2};
use std::os::unix::process::CommandExt;

struct Launcher {
    pal: crate::theme::Palette,
    delay: u64,
    cursor: bool,
    edit: bool,
}

pub fn run() -> Result<(), String> {
    let viewport = egui::ViewportBuilder::default()
        .with_title("Oxishot")
        .with_app_id("oxishot")
        .with_inner_size([460.0, 250.0])
        .with_resizable(false)
        .with_icon(std::sync::Arc::new(eframe::icon_data::from_png_bytes(include_bytes!("../oxishot.png")).unwrap_or_default()));
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native("oxishot", options, Box::new(|cc| {
        let pal = Watcher::new().palette;
        pal.apply(&cc.egui_ctx);
        crate::font::install(&cc.egui_ctx);
        Ok(Box::new(Launcher { pal, delay: 0, cursor: false, edit: true }))
    }))
    .map_err(|e| e.to_string())
}

impl Launcher {
    fn start(&self, mode: &str, ctx: &egui::Context) {
        let Ok(exe) = std::env::current_exe() else { return };
        let mut c = std::process::Command::new(exe);
        c.arg(mode).args(if self.edit { vec!["--edit"] } else { vec!["--copy", "--save"] });
        // Give this window time to go away before the screen is copied.
        c.args(["--wait-ms", "350", "--delay", &self.delay.to_string()]);
        if self.cursor {
            c.arg("--cursor");
        }
        c.process_group(0).spawn().ok();
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }
}

impl eframe::App for Launcher {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let pal = self.pal;
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        egui::CentralPanel::default().frame(egui::Frame::NONE.fill(pal.base).inner_margin(16)).show(ui, |ui| {
            ui.horizontal(|ui| {
                for (icon, label, mode) in [("⛶", "Region", "region"), ("🗔", "Window", "window"), ("🖵", "Monitor", "monitor"), ("🖥", "All", "all")] {
                    let b = egui::Button::new(RichText::new(format!("{icon}\n{label}")).size(17.0).color(pal.text)).fill(pal.surface0).corner_radius(CornerRadius::same(10)).min_size(vec2(98.0, 86.0));
                    if ui.add(b).clicked() {
                        self.start(mode, &ctx);
                    }
                }
            });
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                ui.label("Delay");
                for d in [0, 3, 5, 10] {
                    ui.selectable_value(&mut self.delay, d, if d == 0 { "none".to_string() } else { format!("{d} s") });
                }
            });
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.cursor, "Include the mouse pointer");
                ui.checkbox(&mut self.edit, "Open in the editor");
            });
            ui.add_space(4.0);
            if ui.link("Open a picture to annotate…").clicked() {
                if let Some(p) = rfd::FileDialog::new().add_filter("Pictures", &["png", "jpg", "jpeg"]).pick_file() {
                    if let Ok(exe) = std::env::current_exe() {
                        std::process::Command::new(exe).arg("edit").arg(p).process_group(0).spawn().ok();
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
            }
        });
    }
}
