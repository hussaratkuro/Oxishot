//! HyDE wallbash palette mapped to Catppuccin roles and followed live, with
//! Catppuccin Mocha as the fallback. `OXISHOT_THEME=catppuccin` forces
//! Catppuccin, `OXISHOT_THEME=dark` a neutral dark look, and
//! `OXISHOT_THEME_FILE` reads the palette from another file.

use eframe::egui::{self, Color32, CornerRadius, Stroke};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::SystemTime;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Palette {
    pub base: Color32,
    pub mantle: Color32,
    pub crust: Color32,
    pub surface0: Color32,
    pub surface1: Color32,
    pub surface2: Color32,
    pub overlay0: Color32,
    pub overlay1: Color32,
    pub subtext0: Color32,
    pub subtext1: Color32,
    pub text: Color32,
    pub lavender: Color32,
    pub blue: Color32,
    pub sapphire: Color32,
    pub sky: Color32,
    pub teal: Color32,
    pub green: Color32,
    pub yellow: Color32,
    pub peach: Color32,
    pub red: Color32,
    pub mauve: Color32,
    pub pink: Color32,
    pub rosewater: Color32,
    pub on_accent: Color32,
}

pub fn hex(s: &str) -> Option<Color32> {
    let s = s.trim().trim_start_matches('#');
    if s.len() != 6 {
        return None;
    }
    let v = u32::from_str_radix(s, 16).ok()?;
    Some(Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8))
}

impl Palette {
    /// Neutral greys on black with a warm yellow accent, for
    /// `OXISHOT_THEME=dark`; otherwise the HyDE theme is followed.
    pub fn notes_dark() -> Self {
        let h = |s| hex(s).unwrap();
        Self {
            base: h("1c1c1e"), mantle: h("2c2c2e"), crust: h("000000"),
            surface0: h("2c2c2e"), surface1: h("3a3a3c"), surface2: h("48484a"),
            overlay0: h("636366"), overlay1: h("8e8e93"), subtext0: h("98989f"), subtext1: h("c7c7cc"),
            text: h("ffffff"), lavender: h("5e5ce6"), blue: h("0a84ff"), sapphire: h("64d2ff"),
            sky: h("64d2ff"), teal: h("40c8e0"), green: h("30d158"), yellow: h("ffd60a"),
            peach: h("ff9f0a"), red: h("ff453a"), mauve: h("ffd60a"), pink: h("ff375f"),
            rosewater: h("f2f2f7"), on_accent: h("000000"),
        }
    }

    pub fn mocha() -> Self {
        let h = |s| hex(s).unwrap();
        Self {
            base: h("1e1e2e"), mantle: h("181825"), crust: h("11111b"),
            surface0: h("313244"), surface1: h("45475a"), surface2: h("585b70"),
            overlay0: h("6c7086"), overlay1: h("7f849c"), subtext0: h("a6adc8"), subtext1: h("bac2de"),
            text: h("cdd6f4"), lavender: h("b4befe"), blue: h("89b4fa"), sapphire: h("74c7ec"),
            sky: h("89dceb"), teal: h("94e2d5"), green: h("a6e3a1"), yellow: h("f9e2af"),
            peach: h("fab387"), red: h("f38ba8"), mauve: h("cba6f7"), pink: h("f5c2e7"),
            rosewater: h("f5e0dc"), on_accent: h("1e1e2e"),
        }
    }

    /// Wallbash keys mapped to the palette roles.
    pub fn from_wallbash(text: &str) -> Option<Self> {
        let v = parse(text);
        if !v.contains_key("wallbash_pry1") || !v.contains_key("wallbash_txt1") {
            return None;
        }
        let f = Self::mocha();
        let p = |k: &str, d: Color32| v.get(k).copied().unwrap_or(d);
        let mut out = Self {
            base: p("wallbash_pry1", f.base), mantle: p("wallbash_pry2", f.mantle), crust: p("wallbash_1xa1", f.crust),
            surface0: p("wallbash_1xa2", f.surface0), surface1: p("wallbash_1xa3", f.surface1), surface2: p("wallbash_1xa4", f.surface2),
            overlay0: p("wallbash_1xa5", f.overlay0), overlay1: p("wallbash_1xa6", f.overlay1),
            subtext0: p("wallbash_1xa8", f.subtext0), subtext1: p("wallbash_1xa9", f.subtext1), text: p("wallbash_txt1", f.text),
            lavender: p("wallbash_3xa8", f.lavender), blue: p("wallbash_3xa7", f.blue), sapphire: p("wallbash_3xa8", f.sapphire),
            sky: p("wallbash_2xa8", f.sky), teal: p("wallbash_2xa7", f.teal), green: p("wallbash_2xa9", f.green),
            yellow: p("wallbash_1xa8", f.yellow), peach: p("wallbash_1xa9", f.peach), red: p("wallbash_4xa8", f.red),
            mauve: p("wallbash_3xa8", f.mauve), pink: p("wallbash_2xa8", f.pink), rosewater: p("wallbash_4xa9", f.rosewater),
            on_accent: f.on_accent,
        };
        out.on_accent = contrasting(out.mauve);
        Some(out)
    }

    pub fn is_dark(&self) -> bool {
        luma(self.base) < 128
    }

