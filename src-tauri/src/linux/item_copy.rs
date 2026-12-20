//! Copies the hovered item's text from Path of Exile 2 (Linux).
//!
//! Same rule as on Windows: one key press makes one in-game action (the game's own Ctrl+C,
//! sent through XTest), and the clipboard is read once. Whether the game copied is told by the
//! X clipboard's owner changing (XFixes), which doesn't read the clipboard.

use std::thread::sleep;
use std::time::{Duration, Instant};

use crate::linux::x11;
use crate::win::{VK_C, VK_CONTROL, VK_MENU, VK_SHIFT, VIRTUAL_KEY, is_key_down};

const COPY_TIMEOUT: Duration = Duration::from_millis(1000);
const SEQUENCE_POLL: Duration = Duration::from_millis(10);
const SETTLE: Duration = Duration::from_millis(60);

/// Time between the injected key events (see the Windows version: the game reads the keyboard
/// once per frame and could miss a release otherwise).
pub(crate) const KEY_GAP: Duration = Duration::from_millis(25);

pub fn copy_hovered_item(shortcut_keys: &[u16]) -> Result<String, String> {
    let sequence = || x11::clipboard_sequence().ok_or("The clipboard can't be watched (no XWayland?)".to_string());
    let before = sequence()?;

    crate::hotkeys::forget_released_keys();
    release_held(shortcut_keys);
    send_copy();

    let started = Instant::now();
    let mut seen = sequence()?;
    while seen == before {
        if started.elapsed() > COPY_TIMEOUT {
            crate::log::line(format!("Mod check: the game copied nothing in {} ms.", COPY_TIMEOUT.as_millis()));
            return Err("No item text on the clipboard (is the cursor over an item?)".to_string());
        }
        sleep(SEQUENCE_POLL);
        seen = sequence()?;
    }
    let mut still = Instant::now();
    while still.elapsed() < SETTLE && started.elapsed() < COPY_TIMEOUT * 2 {
        sleep(SEQUENCE_POLL);
        let now = sequence()?;
        if now != seen {
            seen = now;
            still = Instant::now();
        }
    }

    // The one read of this key press.
    let text = arboard::Clipboard::new().and_then(|mut c| c.get_text()).map_err(|e| format!("The clipboard couldn't be read ({e})"))?;
    let text = text.replace("\r\n", "\n");
    if text.starts_with("Item Class:") || text.starts_with("Classe d") {
        crate::log::line(format!("Mod check: copied in {} ms ({} lines).", started.elapsed().as_millis(), text.lines().count()));
        Ok(text)
    } else {
        Err(format!("The game copied something that isn't an item's text ({} characters)", text.chars().count()))
    }
}

fn release_held(keys: &[u16]) {
    for &vk in keys {
        if is_key_down(VIRTUAL_KEY(vk)) {
            crate::hotkeys::released_by_copy(vk);
            x11::send_key(vk, true);
        }
    }
}

/// Ctrl+C once; Alt and Shift still held from the shortcut are released first.
fn send_copy() {
    let ctrl_held = is_key_down(VK_CONTROL);
    let mut events: Vec<(VIRTUAL_KEY, bool)> = Vec::new();
    for vk in [VK_SHIFT, VK_MENU] {
        if is_key_down(vk) {
            crate::hotkeys::released_by_copy(vk.0);
            events.push((vk, true));
        }
    }
    if !ctrl_held {
        events.push((VK_CONTROL, false));
    }
    events.push((VK_C, false));
    events.push((VK_C, true));
    if !ctrl_held {
        events.push((VK_CONTROL, true));
    }
    send(&events, KEY_GAP);
}

/// Sends key events, `gap` apart.
pub(crate) fn send(events: &[(VIRTUAL_KEY, bool)], gap: Duration) -> usize {
    let mut sent = 0;
    for (i, &(vk, up)) in events.iter().enumerate() {
        if i > 0 && !gap.is_zero() {
            sleep(gap);
        }
        sent += usize::from(x11::send_key(vk.0, up));
    }
    sent
}
