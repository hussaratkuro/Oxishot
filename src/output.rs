//! Where a finished picture goes: the Wayland clipboard (served by a small
//! background copy of Oxishot, so it can still be pasted after the window
//! closes), the Screenshots folder, a pinned window, and a notification.

use image::RgbaImage;
use std::io::Write;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub fn png(img: &RgbaImage) -> Result<Vec<u8>, String> {
    let mut out = vec![];
    img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png).map_err(|e| e.to_string())?;
    Ok(out)
}

/// ~/Pictures/Screenshots, or under $XDG_PICTURES_DIR when that's set.
pub fn screenshot_dir() -> PathBuf {
    std::env::var_os("XDG_PICTURES_DIR").filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(|| crate::home().join("Pictures")).join("Screenshots")
}

pub fn file_name() -> String {
    format!("Screenshot_{}.png", chrono::Local::now().format("%Y-%m-%d_%H-%M-%S"))
}

pub fn save(img: &RgbaImage, path: &Path) -> Result<(), String> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    std::fs::write(path, png(img)?).map_err(|e| format!("{}: {e}", path.display()))
}

/// Saves with a dated name that doesn't overwrite an earlier one.
pub fn save_default(img: &RgbaImage) -> Result<PathBuf, String> {
    let dir = screenshot_dir();
    let base = file_name();
    let mut path = dir.join(&base);
    let mut n = 2;
    while path.exists() {
        path = dir.join(base.replace(".png", &format!("_{n}.png")));
        n += 1;
    }
    save(img, &path)?;
    Ok(path)
}

/// Starts a detached Oxishot that hands the picture to anything pasting it,
/// until something else is copied.
pub fn copy(img: &RgbaImage) -> Result<(), String> {
    let data = png(img)?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut child = Command::new(exe).arg("--serve-clipboard").stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::inherit()).process_group(0).spawn().map_err(|e| e.to_string())?;
    child.stdin.take().ok_or("no pipe")?.write_all(&data).map_err(|e| e.to_string())?;
    Ok(())
}

/// The background side of `copy`: reads the PNG from stdin and serves it.
pub fn serve_clipboard() -> Result<(), String> {
    use std::io::Read;
    use wl_clipboard_rs::copy::{MimeType, Options, Source};
    let mut data = vec![];
    std::io::stdin().read_to_end(&mut data).map_err(|e| e.to_string())?;
    if data.is_empty() {
        return Err("nothing to copy".into());
    }
    let mut o = Options::new();
    o.foreground(true);
    o.copy(Source::Bytes(data.into_boxed_slice()), MimeType::Specific("image/png".into())).map_err(|e| e.to_string())
}

/// Opens the picture in a small always-on-top window of its own process.
pub fn pin(img: &RgbaImage) -> Result<(), String> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let path = dir.join(format!("oxishot-pin-{}-{}.png", std::process::id(), chrono::Local::now().format("%H%M%S%3f")));
    save(img, &path)?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    Command::new(exe).arg("--pin").arg(&path).stdin(Stdio::null()).process_group(0).spawn().map_err(|e| e.to_string())?;
    Ok(())
}

/// A desktop notification through the notification daemon (dunst, mako…).
pub fn notify(summary: &str, body: &str, image: Option<&Path>) {
    let mut c = Command::new("notify-send");
    c.args(["-a", "Oxishot", "-t", "5000"]);
    if let Some(p) = image {
        c.arg("-i").arg(p);
    }
    c.arg(summary).arg(body).stdout(Stdio::null()).stderr(Stdio::null());
    if c.spawn().is_err() {
        eprintln!("oxishot: {summary}: {body}");
    }
}
