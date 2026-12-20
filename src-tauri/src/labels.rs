//! Price labels drawn over the game, beside the lines a screen read found (the Runeshape
//! tome's runes…): a transparent window the mouse goes through, kept until those lines leave
//! the screen. Nothing is sent to the game.

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
static SESSION: AtomicU64 = AtomicU64::new(0);
pub fn begin_session() -> u64 { SESSION.fetch_add(1, Ordering::SeqCst) + 1 }
pub fn session_current(session: u64) -> bool { SESSION.load(Ordering::SeqCst) == session }
use tauri::{AppHandle, Emitter, Manager};
#[cfg(windows)]
use tauri::{PhysicalPosition, PhysicalSize, WebviewWindow};
#[cfg(windows)]
use windows::Win32::Foundation::HWND;
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GetWindowLongPtrW, HWND_TOPMOST, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TRANSPARENT,
};

use crate::{ocr, win};

pub const LABELS: &str = "labels";

/// One label: its text at the right of a line read, in screen pixels.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Label {
    pub x: i32,
    pub y: i32,
    pub height: i32,
    pub text: String,
    /// Greyed: a reward without a price ("no price").
    #[serde(default)]
    pub muted: bool,
    /// The note of a list read again by itself: a green "OCR ON" dot shows it's running.
    #[serde(default)]
    pub live: bool,
    /// The most expensive line of the list: drawn in the chosen colour.
    #[serde(default)]
    pub best: bool,
}

/// The screen area to read again, in screen pixels.
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Clone, Serialize)]
struct LabelsEvent {
    /// Positions relative to the labels window (the game's client area).
    labels: Vec<Label>,
    /// The lines' area, for the window to check they're still there; screen pixels.
    watch: Option<Area>,
    /// The names read, to find them again.
    names: Vec<String>,
}

#[cfg(windows)]
fn hwnd(window: &WebviewWindow) -> Option<HWND> {
    window.hwnd().ok().map(|h| HWND(h.0 as _))
}

/// Shows the labels over the game window, the mouse going through them.
#[tauri::command]
pub fn show_labels(app: AppHandle, labels: Vec<Label>, watch: Area, names: Vec<String>, session: u64) -> Result<(), String> {
    if !session_current(session) || !win::is_game_focused() { return Err("expired screen read".into()); }
    let reference = signature(&ocr::capture(win::Rect { left: watch.x, top: watch.y, width: watch.width, height: watch.height })?);
    let window = app.get_webview_window(LABELS).ok_or("labels window missing")?;
    let game = win::game_client_rect().ok_or("no game window")?;
    #[cfg(windows)]
    window.set_size(PhysicalSize::new(game.width, game.height)).map_err(|e| e.to_string())?;
    #[cfg(windows)]
    window.set_position(PhysicalPosition::new(game.left, game.top)).map_err(|e| e.to_string())?;
    let relative = labels.into_iter().map(|l| Label { x: l.x - game.left, y: l.y - game.top, ..l }).collect();
    let _ = app.emit_to(LABELS, "labels", LabelsEvent { labels: relative, watch: Some(watch), names });
    // Linux: the mouse goes through (an empty input region), the window rules keep it on top
    // and away from the keyboard; Hyprland places it.
    #[cfg(not(windows))]
    {
        let _ = window.set_ignore_cursor_events(true);
        win::show_at(&window, game.left, game.top, game.width, game.height);
    }
    #[cfg(windows)]
    let hwnd = hwnd(&window).ok_or("no labels window handle")?;
    // SAFETY: a live window handle of this app. Click-through (transparent to the mouse) and
    // never activated: the game keeps the focus and every click.
    #[cfg(windows)]
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let wanted = (WS_EX_NOACTIVATE.0 | WS_EX_TRANSPARENT.0 | WS_EX_LAYERED.0) as isize;
        if style & wanted != wanted {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style | wanted);
        }
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
    let watcher = app.clone();
    std::thread::spawn(move || {
        let mut changed = 0;
        while session_current(session) {
            std::thread::sleep(std::time::Duration::from_millis(250));
            if !session_current(session) { return; }
            let unchanged = win::is_game_focused() && ocr::capture(win::Rect { left: watch.x, top: watch.y, width: watch.width, height: watch.height })
                .map(|image| signature_difference(&reference, &signature(&image)) < 8.0).unwrap_or(false);
            changed = if unchanged { 0 } else { changed + 1 };
            if changed >= 2 && session_current(session) { hide_labels(watcher); return; }
        }
    });
    crate::debug::line("[labels] shown");
    Ok(())
}

#[tauri::command]
pub fn hide_labels(app: AppHandle) {
    begin_session();
    let _ = app.emit("ocr-cancelled", ());
    if let Some(window) = app.get_webview_window(LABELS) {
        #[cfg(windows)]
        if let Some(hwnd) = hwnd(&window) {
            // SAFETY: a live window handle of this app.
            let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
        }
        #[cfg(not(windows))]
        let _ = window.hide();
        let _ = app.emit_to(LABELS, "labels", LabelsEvent { labels: Vec::new(), watch: None, names: Vec::new() });
        crate::debug::line("[labels] hidden");
    }
}

#[derive(Serialize)]
pub struct RegionRead {
    /// The game is in front: when it isn't, nothing is read.
    focused: bool,
    lines: Vec<ocr::Line>,
}

/// Legacy tracking commands cannot capture the screen without a manual key press.
#[tauri::command]
pub async fn region_signature(area: Area) -> Result<Vec<u8>, String> {
    let _ = area;
    Ok(Vec::new())
}

#[tauri::command]
pub async fn read_region(area: Area) -> Result<RegionRead, String> {
    let _ = area;
    Ok(RegionRead { focused: false, lines: Vec::new() })
}

fn signature(image: &ocr::Image) -> Vec<u8> {
    let mut sums = vec![0u64; 24 * 24];
    let mut counts = vec![0u64; 24 * 24];
    let (w, h) = (image.width.max(1), image.height.max(1));
    for y in (0..h).step_by(2) {
        for x in (0..w).step_by(2) {
            let cell = (y * 24 / h * 24 + x * 24 / w) as usize;
            let i = ((y * w + x) * 4) as usize;
            sums[cell] += (image.pixels[i] as u64 * 29 + image.pixels[i+1] as u64 * 150 + image.pixels[i+2] as u64 * 77) >> 8;
            counts[cell] += 1;
        }
    }
    sums.iter().zip(counts).map(|(sum, count)| sum.checked_div(count).unwrap_or(0) as u8).collect()
}
fn signature_difference(a: &[u8], b: &[u8]) -> f64 {
    if a.is_empty() || a.len() != b.len() { return f64::INFINITY; }
    a.iter().zip(b).map(|(a,b)| (*a as f64 - *b as f64).abs()).sum::<f64>() / a.len() as f64
}
#[cfg(test)]
mod lifecycle_tests {
    use super::*;
    #[test]
    fn visual_change_and_invalid_samples_are_conservative() {
        assert_eq!(signature_difference(&[10,20], &[10,20]), 0.0);
        assert!(signature_difference(&[10,20], &[30,40]) >= 8.0);
        assert!(signature_difference(&[], &[]).is_infinite());
    }
    #[test]
    fn a_closed_session_cannot_publish_late_results() {
        let old = begin_session();
        begin_session();
        assert!(!session_current(old));
    }
}
