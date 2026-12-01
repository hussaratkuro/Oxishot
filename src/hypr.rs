//! Hyprland's own socket: where the windows are (for snapping and window
//! captures), which monitor has focus, and asking it to pin a window. No
//! `hyprctl` needed. Elsewhere every answer is just empty.

use crate::geom::R;
use serde_json::Value;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

fn socket() -> Option<std::path::PathBuf> {
    let sig = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?;
    let run = std::env::var_os("XDG_RUNTIME_DIR")?;
    Some(std::path::Path::new(&run).join("hypr").join(sig).join(".socket.sock"))
}

pub fn request(cmd: &str) -> Option<String> {
    let mut s = UnixStream::connect(socket()?).ok()?;
    s.set_read_timeout(Some(Duration::from_millis(500))).ok();
    s.write_all(cmd.as_bytes()).ok()?;
    let mut out = String::new();
    s.read_to_string(&mut out).ok()?;
    Some(out)
}

fn json(cmd: &str) -> Value {
    request(&format!("j/{cmd}")).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null)
}

fn rect(v: &Value) -> Option<R> {
    let n = |a: &Value, i: usize| a.get(i).and_then(Value::as_f64);
    let (at, size) = (&v["at"], &v["size"]);
    let r = R::new(n(at, 0)?, n(at, 1)?, n(size, 0)?, n(size, 1)?);
    (r.w > 0.0 && r.h > 0.0).then_some(r)
}

/// The windows showing now, topmost first: fullscreen, then floating, then
/// tiled, each most recently used first.
pub fn windows() -> Vec<R> {
    visible(&json("monitors"), &json("clients"))
}

fn visible(monitors: &Value, clients: &Value) -> Vec<R> {
    let shown: Vec<i64> = monitors.as_array().into_iter().flatten().flat_map(|m| [m["activeWorkspace"]["id"].as_i64(), m["specialWorkspace"]["id"].as_i64().filter(|&i| i != 0)]).flatten().collect();
    let mut wins: Vec<(i64, i64, R)> = clients
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["mapped"].as_bool().unwrap_or(true) && !c["hidden"].as_bool().unwrap_or(false))
        .filter(|c| c["pinned"].as_bool().unwrap_or(false) || c["workspace"]["id"].as_i64().is_some_and(|w| shown.contains(&w)))
        .filter_map(|c| {
            let layer = if c["fullscreen"].as_i64().unwrap_or(0) > 0 { 0 } else if c["floating"].as_bool().unwrap_or(false) { 1 } else { 2 };
            Some((layer, c["focusHistoryID"].as_i64().unwrap_or(i64::MAX), rect(c)?))
        })
        .collect();
    wins.sort_by_key(|w| (w.0, w.1));
    wins.into_iter().map(|w| w.2).collect()
}

pub fn active_window() -> Option<R> {
    rect(&json("activewindow"))
}

pub fn focused_monitor() -> Option<String> {
    json("monitors").as_array()?.iter().find(|m| m["focused"].as_bool() == Some(true))?["name"].as_str().map(String::from)
}

/// The address of a window of this process, once it's mapped.
pub fn window_of(pid: u32) -> Option<String> {
    json("clients").as_array()?.iter().find(|c| c["pid"].as_u64() == Some(pid as u64))?["address"].as_str().map(String::from)
}

/// Runs a dispatcher. Hyprland 0.5x with a Lua config takes Lua; older ones
/// the classic words, which is tried when Lua is refused.
pub fn dispatch(lua: &str, classic: &str) {
    let ok = request(&format!("dispatch {lua}")).is_some_and(|r| r.trim() == "ok");
    if !ok {
        request(&format!("dispatch {classic}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_shown_windows_topmost_first() {
        let mons: Value = serde_json::from_str(r#"[{"name":"DP-1","activeWorkspace":{"id":1},"specialWorkspace":{"id":0}},{"name":"eDP-1","activeWorkspace":{"id":3},"specialWorkspace":{"id":-98}}]"#).unwrap();
        let clients: Value = serde_json::from_str(
            r#"[
            {"at":[0,0],"size":[100,100],"workspace":{"id":1},"floating":false,"focusHistoryID":0,"mapped":true,"hidden":false},
            {"at":[10,10],"size":[50,50],"workspace":{"id":1},"floating":true,"focusHistoryID":3,"mapped":true,"hidden":false},
            {"at":[20,20],"size":[50,50],"workspace":{"id":2},"floating":true,"focusHistoryID":1},
            {"at":[30,30],"size":[50,50],"workspace":{"id":-98},"floating":false,"focusHistoryID":5},
            {"at":[40,40],"size":[50,50],"workspace":{"id":7},"pinned":true,"floating":true,"focusHistoryID":2},
            {"at":[50,50],"size":[50,50],"workspace":{"id":1},"hidden":true}
        ]"#,
        )
        .unwrap();
        let w = visible(&mons, &clients);
        assert_eq!(w, vec![R::new(40.0, 40.0, 50.0, 50.0), R::new(10.0, 10.0, 50.0, 50.0), R::new(0.0, 0.0, 100.0, 100.0), R::new(30.0, 30.0, 50.0, 50.0)]);
    }
}
