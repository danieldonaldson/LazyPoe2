//! Chat commands (Linux): Enter, paste the command, Enter. Off by default, as on Windows (it is
//! not "one key press = one action"); the user's clipboard text is put back afterwards.

use std::thread::sleep;
use std::time::Duration;

use std::sync::{Mutex, OnceLock};

use crate::linux::item_copy::send as send_keys;
use crate::win::{VK_CONTROL, VK_MENU, VK_RETURN, VK_SHIFT, VK_V, is_key_down};

const PASTE_DELAY: Duration = Duration::from_millis(150);
/// A few milliseconds between events: XWayland delivers them in order either way.
const GAP: Duration = Duration::from_millis(5);

pub fn send_command(command: &str) -> Result<(), String> {
    // Kept for the app's lifetime: on X11 the text put on the clipboard lives as long as its owner.
    static CLIPBOARD: OnceLock<Option<Mutex<arboard::Clipboard>>> = OnceLock::new();
    let clipboard = CLIPBOARD.get_or_init(|| arboard::Clipboard::new().ok().map(Mutex::new));
    let mut clipboard = clipboard.as_ref().ok_or("Clipboard is busy")?.lock().unwrap_or_else(|e| e.into_inner());
    let previous = clipboard.get_text().ok();
    clipboard.set_text(command).map_err(|_| "Could not write the chat command to the clipboard".to_string())?;

    let mut events = Vec::new();
    for vk in [VK_CONTROL, VK_MENU, VK_SHIFT] {
        if is_key_down(vk) {
            events.push((vk, true));
        }
    }
    events.extend([
        (VK_RETURN, false),
        (VK_RETURN, true),
        (VK_CONTROL, false),
        (VK_V, false),
        (VK_V, true),
        (VK_CONTROL, true),
        (VK_RETURN, false),
        (VK_RETURN, true),
    ]);
    let sent = send_keys(&events, GAP);
    sleep(PASTE_DELAY);
    if let Some(previous) = previous
        && clipboard.get_text().is_ok_and(|now| now == command)
    {
        let _ = clipboard.set_text(previous);
    }
    if sent != events.len() {
        return Err(format!("{sent} of {} key events sent", events.len()));
    }
    Ok(())
}

pub use send_command as send;