    pub fn apply(&self, ctx: &egui::Context) {
        let mut v = if self.is_dark() { egui::Visuals::dark() } else { egui::Visuals::light() };
        v.override_text_color = Some(self.text);
        v.weak_text_color = Some(self.subtext0);
        v.hyperlink_color = self.blue;
        v.faint_bg_color = self.mantle;
        v.extreme_bg_color = self.crust;
        v.text_edit_bg_color = Some(self.crust);
        v.code_bg_color = self.mantle;
        v.warn_fg_color = self.yellow;
        v.error_fg_color = self.red;
        v.window_fill = self.mantle;
        v.panel_fill = self.base;
        v.window_stroke = Stroke::new(1.0, self.surface1);
        v.window_corner_radius = CornerRadius::same(10);
        v.menu_corner_radius = CornerRadius::same(8);
        v.selection.bg_fill = self.mauve.gamma_multiply(0.45);
        v.selection.stroke = Stroke::new(1.0, self.mauve);
        let w = &mut v.widgets;
        w.noninteractive.bg_fill = self.base;
        w.noninteractive.weak_bg_fill = self.base;
        w.noninteractive.bg_stroke = Stroke::new(1.0, self.surface0);
        w.noninteractive.fg_stroke = Stroke::new(1.0, self.text);
        for (st, bg) in [(&mut w.inactive, self.surface0), (&mut w.hovered, self.surface1), (&mut w.active, self.surface2), (&mut w.open, self.surface1)] {
            st.bg_fill = bg;
            st.weak_bg_fill = bg;
            st.bg_stroke = Stroke::new(1.0, if bg == self.surface0 { self.surface0 } else { self.overlay0 });
            st.fg_stroke = Stroke::new(1.0, self.text);
            st.corner_radius = CornerRadius::same(6);
        }
        w.hovered.bg_stroke = Stroke::new(1.0, self.mauve.gamma_multiply(0.7));
        ctx.set_visuals(v);
    }
}

fn luma(c: Color32) -> u32 {
    (299 * c.r() as u32 + 587 * c.g() as u32 + 114 * c.b() as u32) / 1000
}

pub fn contrasting(c: Color32) -> Color32 {
    if luma(c) >= 150 { Color32::from_rgb(0x11, 0x11, 0x11) } else { Color32::WHITE }
}

fn parse(text: &str) -> HashMap<String, Color32> {
    let mut v = HashMap::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let Some((k, r)) = line.split_once('=') else { continue };
        if k.ends_with("_rgba") {
            continue;
        }
        let Some(first) = r.split_whitespace().next() else { continue };
        if let Some(c) = hex(first.trim_matches(|c| c == '\'' || c == '"')) {
            v.insert(k.trim().to_string(), c);
        }
    }
    v
}

pub fn theme_path() -> PathBuf {
    if let Some(p) = std::env::var_os("OXISHOT_THEME_FILE").filter(|p| !p.is_empty()) {
        return p.into();
    }
    std::env::var_os("XDG_CACHE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::home().join(".cache"))
        .join("hyde/wallbash/shell-colors")
}

fn forced_catppuccin() -> bool {
    std::env::var("OXISHOT_THEME").map(|t| t.trim().eq_ignore_ascii_case("catppuccin")).unwrap_or(false)
}

/// Polls the wallbash file's modification time; cheap enough for every frame
/// pair, but the app only calls it every couple of seconds.
pub struct Watcher {
    stamp: Option<SystemTime>,
    pub palette: Palette,
}

impl Watcher {
    pub fn new() -> Self {
        let mut w = Self { stamp: None, palette: Palette::mocha() };
        w.reload();
        w
    }

    /// Returns true when the palette changed.
    pub fn poll(&mut self) -> bool {
        let stamp = std::fs::metadata(theme_path()).and_then(|m| m.modified()).ok();
        if stamp == self.stamp {
            return false;
        }
        let old = self.palette;
        self.reload();
        old != self.palette
    }

    fn reload(&mut self) {
        let path = theme_path();
        self.stamp = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        let neutral = std::env::var("OXISHOT_THEME").is_ok_and(|t| t.trim().eq_ignore_ascii_case("dark"));
        self.palette = if forced_catppuccin() {
            Palette::mocha()
        } else if neutral {
            Palette::notes_dark()
        } else {
            std::fs::read_to_string(path).ok().and_then(|t| Palette::from_wallbash(&t)).unwrap_or_else(Palette::mocha)
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wallbash_mapping() {
        let t = "# x\nwallbash_pry1=\"102030\"\nwallbash_txt1='#EEEEEE'\nwallbash_3xa8=\"FFFFFF\" # c\nwallbash_pry1_rgba=\"rgba(1,2,3,1)\"\nbad=zzz\n";
        let p = Palette::from_wallbash(t).unwrap();
        assert_eq!(p.base, Color32::from_rgb(0x10, 0x20, 0x30));
        assert_eq!(p.text, Color32::from_rgb(0xee, 0xee, 0xee));
        assert_eq!(p.mauve, Color32::WHITE);
        assert_eq!(p.on_accent, Color32::from_rgb(0x11, 0x11, 0x11));
        assert_eq!(p.red, Palette::mocha().red);
        assert!(Palette::from_wallbash("wallbash_pry1=102030").is_none());
    }
}
