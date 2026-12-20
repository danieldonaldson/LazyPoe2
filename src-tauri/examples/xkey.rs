//! Dev tool (Linux): presses keys through XTest, like a keyboard would for X (XWayland) clients.
//! wtype can't be used for this: XWayland misreads its keymap.
//!
//!     cargo run --example xkey -- alt+v        # Alt down, V down/up, Alt up
//!     cargo run --example xkey -- ctrl+c
//!     cargo run --example xkey -- down alt     # only presses (or `up alt`: only releases)

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{self, ConnectionExt as _};
use x11rb::protocol::xtest::ConnectionExt as _;

fn keysym(name: &str) -> u32 {
    match name {
        "alt" => 0xffe9,
        "ctrl" => 0xffe3,
        "shift" => 0xffe1,
        "esc" => 0xff1b,
        "enter" => 0xff0d,
        s if s.len() == 1 => s.chars().next().unwrap().to_ascii_lowercase() as u32,
        s if s.starts_with('f') => 0xffbe + s[1..].parse::<u32>().unwrap() - 1,
        s => panic!("unknown key {s}"),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (only, combo) = match args.as_slice() {
        [mode, key] if mode == "down" || mode == "up" => (Some(mode.clone()), key.clone()),
        [combo] => (None, combo.clone()),
        _ => panic!("usage: xkey alt+v | xkey down alt | xkey up alt"),
    };
    let (conn, screen) = x11rb::connect(None).unwrap();
    let root = conn.setup().roots[screen].root;
    let (min, max) = (conn.setup().min_keycode, conn.setup().max_keycode);
    let map = conn.get_keyboard_mapping(min, max - min + 1).unwrap().reply().unwrap();
    let per = map.keysyms_per_keycode as usize;
    let code = |sym: u32| min + map.keysyms.chunks(per).position(|c| c.contains(&sym)).expect("no keycode") as u8;
    let keys: Vec<u8> = combo.split('+').map(|k| code(keysym(k))).collect();
    let fake = |kind, key| {
        conn.xtest_fake_input(kind, key, x11rb::CURRENT_TIME, root, 0, 0, 0).unwrap();
        conn.flush().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(30));
    };
    if only.as_deref() != Some("up") {
        for &k in &keys {
            fake(xproto::KEY_PRESS_EVENT, k);
        }
    }
    if only.as_deref() != Some("down") {
        for &k in keys.iter().rev() {
            fake(xproto::KEY_RELEASE_EVENT, k);
        }
    }
    conn.get_input_focus().unwrap().reply().unwrap();
}
