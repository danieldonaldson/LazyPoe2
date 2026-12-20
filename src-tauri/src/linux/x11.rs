//! X11 through XWayland: Path of Exile 2 runs in Proton as an X client, so the X server is where
//! its keyboard lives. Used for the state of keys and mouse buttons (while the game is in front),
//! sending the game's own copy shortcut (XTest), and noticing that the clipboard changed
//! (XFixes) without reading it.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xfixes::{ConnectionExt as _, SelectionEventMask};
use x11rb::protocol::xproto::{self, ConnectionExt as _, KeyButMask, Keycode, Keysym, Window};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

struct X {
    conn: RustConnection,
    root: Window,
    min_keycode: Keycode,
    per_keycode: usize,
    keysyms: Vec<Keysym>,
}

static X: OnceLock<Option<Mutex<X>>> = OnceLock::new();

fn with_x<R>(f: impl FnOnce(&X) -> Option<R>) -> Option<R> {
    let x = X.get_or_init(|| match connect() {
        Ok(x) => Some(Mutex::new(x)),
        Err(e) => {
            crate::log::line(format!("X11 (XWayland) unavailable: {e}. Keys can't be read or sent to the game."));
            None
        }
    });
    let guard = x.as_ref()?.lock().unwrap_or_else(|e| e.into_inner());
    f(&guard)
}

fn connect() -> Result<X, String> {
    let (conn, screen) = RustConnection::connect(None).map_err(|e| e.to_string())?;
    let root = conn.setup().roots[screen].root;
    let (min, max) = (conn.setup().min_keycode, conn.setup().max_keycode);
    let mapping = conn
        .get_keyboard_mapping(min, max - min + 1)
        .map_err(|e| e.to_string())?
        .reply()
        .map_err(|e| e.to_string())?;
    conn.xtest_get_version(2, 2).map_err(|e| e.to_string())?.reply().map_err(|e| format!("no XTest: {e}"))?;
    Ok(X { conn, root, min_keycode: min, per_keycode: mapping.keysyms_per_keycode as usize, keysyms: mapping.keysyms })
}

impl X {
    fn keycodes(&self, keysym: Keysym) -> Vec<Keycode> {
        self.keysyms
            .chunks(self.per_keycode.max(1))
            .enumerate()
            .filter(|(_, syms)| syms.contains(&keysym))
            .map(|(i, _)| self.min_keycode + i as u8)
            .collect()
    }
}

/// X keysyms for a Windows virtual-key code (what the settings store), both sides for modifiers.
fn keysyms(vk: u16) -> Vec<Keysym> {
    match vk {
        0x41..=0x5A => vec![vk as u32 + 0x20], // A–Z: the lowercase keysym
        0x30..=0x39 => vec![vk as u32],
        0x70..=0x87 => vec![0xffbe + (vk as u32 - 0x70)], // F1–F24
        0x60..=0x69 => vec![0xffb0 + (vk as u32 - 0x60)], // numpad 0–9
        0x10 => vec![0xffe1, 0xffe2],
        0x11 => vec![0xffe3, 0xffe4],
        0x12 => vec![0xffe9, 0xffea, 0xfe03],
        0xA0 => vec![0xffe1],
        0xA1 => vec![0xffe2],
        0xA2 => vec![0xffe3],
        0xA3 => vec![0xffe4],
        0xA4 => vec![0xffe9],
        0xA5 => vec![0xffea, 0xfe03],
        0x08 => vec![0xff08],
        0x09 => vec![0xff09],
        0x0D => vec![0xff0d],
        0x13 => vec![0xff13],
        0x14 => vec![0xffe5],
        0x1B => vec![0xff1b],
        0x20 => vec![0x20],
        0x21 => vec![0xff55],
        0x22 => vec![0xff56],
        0x23 => vec![0xff57],
        0x24 => vec![0xff50],
        0x25 => vec![0xff51],
        0x26 => vec![0xff52],
        0x27 => vec![0xff53],
        0x28 => vec![0xff54],
        0x2D => vec![0xff63],
        0x2E => vec![0xffff],
        0x6A => vec![0xffaa],
        0x6B => vec![0xffab],
        0x6D => vec![0xffad],
        0x6E => vec![0xffae],
        0x6F => vec![0xffaf],
        0xBA => vec![0x3b],
        0xBB => vec![0x3d],
        0xBC => vec![0x2c],
        0xBD => vec![0x2d],
        0xBE => vec![0x2e],
        0xBF => vec![0x2f],
        0xC0 => vec![0x60],
        0xDB => vec![0x5b],
        0xDC => vec![0x5c],
        0xDD => vec![0x5d],
        0xDE => vec![0x27],
        _ => Vec::new(),
    }
}

/// True while the key (a Windows virtual-key code) is held. Mouse buttons 1–3 included.
/// X only knows the keyboard while one of its windows (the game) has the focus.
pub fn is_down(vk: u16) -> bool {
    with_x(|x| {
        let button = match vk {
            0x01 => Some(KeyButMask::BUTTON1),
            0x02 => Some(KeyButMask::BUTTON3),
            0x04 => Some(KeyButMask::BUTTON2),
            _ => None,
        };
        if let Some(button) = button {
            let pointer = x.conn.query_pointer(x.root).ok()?.reply().ok()?;
            return Some(u16::from(pointer.mask) & u16::from(button) != 0);
        }
        let keymap = x.conn.query_keymap().ok()?.reply().ok()?.keys;
        Some(keysyms(vk).into_iter().flat_map(|s| x.keycodes(s)).any(|k| keymap[k as usize / 8] & (1 << (k % 8)) != 0))
    })
    .unwrap_or(false)
}

