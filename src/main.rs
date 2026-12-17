//! Oxishot: screenshots and annotations for Hyprland, straight from the
//! compositor (no grim, slurp or other screenshot program), following the
//! HyDE wallbash theme like the other Oxi apps.

mod ann;
mod demo;
mod editor;
mod font;
mod geom;
mod hypr;
mod launcher;
mod output;
mod pen;
mod pin;
mod sysfont;
mod tabs;
mod theme;
mod wl;

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

const USAGE: &str = "usage:
  oxishot                                  small window to pick what to capture
  oxishot region|window|monitor|all [options]
      region    freeze the screen and drag a region (or click a window)
      window    the focused window
      monitor   the focused monitor (or --output NAME)
      all       every monitor
    --copy          put it on the clipboard
    --save          save it to ~/Pictures/Screenshots
    --edit          open it in the editor instead
    --delay N       wait N seconds first (3, 5, 10…)
    --cursor        include the mouse pointer
    --output NAME   which monitor, for `monitor`
    without --copy, --save or --edit it's copied and saved
  oxishot edit <file.png>                  annotate a picture
  oxishot --screenshot <file.png>          draw a demo in the editor, save the window as PNG, exit";

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    Region,
    Window,
    Monitor,
    All,
}

#[derive(Debug, PartialEq)]
struct Opts {
    mode: Mode,
    copy: bool,
    save: bool,
    edit: bool,
    delay: u64,
    wait_ms: u64,
    cursor: bool,
    output: Option<String>,
}

fn parse(mode: Mode, args: &[String]) -> Result<Opts, String> {
    let mut o = Opts { mode, copy: false, save: false, edit: false, delay: 0, wait_ms: 0, cursor: false, output: None };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut num = |what: &str| it.next().and_then(|v| v.parse::<u64>().ok()).ok_or(format!("{what} needs a number"));
        match a.as_str() {
            "--copy" | "-c" => o.copy = true,
            "--save" | "-s" => o.save = true,
            "--edit" | "-e" => o.edit = true,
            "--cursor" => o.cursor = true,
            "--delay" | "-d" => o.delay = num("--delay")?.min(3600),
            "--wait-ms" => o.wait_ms = num("--wait-ms")?.min(10_000),
            "--output" | "-o" => o.output = Some(it.next().ok_or("--output needs a monitor name")?.clone()),
            other => return Err(format!("unknown option {other}\n\n{USAGE}")),
        }
    }
    Ok(o)
}

fn main() -> ExitCode {
    let t0 = Instant::now();
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args, t0) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("oxishot: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String], t0: Instant) -> Result<(), String> {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{USAGE}");
        return Ok(());
    }
    if let Some(k) = args.iter().position(|a| a == "--screenshot") {
        let path = args.get(k + 1).ok_or("--screenshot needs a file")?;
        let pal = theme::Watcher::new().palette;
        return editor::run(demo::picture(&pal), 1.0, Some(PathBuf::from(path)));
    }
    match args.first().map(String::as_str) {
        None => launcher::run(),
        Some("--serve-clipboard") => output::serve_clipboard(),
        Some("--pin") => pin::run(PathBuf::from(args.get(1).ok_or("--pin needs a file")?)),
        Some("edit") => {
            let img = match args.get(1) {
                Some(p) => image::open(p).map_err(|e| format!("{p}: {e}"))?.into_rgba8(),
                None => demo::picture(&theme::Watcher::new().palette),
            };
            editor::run(img, 1.0, None)
        }
        Some(m) => {
            let mode = match m {
                "region" => Mode::Region,
                "window" => Mode::Window,
                "monitor" | "output" | "screen" => Mode::Monitor,
                "all" => Mode::All,
                _ => return Err(format!("unknown command {m}\n\n{USAGE}")),
            };
            capture(&parse(mode, &args[1..])?, t0)
        }
    }
}

