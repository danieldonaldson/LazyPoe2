//! Hyprland IPC: the compositor's own socket, for window, cursor and monitor queries, and for
//! placing LazyPoe2's own windows (a Wayland client can't move itself).

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use serde::Deserialize;

fn socket() -> Option<PathBuf> {
    let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok()?;
    let runtime = std::env::var("XDG_RUNTIME_DIR").ok()?;
    Some(PathBuf::from(runtime).join("hypr").join(sig).join(".socket.sock"))
}

/// Sends one request and returns the reply.
pub fn request(command: &str) -> Option<String> {
    let mut stream = UnixStream::connect(socket()?).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    stream.write_all(command.as_bytes()).ok()?;
    let mut reply = String::new();
    stream.read_to_string(&mut reply).ok()?;
    Some(reply)
}

fn json<T: for<'de> Deserialize<'de>>(command: &str) -> Option<T> {
    serde_json::from_str(&request(&format!("j/{command}"))?).ok()
}

/// Runs a Lua snippet in the compositor (rules, dispatchers).
pub fn eval(lua: &str) -> bool {
    let ok = request(&format!("eval {lua}")).is_some_and(|r| r.trim() == "ok");
    if !ok {
        crate::debug::line(format!("[hyprland] eval failed: {lua}"));
    }
    ok
}

#[derive(Clone, Debug, Deserialize)]
pub struct Client {
    pub address: String,
    #[serde(default)]
    pub mapped: bool,
    pub at: [i32; 2],
    pub size: [i32; 2],
    #[serde(default)]
    pub class: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub pid: i64,
    #[serde(default)]
    pub xwayland: bool,
}

impl Client {
    /// The address as a number: LazyPoe2's "window handle" on Linux.
    pub fn id(&self) -> isize {
        isize::from_str_radix(self.address.trim_start_matches("0x"), 16).unwrap_or(0)
    }
}

pub fn active_window() -> Option<Client> {
    // An empty object when nothing is focused: fails to parse, giving None.
    json("activewindow")
}

pub fn clients() -> Vec<Client> {
    json("clients").unwrap_or_default()
}

#[derive(Deserialize)]
struct CursorPos {
    x: i32,
    y: i32,
}

pub fn cursor_pos() -> Option<(i32, i32)> {
    json::<CursorPos>("cursorpos").map(|c| (c.x, c.y))
}

#[derive(Clone, Debug, Deserialize)]
pub struct Monitor {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub scale: f64,
    #[serde(default)]
    pub transform: i32,
}

impl Monitor {
    /// Size in layout (logical) pixels, the unit of every other coordinate here.
    pub fn logical_size(&self) -> (i32, i32) {
        let (w, h) = ((self.width as f64 / self.scale).round() as i32, (self.height as f64 / self.scale).round() as i32);
        if self.transform % 2 == 1 { (h, w) } else { (w, h) }
    }
}

pub fn monitors() -> Vec<Monitor> {
    json("monitors").unwrap_or_default()
}

pub fn version() -> Option<String> {
    #[derive(Deserialize)]
    struct Version {
        tag: String,
    }
    json::<Version>("version").map(|v| v.tag)
}

/// A Lua string literal.
pub fn lua_str(s: &str) -> String {
    format!("{s:?}")
}

/// Moves and resizes a floating window (layout pixels).
pub fn place(address: &str, x: i32, y: i32, width: i32, height: i32) {
    let w = lua_str(&format!("address:{address}"));
    eval(&format!(
        "hl.dispatch(hl.dsp.window.resize({{ window = {w}, x = {width}, y = {height} }})) \
         hl.dispatch(hl.dsp.window.move({{ window = {w}, x = {x}, y = {y} }}))"
    ));
}

pub fn focus(address: &str) {
    let w = lua_str(&format!("address:{address}"));
    eval(&format!("hl.dispatch(hl.dsp.focus({{ window = {w} }}))"));
}

/// Rules for LazyPoe2's overlay windows: floating, on top of everything (the game included,
/// even fullscreen), never taking the keyboard, no border, shadow, blur or animation.
/// Set at runtime so nothing has to be added to the user's Hyprland config.
pub fn install_rules() {
    let common = "float = true, pin = true, no_initial_focus = true, border_size = 0, rounding = 0, \
                  no_shadow = true, no_blur = true, no_dim = true, no_anim = true, decorate = false";
    let ok = eval(&format!(
        "hl.window_rule({{ name = \"lazypoe2-overlay\", match = {{ title = \"^LazyPoe2 Overlay.*$\" }}, {common}, no_focus = true }}) \
         hl.window_rule({{ name = \"lazypoe2-labels\", match = {{ title = \"^LazyPoe2 Labels$\" }}, {common}, no_focus = true }})"
    ));
    crate::log::line(if ok { "Hyprland window rules installed." } else { "Hyprland window rules could NOT be installed." });
}