/// Presses (or releases) a key, as the keyboard would, for the window in front.
pub fn send_key(vk: u16, up: bool) -> bool {
    with_x(|x| {
        let code = keysyms(vk).into_iter().flat_map(|s| x.keycodes(s)).next()?;
        let kind = if up { xproto::KEY_RELEASE_EVENT } else { xproto::KEY_PRESS_EVENT };
        x.conn.xtest_fake_input(kind, code, x11rb::CURRENT_TIME, x.root, 0, 0, 0).ok()?;
        x.conn.flush().ok()?;
        Some(())
    })
    .is_some()
}

/// Goes up each time something is put on the clipboard (like Windows' clipboard sequence number).
static CLIPBOARD_SEQUENCE: AtomicU32 = AtomicU32::new(0);
static WATCHING: OnceLock<bool> = OnceLock::new();

pub fn clipboard_sequence() -> Option<u32> {
    WATCHING.get_or_init(start_clipboard_watch).then(|| CLIPBOARD_SEQUENCE.load(Ordering::SeqCst))
}

fn start_clipboard_watch() -> bool {
    let setup = || -> Result<RustConnection, String> {
        let (conn, screen) = RustConnection::connect(None).map_err(|e| e.to_string())?;
        let root = conn.setup().roots[screen].root;
        conn.xfixes_query_version(5, 0).map_err(|e| e.to_string())?.reply().map_err(|e| e.to_string())?;
        let clipboard = conn.intern_atom(false, b"CLIPBOARD").map_err(|e| e.to_string())?.reply().map_err(|e| e.to_string())?.atom;
        conn.xfixes_select_selection_input(root, clipboard, SelectionEventMask::SET_SELECTION_OWNER)
            .map_err(|e| e.to_string())?;
        conn.flush().map_err(|e| e.to_string())?;
        Ok(conn)
    };
    match setup() {
        Ok(conn) => {
            std::thread::spawn(move || {
                loop {
                    match conn.wait_for_event() {
                        Ok(Event::XfixesSelectionNotify(_)) => {
                            CLIPBOARD_SEQUENCE.fetch_add(1, Ordering::SeqCst);
                        }
                        Ok(_) => {}
                        Err(_) => {
                            std::thread::sleep(Duration::from_secs(1));
                        }
                    }
                }
            });
            true
        }
        Err(e) => {
            crate::log::line(format!("Clipboard watch (XFixes) unavailable: {e}"));
            false
        }
    }
}

/// True when this key code is one of the vk's keys (both sides for modifiers).
pub fn vk_has_keycode(vk: u16, keycode: u8) -> bool {
    with_x(|x| Some(keysyms(vk).into_iter().any(|s| x.keycodes(s).contains(&keycode)))).unwrap_or(false)
}

/// Calls `on_release` with the key code of each key the keyboard itself releases (XInput2 raw
/// events; XTest's own events, LazyPoe2's included, are left out). Only what X sees: while one
/// of its windows (the game) has the focus. Returns false when it can't watch.
pub fn watch_physical_releases(on_release: impl Fn(u8) + Send + 'static) -> bool {
    use x11rb::protocol::xinput::{self, ConnectionExt as _, XIEventMask};
    let setup = || -> Result<(RustConnection, Vec<u16>), String> {
        let (conn, screen) = RustConnection::connect(None).map_err(|e| e.to_string())?;
        let root = conn.setup().roots[screen].root;
        conn.xinput_xi_query_version(2, 2).map_err(|e| e.to_string())?.reply().map_err(|e| e.to_string())?;
        // The XTest devices: their events are injected, not typed.
        let devices = conn.xinput_xi_query_device(xinput::Device::ALL).map_err(|e| e.to_string())?.reply().map_err(|e| e.to_string())?;
        let xtest: Vec<u16> = devices
            .infos
            .iter()
            .filter(|d| String::from_utf8_lossy(&d.name).contains("XTEST"))
            .map(|d| d.deviceid)
            .collect();
        let mask = xinput::EventMask { deviceid: xinput::Device::ALL_MASTER.into(), mask: vec![XIEventMask::RAW_KEY_RELEASE] };
        conn.xinput_xi_select_events(root, &[mask]).map_err(|e| e.to_string())?;
        conn.flush().map_err(|e| e.to_string())?;
        Ok((conn, xtest))
    };
    match setup() {
        Ok((conn, xtest)) => {
            std::thread::spawn(move || loop {
                match conn.wait_for_event() {
                    Ok(Event::XinputRawKeyRelease(e)) if !xtest.contains(&e.sourceid) => on_release(e.detail as u8),
                    Ok(_) => {}
                    Err(_) => std::thread::sleep(Duration::from_secs(1)),
                }
            });
            true
        }
        Err(e) => {
            crate::log::line(format!("Key release watch (XInput2) unavailable: {e}"));
            false
        }
    }
}