fn capture(o: &Opts, t0: Instant) -> Result<(), String> {
    if o.delay > 0 {
        output::notify("Oxishot", &format!("Capturing in {} s", o.delay), None);
    }
    std::thread::sleep(Duration::from_millis(o.wait_ms) + Duration::from_secs(o.delay));
    let t0 = if o.delay > 0 || o.wait_ms > 0 { Instant::now() } else { t0 };
    let timing = std::env::var_os("OXISHOT_TIMING").is_some();
    let mut wl = wl::Wl::connect()?;
    let names: Vec<String> = wl.st.outs.iter().map(|o| o.name.clone()).collect();
    let which: Vec<usize> = match o.mode {
        Mode::Monitor => {
            let want = o.output.clone().or_else(hypr::focused_monitor);
            let i = match &want {
                Some(n) => names.iter().position(|m| m == n).ok_or(format!("no monitor called {n} (there are: {})", names.join(", ")))?,
                None => 0,
            };
            vec![i]
        }
        _ => (0..names.len()).collect(),
    };
    if which.is_empty() {
        return Err("no monitors".into());
    }
    let shots = wl.capture(o.cursor, &which)?;
    if timing {
        eprintln!("oxishot: captured {} monitor(s) {:.1} ms after start", shots.len(), t0.elapsed().as_secs_f64() * 1000.0);
    }
    let mons: Vec<geom::Monitor> = shots.iter().map(|s| s.0.clone()).collect();
    let desk = geom::desktop(&mons);
    let region = match o.mode {
        Mode::Region => {
            let p = theme::Watcher::new().palette;
            let hex = |c: eframe::egui::Color32| (c.r() as u32) << 16 | (c.g() as u32) << 8 | c.b() as u32;
            let look = wl::Look { accent: hex(p.mauve), panel: hex(p.crust), text: hex(p.text) };
            match wl.select(&shots, hypr::windows(), look, t0)? {
                Some(r) => r,
                None => return Ok(()),
            }
        }
        Mode::Window => hypr::active_window().and_then(|w| w.intersect(&desk)).ok_or("no focused window (window captures need Hyprland)")?,
        Mode::Monitor | Mode::All => desk,
    };
    drop(wl);
    let imgs: Vec<&image::RgbaImage> = shots.iter().map(|s| &s.1).collect();
    let img = geom::compose(&region, &mons, &imgs);
    let scale = mons.iter().filter(|m| m.rect.intersect(&region).is_some()).map(|m| m.sx()).fold(1.0, f64::max) as f32;
    finish(img, scale, o)
}

fn finish(img: image::RgbaImage, scale: f32, o: &Opts) -> Result<(), String> {
    if o.edit {
        return editor::run(img, scale, None);
    }
    let (copy, save) = if o.copy || o.save { (o.copy, o.save) } else { (true, true) };
    if copy {
        output::copy(&img)?;
    }
    let path = if save { Some(output::save_default(&img)?) } else { None };
    let what = match (copy, save) {
        (true, true) => "Screenshot copied and saved",
        (true, false) => "Screenshot copied",
        _ => "Screenshot saved",
    };
    let body = match &path {
        Some(p) => {
            println!("{}", p.display());
            p.display().to_string()
        }
        None => format!("{} × {} px on the clipboard", img.width(), img.height()),
    };
    output::notify(what, &body, path.as_deref());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_line() {
        let a = |s: &str| s.split_whitespace().map(String::from).collect::<Vec<_>>();
        let o = parse(Mode::Region, &a("--copy --delay 5 --cursor")).unwrap();
        assert_eq!((o.copy, o.save, o.edit, o.delay, o.cursor), (true, false, false, 5, true));
        let o = parse(Mode::Monitor, &a("--save --output DP-1 --edit")).unwrap();
        assert_eq!((o.save, o.edit, o.output.as_deref()), (true, true, Some("DP-1")));
        assert!(parse(Mode::All, &a("--delay x")).is_err());
        assert!(parse(Mode::All, &a("--nope")).is_err());
    }
}
