//! One editor window for every capture: the open editor listens on a socket
//! in the user's runtime folder (only this user can open it), and a new
//! capture with `--edit` hands its picture over to become a new tab instead
//! of opening a second window.

use eframe::egui;
use image::RgbaImage;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

const MAGIC: &str = "OXISHOT1";
/// Larger than any desktop, smaller than a mistake.
const MAX_SIDE: u32 = 32768;

pub fn socket() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()).map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("oxishot-editor.sock")
}

/// Gives the picture to an editor that's already open. False when there's none
/// (or it didn't take it), so the caller opens its own window.
pub fn hand_over(img: &RgbaImage, scale: f32) -> bool {
    let Ok(mut s) = UnixStream::connect(socket()) else { return false };
    s.set_write_timeout(Some(Duration::from_secs(5))).ok();
    s.set_read_timeout(Some(Duration::from_secs(5))).ok();
    let head = format!("{MAGIC} {} {} {scale}\n", img.width(), img.height());
    if s.write_all(head.as_bytes()).and_then(|_| s.write_all(img.as_raw())).and_then(|_| s.flush()).is_err() {
        return false;
    }
    let mut ack = String::new();
    BufReader::new(s).read_line(&mut ack).is_ok() && ack.trim() == "ok"
}

fn read_one(s: UnixStream) -> Option<(RgbaImage, f32)> {
    s.set_read_timeout(Some(Duration::from_secs(5))).ok();
    let mut r = BufReader::new(s.try_clone().ok()?);
    let mut head = String::new();
    r.read_line(&mut head).ok()?;
    let mut it = head.split_whitespace();
    if it.next()? != MAGIC {
        return None;
    }
    let w: u32 = it.next()?.parse().ok()?;
    let h: u32 = it.next()?.parse().ok()?;
    let scale: f32 = it.next()?.parse().ok().filter(|s: &f32| s.is_finite() && *s > 0.0)?;
    if w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE {
        return None;
    }
    let mut data = vec![0u8; (w as usize) * (h as usize) * 4];
    r.read_exact(&mut data).ok()?;
    let img = RgbaImage::from_raw(w, h, data)?;
    (&s).write_all(b"ok\n").ok();
    Some((img, scale.min(8.0)))
}

/// Removes the socket when the editor closes.
pub struct Listening(PathBuf);

impl Drop for Listening {
    fn drop(&mut self) {
        std::fs::remove_file(&self.0).ok();
    }
}

/// Starts taking pictures from later captures. None if another editor already does.
pub fn listen(ctx: &egui::Context) -> Option<(Listening, Receiver<(RgbaImage, f32)>)> {
    let path = socket();
    // Only a socket left behind by an editor that's gone is replaced.
    if UnixStream::connect(&path).is_ok() {
        return None;
    }
    std::fs::remove_file(&path).ok();
    let l = UnixListener::bind(&path).ok()?;
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).ok();
    let (tx, rx) = channel();
    let ctx = ctx.clone();
    std::thread::Builder::new()
        .name("oxishot-tabs".into())
        .spawn(move || {
            for s in l.incoming().flatten() {
                if let Some(pic) = read_one(s) {
                    if tx.send(pic).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                }
            }
        })
        .ok()?;
    Some((Listening(path), rx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_come_through_whole() {
        let (a, b) = UnixStream::pair().unwrap();
        let img = RgbaImage::from_fn(7, 3, |x, y| image::Rgba([x as u8, y as u8, 9, 255]));
        let sent = img.clone();
        let t = std::thread::spawn(move || {
            let mut a = a;
            a.write_all(format!("{MAGIC} 7 3 1.25\n").as_bytes()).unwrap();
            a.write_all(sent.as_raw()).unwrap();
            let mut ack = String::new();
            BufReader::new(a).read_line(&mut ack).unwrap();
            ack
        });
        let (got, scale) = read_one(b).unwrap();
        assert_eq!((got, scale), (img, 1.25));
        assert_eq!(t.join().unwrap().trim(), "ok");
        // Nonsense is refused.
        let (mut a, b) = UnixStream::pair().unwrap();
        a.write_all(b"OXISHOT1 0 99999999 1\n").unwrap();
        assert!(read_one(b).is_none());
    }
}
