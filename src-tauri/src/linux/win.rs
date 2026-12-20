//! Linux (Hyprland) counterpart of win.rs: game window lookup, cursor, keys and window
//! rectangles. Coordinates are Hyprland layout pixels (logical), for every window alike.

#![allow(clippy::upper_case_acronyms, non_camel_case_types)]

use tauri::WebviewWindow;

use super::{hypr, x11};

/// A screen rectangle (layout pixels).
#[derive(Clone, Copy, Debug)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

/// Win32-style edges, as the shared code expects them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RECT {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// A Windows virtual-key code (the unit of the saved shortcuts).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VIRTUAL_KEY(pub u16);
pub const VK_LBUTTON: VIRTUAL_KEY = VIRTUAL_KEY(0x01);
pub const VK_RBUTTON: VIRTUAL_KEY = VIRTUAL_KEY(0x02);
pub const VK_RETURN: VIRTUAL_KEY = VIRTUAL_KEY(0x0D);
pub const VK_SHIFT: VIRTUAL_KEY = VIRTUAL_KEY(0x10);
pub const VK_CONTROL: VIRTUAL_KEY = VIRTUAL_KEY(0x11);
pub const VK_MENU: VIRTUAL_KEY = VIRTUAL_KEY(0x12);
pub const VK_C: VIRTUAL_KEY = VIRTUAL_KEY(0x43);
pub const VK_V: VIRTUAL_KEY = VIRTUAL_KEY(0x56);

/// The game window's handle (its Hyprland address as a number): `.0` as on Windows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HWND(pub isize);

/// Steam's app id for Path of Exile 2 (Proton windows are classed steam_app_<id>).
const STEAM_CLASS: &str = "steam_app_2694490";
const TITLE: &str = "Path of Exile 2";

fn is_game(c: &hypr::Client) -> bool {
    c.mapped && (c.title == TITLE || (c.class == STEAM_CLASS && !c.title.is_empty()))
}

fn game_client() -> Option<hypr::Client> {
    hypr::clients().into_iter().find(is_game)
}

pub fn find_game_window() -> Option<HWND> {
    let game = game_client()?;
    if !game.xwayland {
        // Keys go through X11: a game on Wayland (PROTON_ENABLE_WAYLAND) can't be reached.
        static WARNED: std::sync::Once = std::sync::Once::new();
        WARNED.call_once(|| crate::log::line("The game runs as a native Wayland window: keys can't reach it. Start it without PROTON_ENABLE_WAYLAND."));
    }
    Some(HWND(game.id()))
}

/// The window in front (its address as a number), 0 when none.
pub fn foreground() -> isize {
    hypr::active_window().map(|c| c.id()).unwrap_or(0)
}

pub fn is_game_focused() -> bool {
    hypr::active_window().is_some_and(|c| is_game(&c))
}

/// The game window's area on screen (no decorations: it is the client area).
pub fn game_client_rect() -> Option<Rect> {
    let c = game_client()?;
    Some(Rect { left: c.at[0], top: c.at[1], width: c.size[0], height: c.size[1] })
}

fn rect_of(c: &hypr::Client) -> RECT {
    RECT { left: c.at[0], top: c.at[1], right: c.at[0] + c.size[0], bottom: c.at[1] + c.size[1] }
}

/// Outer rectangle of a window, on screen.
pub fn window_rect(id: isize) -> RECT {
    hypr::clients().iter().find(|c| c.id() == id).map(rect_of).unwrap_or_default()
}

pub fn cursor_pos() -> (i32, i32) {
    hypr::cursor_pos().unwrap_or((0, 0))
}

/// Bounds of the screen the point is on (the nearest one otherwise).
pub fn monitor_rect(x: i32, y: i32) -> RECT {
    let rects: Vec<RECT> = hypr::monitors()
        .iter()
        .map(|m| {
            let (w, h) = m.logical_size();
            RECT { left: m.x, top: m.y, right: m.x + w, bottom: m.y + h }
        })
        .collect();
    let distance = |r: &RECT| {
        let dx = (r.left - x).max(0).max(x - (r.right - 1));
        let dy = (r.top - y).max(0).max(y - (r.bottom - 1));
        dx.max(0) as i64 + dy.max(0) as i64
    };
    rects.into_iter().min_by_key(distance).unwrap_or_default()
}

/// True while a key or mouse button is held down (known while the game is in front).
pub fn is_key_down(vk: VIRTUAL_KEY) -> bool {
    x11::is_down(vk.0)
}

/// A window of this application is in front.
pub fn foreground_is_ours() -> bool {
    hypr::active_window().is_some_and(|c| c.pid == std::process::id() as i64)
}

// ---- LazyPoe2's own windows ----------------------------------------------

/// This app's window, as Hyprland knows it (matched by process and title).
pub fn client_of(window: &WebviewWindow) -> Option<hypr::Client> {
    let title = window.title().ok()?;
    let pid = std::process::id() as i64;
    hypr::clients().into_iter().find(|c| c.pid == pid && c.title == title)
}

pub fn window_id(window: &WebviewWindow) -> Option<isize> {
    client_of(window).map(|c| c.id())
}

/// Shown on top of the game without taking the keyboard (the window rules see to that), then
/// put at this place and size (layout pixels): a Wayland window can't place itself.
/// Returns at once: the window maps on the main thread, which may be the caller's.
pub fn show_at(window: &WebviewWindow, x: i32, y: i32, width: i32, height: i32) {
    let _ = window.show();
    let window = window.clone();
    std::thread::spawn(move || {
        // The compositor knows the window once it is mapped.
        for _ in 0..100 {
            if let Some(c) = client_of(&window).filter(|c| c.mapped) {
                if (c.at, c.size) != ([x, y], [width, height]) {
                    hypr::place(&c.address, x, y, width, height);
                }
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        crate::debug::line(format!("[overlay] {} not seen by Hyprland: not placed", window.label()));
    });
}

/// Resizes a shown window, keeping its place.
pub fn resize(window: &WebviewWindow, width: i32, height: i32) {
    if let Some(c) = client_of(window) {
        hypr::place(&c.address, c.at[0], c.at[1], width, height);
    }
}

pub fn focus_window(id: isize) {
    hypr::focus(&format!("0x{id:x}"));
}
