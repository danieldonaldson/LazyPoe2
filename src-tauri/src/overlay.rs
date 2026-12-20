//! Overlay window behaviour, modelled on Exiled Exchange 2:
//! - shown over the game without taking keyboard focus;
//! - placed on the same side of the game window as the cursor, next to the game's side panel;
//! - hidden on a click outside it, when the cursor moves away from where the hotkey was
//!   pressed (unless the keep-open key is held or the cursor is over the overlay), with the
//!   close shortcut, or when the game loses focus.
//!
//! One overlay window is "current": it shows the checks. When it is pinned and the user wants
//! pinned overlays kept (Options → Overlay), the next check goes to another overlay window,
//! prepared hidden as soon as the overlay was pinned, which becomes the current one; the pinned
//! window stays on screen, on its own, until its close button (or unpin) closes it.

use std::collections::HashSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::sleep;
use std::time::Duration;

use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
#[cfg(not(windows))]
use crate::win::{RECT, VK_LBUTTON, VK_RBUTTON};
#[cfg(windows)]
use windows::Win32::Foundation::{HWND, RECT};
#[cfg(windows)]
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_LBUTTON, VK_RBUTTON};
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GetWindowLongPtrW, HWND_TOPMOST, IsWindowVisible, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SetWindowLongPtrW, SetWindowPos, ShowWindow, WS_EX_NOACTIVATE,
};

use crate::settings;
use crate::win::{self, Rect, cursor_pos, foreground, is_key_down};

pub const OVERLAY_LABEL: &str = "overlay";
/// Cursor distance, in logical pixels, that hides the overlay (EE2: 2.5rem).
const CLOSE_DISTANCE: f64 = 40.0;
const WATCH_INTERVAL: Duration = Duration::from_millis(16);

/// Where the hotkey was pressed, captured before showing the overlay.
#[derive(Clone, Copy)]
pub struct Anchor {
    pub cursor: (i32, i32),
    pub game: Rect,
    /// Opened with the "stays open" mod check: moving the mouse away doesn't close it.
    pub sticky: bool,
    /// Opened with a price check shortcut (the panel when sticky, the trade site otherwise).
    pub trade: bool,
}

pub struct OverlayState {
    /// The overlay window that shows the checks.
    current: Mutex<String>,
    /// A hidden overlay window prepared for the next check, while the current one is pinned.
    spare: Mutex<Option<String>>,
    /// Overlay windows whose page is loaded (listening for checks).
    ready: Mutex<HashSet<String>>,
    next_id: AtomicU64,
    anchor: Mutex<Option<Anchor>>,
    /// Bumped on each show/hide; stops stale cursor watchers.
    generation: AtomicU64,
    /// Pinned by the user: stays open until closed with its close button.
    pinned: AtomicBool,
    visible: AtomicBool,
}

impl Default for OverlayState {
    fn default() -> Self {
        Self {
            current: Mutex::new(OVERLAY_LABEL.into()),
            spare: Mutex::new(None),
            ready: Mutex::new(HashSet::new()),
            next_id: AtomicU64::new(1),
            anchor: Mutex::new(None),
            generation: AtomicU64::new(0),
            pinned: AtomicBool::new(false),
            visible: AtomicBool::new(false),
        }
    }
}

pub fn current_label(app: &AppHandle) -> String {
    app.state::<OverlayState>().current.lock().unwrap().clone()
}

fn is_current(app: &AppHandle, window: &WebviewWindow) -> bool {
    window.label() == current_label(app)
}

/// Every overlay window: the current one and the pinned ones left on screen.
fn overlay_windows(app: &AppHandle) -> Vec<WebviewWindow> {
    app.webview_windows().into_iter().filter(|(label, _)| label.starts_with(OVERLAY_LABEL)).map(|(_, w)| w).collect()
}

/// The overlay window a new item goes to. The current one, unless it is pinned and the user
/// keeps pinned overlays: then the prepared window takes over and the pinned one is left as is.
pub fn target_for_new_item(app: &AppHandle) -> String {
    let state = app.state::<OverlayState>();
    let keep = settings::current(app).overlay.pinned_stays;
    if keep && state.pinned.load(Ordering::SeqCst) && state.visible.load(Ordering::SeqCst) {
        let spare = state.spare.lock().unwrap().clone();
        match spare {
            Some(spare) if state.ready.lock().unwrap().contains(&spare) => {
                let mut current = state.current.lock().unwrap();
                crate::debug::line(format!("[overlay] {} stays pinned; new checks go to {spare}", *current));
                *current = spare;
                *state.spare.lock().unwrap() = None;
                // The pinned window lives on by itself: no watcher, no longer "the overlay".
                state.generation.fetch_add(1, Ordering::SeqCst);
                state.pinned.store(false, Ordering::SeqCst);
                state.visible.store(false, Ordering::SeqCst);
            }
            _ => crate::debug::line("[overlay] pinned, but no other overlay window is ready yet: the pinned one is reused"),
        }
    }
    current_label(app)
}

/// Prepares a hidden overlay window for the next check (when the current one gets pinned).
fn prepare_spare(app: &AppHandle) {
    let state = app.state::<OverlayState>();
    if state.spare.lock().unwrap().is_some() {
        return;
    }
    let label = format!("{OVERLAY_LABEL}-{}", state.next_id.fetch_add(1, Ordering::SeqCst));
    *state.spare.lock().unwrap() = Some(label.clone());
    let app = app.clone();
    // Not on the command's thread: building a window there can deadlock on Windows.
    std::thread::spawn(move || {
        let built = WebviewWindowBuilder::new(&app, &label, WebviewUrl::App("index.html?view=overlay".into()))
            .title(if cfg!(windows) { "LazyPoe2 Overlay".to_string() } else { format!("LazyPoe2 Overlay {label}") })
            .inner_size(460.0, 600.0)
            .min_inner_size(280.0, 120.0)
            .visible(false)
            .transparent(true)
            .decorations(false)
            .always_on_top(true)
            .skip_taskbar(true)
            .focused(false)
            .resizable(true)
            .shadow(false)
            .build();
        match built {
            Ok(_) => crate::debug::line(format!("[overlay] {label} prepared for the next check")),
            Err(e) => {
                crate::debug::line(format!("[overlay] could not prepare another overlay window: {e}"));
                *app.state::<OverlayState>().spare.lock().unwrap() = None;
            }
        }
    });
}

/// An overlay window's page is loaded and listening for checks.
#[tauri::command]
pub fn overlay_ready(app: AppHandle, window: WebviewWindow) {
    app.state::<OverlayState>().ready.lock().unwrap().insert(window.label().to_string());
}

/// Closes a pinned overlay left on screen (not the current one).
fn close_left_behind(app: &AppHandle, window: &WebviewWindow) {
    crate::debug::line(format!("[overlay] {} closed", window.label()));
    app.state::<OverlayState>().ready.lock().unwrap().remove(window.label());
    let _ = window.close();
}

pub fn is_visible(app: &AppHandle) -> bool {
    app.state::<OverlayState>().visible.load(Ordering::SeqCst)
}

/// True when an overlay window itself is in front (the user clicked into it).
pub fn is_focused(app: &AppHandle) -> bool {
    let fg = foreground();
    overlay_windows(app).iter().filter_map(overlay_hwnd).any(|hwnd| hwnd == fg)
}

/// Shows the last item's overlay again (back from the options opened from it): the game is put
/// back in front, and the overlay stays until a click in the game, wherever the mouse goes.
pub fn reopen(app: &AppHandle) {
    let state = app.state::<OverlayState>();
    {
        let mut anchor = state.anchor.lock().unwrap();
        let Some(a) = anchor.as_mut() else { return };
        a.cursor = cursor_pos();
        a.sticky = true;
    }
    if let Some(game) = win::find_game_window() {
        #[cfg(windows)]
        // SAFETY: the game's window handle; this app is in front (the user just clicked it).
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow(game) };
        #[cfg(not(windows))]
        win::focus_window(game.0);
    }
    let _ = app.emit_to(current_label(app), "reopen-overlay", ());
}

pub fn set_anchor(app: &AppHandle, anchor: Anchor) {
    *app.state::<OverlayState>().anchor.lock().unwrap() = Some(anchor);
}

fn overlay_window(app: &AppHandle) -> Result<WebviewWindow, String> {
    app.get_webview_window(&current_label(app)).ok_or_else(|| "overlay window missing".into())
}

/**
 * Hides the overlays on screen for a screen capture (so their own text isn't read), without
 * changing their state: `show_after_capture` puts them back. Returns the ones hidden.
 */
pub struct HiddenCapture { windows: Vec<String>, generation: u64 }
impl HiddenCapture { pub fn is_empty(&self) -> bool { self.windows.is_empty() } }

pub fn hide_for_capture(app: &AppHandle) -> HiddenCapture {
    let generation = app.state::<OverlayState>().generation.load(Ordering::SeqCst);
    let mut hidden = Vec::new();
    for (label, window) in app.webview_windows() {
        if !label.starts_with("overlay") && label != crate::labels::LABELS {
            continue;
        }
        if raw_is_visible(&window) {
            raw_hide(&window);
            hidden.push(label);
        }
    }
    HiddenCapture { windows: hidden, generation }
}

pub fn show_after_capture(app: &AppHandle, hidden: &HiddenCapture) {
    if win::find_game_window().is_none() || app.state::<OverlayState>().generation.load(Ordering::SeqCst) != hidden.generation { return; }
    for label in &hidden.windows {
        // Closed meanwhile: nothing to show again.
        let Some(window) = app.get_webview_window(label) else { continue };
        raw_show(&window);
    }
}

#[cfg(windows)]
fn overlay_hwnd(window: &WebviewWindow) -> Option<isize> {
    window.hwnd().ok().map(|h| h.0 as isize)
}

/// Linux: the window's Hyprland address (only while it is shown).
#[cfg(not(windows))]
fn overlay_hwnd(window: &WebviewWindow) -> Option<isize> {
    win::window_id(window)
}

/// Physical pixels per logical pixel in the window coordinates used here: Windows works in
/// physical pixels; Hyprland places windows in layout (logical) pixels.
#[cfg(windows)]
fn pixel_scale(window: &WebviewWindow) -> Result<f64, String> {
    window.scale_factor().map_err(|e| e.to_string())
}
#[cfg(not(windows))]
fn pixel_scale(_window: &WebviewWindow) -> Result<f64, String> {
    Ok(1.0)
}

#[cfg(windows)]
fn raw_is_visible(window: &WebviewWindow) -> bool {
    // SAFETY: a live window handle of this app.
    overlay_hwnd(window).is_some_and(|hwnd| unsafe { IsWindowVisible(HWND(hwnd as _)).as_bool() })
}
#[cfg(not(windows))]
fn raw_is_visible(window: &WebviewWindow) -> bool {
    window.is_visible().unwrap_or(false)
}

/// Hidden without Tauri (which wouldn't know a window shown with ShowWindow is visible).
#[cfg(windows)]
fn raw_hide(window: &WebviewWindow) {
    if let Some(hwnd) = overlay_hwnd(window) {
        // SAFETY: a live window handle of this app.
        let _ = unsafe { ShowWindow(HWND(hwnd as _), SW_HIDE) };
    }
}
#[cfg(not(windows))]
fn raw_hide(window: &WebviewWindow) {
    let _ = window.hide();
}

/// Shown again where it was, without taking the focus.
#[cfg(windows)]
fn raw_show(window: &WebviewWindow) {
    if let Some(hwnd) = overlay_hwnd(window) {
        // SAFETY: a live window handle of this app.
        let _ = unsafe { ShowWindow(HWND(hwnd as _), SW_SHOWNOACTIVATE) };
    }
}
#[cfg(not(windows))]
fn raw_show(window: &WebviewWindow) {
    // Unmapped, a Wayland window forgets its place: put it back.
    let rect = LAST_PLACE.lock().unwrap().iter().find(|(l, _)| l == window.label()).map(|(_, r)| *r);
    match rect {
        Some(r) => win::show_at(window, r.left, r.top, r.right - r.left, r.bottom - r.top),
        None => {
            let _ = window.show();
        }
    }
}

/// Linux: where each overlay window was last placed (a hidden Wayland window has no place).
#[cfg(not(windows))]
static LAST_PLACE: Mutex<Vec<(String, RECT)>> = Mutex::new(Vec::new());

#[cfg(not(windows))]
fn remember_place(window: &WebviewWindow) {
    if let Some(c) = win::client_of(window) {
        remember_rect(window, RECT { left: c.at[0], top: c.at[1], right: c.at[0] + c.size[0], bottom: c.at[1] + c.size[1] });
    }
}

#[cfg(not(windows))]
fn remember_rect(window: &WebviewWindow, rect: RECT) {
    let mut places = LAST_PLACE.lock().unwrap();
    places.retain(|(l, _)| l != window.label());
    places.push((window.label().to_string(), rect));
}

fn mouse_button_down() -> bool {
    is_key_down(VK_LBUTTON) || is_key_down(VK_RBUTTON)
}

/// Height, in logical pixels, available to the overlay (the game window's height).
#[tauri::command]
pub fn overlay_max_height(app: AppHandle) -> Result<f64, String> {
    let window = overlay_window(&app)?;
    let anchor = app.state::<OverlayState>().anchor.lock().unwrap().ok_or("no anchor")?;
    let scale = pixel_scale(&window)?;
    Ok(anchor.game.height as f64 / scale)
}

/// Positions and shows the overlay, sized to its content (logical pixels).
#[tauri::command]
pub fn show_overlay(app: AppHandle, window: WebviewWindow, content_width: f64, content_height: f64, ocr_session: Option<u64>) -> Result<(), String> {
    if ocr_session.is_some_and(|session| !crate::labels::session_current(session)) { return Ok(()); }
    if !is_current(&app, &window) {
        return Ok(()); // A pinned overlay left on screen: it stays where the user put it.
    }
    if win::find_game_window().is_none() {
        dismiss_without_game(&app);
        return Ok(());
    }
    let state = app.state::<OverlayState>();
    let anchor = state.anchor.lock().unwrap().ok_or("no anchor")?;
    let scale = pixel_scale(&window)?;
    let game = anchor.game;

    // The game's side panels (inventory/stash) are 370/600 of the game height wide.
    let panel = game.height * 370 / 600;
    let width = ((content_width * scale).round() as i32).min(game.width).max(1);
    let height = ((content_height * scale).ceil() as i32).min(game.height).max(1);
    let (x, y) = match settings::current(&app).overlay.position {
        // Where the user last put it, kept inside the game window.
        Some(p) => (
            (game.left + p.x).clamp(game.left, (game.left + game.width - width).max(game.left)),
            (game.top + p.y).clamp(game.top, (game.top + game.height - height).max(game.top)),
        ),
        // Default: same side as the cursor, next to the game's side panel.
        None if anchor.cursor.0 - game.left > game.width / 2 => (game.left + game.width - panel - width, game.top),
        None => (game.left + panel, game.top),
    };
    let (x, y) = beside_pinned(&app, &window, (x, y), width, height, game);

    crate::debug::line(format!(
        "[overlay] shown{}: {width}x{height} at {x},{y} (content {content_width:.0}x{content_height:.0}, display scale {scale}, position {})",
        if state.pinned.load(Ordering::SeqCst) { " (pinned, kept as is)" } else { "" },
        if settings::current(&app).overlay.position.is_some() { "saved by the user" } else { "default" }
    ));
    // A pinned overlay keeps the position and size the user gave it.
    #[cfg(not(windows))]
    {
        if state.pinned.load(Ordering::SeqCst) {
            raw_show(&window);
        } else {
            win::show_at(&window, x, y, width, height);
            remember_rect(&window, RECT { left: x, top: y, right: x + width, bottom: y + height });
        }
    }
    #[cfg(windows)]
    if !state.pinned.load(Ordering::SeqCst) {
        window.set_size(PhysicalSize::new(width, height)).map_err(|e| e.to_string())?;
        window.set_position(PhysicalPosition::new(x, y)).map_err(|e| e.to_string())?;
    }
    #[cfg(windows)]
    let hwnd = HWND(overlay_hwnd(&window).ok_or("no overlay handle")? as _);
    // SAFETY: valid window handle; show and raise without activating (the game keeps focus).
    // WS_EX_NOACTIVATE also keeps clicks on the overlay from activating it: the game stays in
    // front, so its "mute in background" option doesn't cut the sound.
    #[cfg(windows)]
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        if style & WS_EX_NOACTIVATE.0 as isize == 0 {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style | WS_EX_NOACTIVATE.0 as isize);
        }
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }

    state.visible.store(true, Ordering::SeqCst);
    let generation = state.generation.fetch_add(1, Ordering::SeqCst) + 1;
    let app = app.clone();
    std::thread::spawn(move || watch_cursor(app, generation, anchor, scale));
    Ok(())
}

/// The overlays left pinned on screen: the new one goes beside them rather than over them
/// (right of the one it would cover, or left of it when there's no room), inside the game.
fn beside_pinned(app: &AppHandle, window: &WebviewWindow, at: (i32, i32), width: i32, height: i32, game: Rect) -> (i32, i32) {
    let others: Vec<RECT> = overlay_windows(app)
        .iter()
        .filter(|w| w.label() != window.label() && w.is_visible().unwrap_or(false))
        .filter_map(overlay_hwnd)
        .map(win::window_rect)
        .collect();
    let overlaps = |x: i32, y: i32, r: &RECT| x < r.right && x + width > r.left && y < r.bottom && y + height > r.top;
    let (mut x, y) = at;
    for _ in 0..others.len() {
        let Some(hit) = others.iter().find(|r| overlaps(x, y, r)) else { break };
        x = if hit.right + width <= game.left + game.width { hit.right } else { (hit.left - width).max(game.left) };
    }
    (x, y)
}

/// Saves the overlay's current position (relative to the game window) for next time.
#[tauri::command]
pub fn remember_overlay_position(app: AppHandle, window: WebviewWindow) -> Result<(), String> {
    if !is_current(&app, &window) {
        return Ok(()); // A pinned overlay left on screen: its place is its own.
    }
    let game = win::game_client_rect().ok_or("game window not found")?;
    #[cfg(windows)]
    let pos = window.outer_position().map_err(|e| e.to_string())?;
    #[cfg(not(windows))]
    let pos = {
        let c = win::client_of(&window).ok_or("overlay not shown")?;
        remember_place(&window);
        PhysicalPosition::new(c.at[0], c.at[1])
    };
    settings::update(&app, |s| {
        s.overlay.position = Some(settings::Offset { x: pos.x - game.left, y: pos.y - game.top });
        Ok(())
    })?;
    Ok(())
}

/// Linux: the overlay dragged by the user, moved by the pointer's offset (logical pixels) since
/// the press. A Wayland window can't set its own position; the compositor moves it.
#[tauri::command]
pub fn overlay_drag(window: WebviewWindow, dx: f64, dy: f64) -> Result<(), String> {
    #[cfg(not(windows))]
    {
        use crate::linux::hypr;
        let c = win::client_of(&window).ok_or("overlay not shown")?;
        let w = hypr::lua_str(&format!("address:{}", c.address));
        let (dx, dy) = (dx.round() as i32, dy.round() as i32);
        if dx != 0 || dy != 0 {
            hypr::eval(&format!("hl.dispatch(hl.dsp.window.move({{ window = {w}, x = {dx}, y = {dy}, relative = true }}))"));
        }
    }
    #[cfg(windows)]
    let _ = (window, dx, dy);
    Ok(())
}

/// A box to type in got the focus in the overlay (on: true): the overlay takes the keyboard,
/// so what the user types goes to it, not to the game. Left (on: false): the game gets the
/// keyboard back and the overlay goes back to never taking it.
#[tauri::command]
#[cfg(not(windows))]
pub fn overlay_keyboard(window: WebviewWindow, on: bool) -> Result<(), String> {
    use crate::linux::hypr;
    let c = win::client_of(&window).ok_or("no overlay window")?;
    let w = hypr::lua_str(&format!("address:{}", c.address));
    hypr::eval(&format!(
        "hl.dispatch(hl.dsp.window.set_prop({{ window = {w}, prop = \"no_focus\", value = \"{}\" }}))",
        if on { 0 } else { 1 }
    ));
    if on {
        hypr::focus(&c.address);
    } else if let Some(game) = win::find_game_window() {
        win::focus_window(game.0);
    }
    Ok(())
}

#[tauri::command]
#[cfg(windows)]
pub fn overlay_keyboard(window: WebviewWindow, on: bool) -> Result<(), String> {
    use windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow;
    let hwnd = HWND(overlay_hwnd(&window).ok_or("no overlay handle")? as _);
    // SAFETY: a live window handle of this app, and the game's (or none).
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        if on {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style & !(WS_EX_NOACTIVATE.0 as isize));
            // The user just clicked the overlay: Windows lets it come to the front.
            let _ = SetForegroundWindow(hwnd);
        } else {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style | WS_EX_NOACTIVATE.0 as isize);
            if let Some(game) = win::find_game_window() {
                let _ = SetForegroundWindow(game);
            }
        }
    }
    Ok(())
}

/// Pinned overlay whose content changed (a currency ticked…): its height follows the content
/// (logical pixels), as far as the bottom of the game window. Position and width are kept.
#[tauri::command]
pub fn fit_overlay_height(window: WebviewWindow, content_height: f64) -> Result<(), String> {
    let scale = pixel_scale(&window)?;
    #[cfg(windows)]
    let (pos, size) = (window.outer_position().map_err(|e| e.to_string())?, window.outer_size().map_err(|e| e.to_string())?);
    #[cfg(not(windows))]
    let (pos, size) = {
        let c = win::client_of(&window).ok_or("overlay not shown")?;
        (PhysicalPosition::new(c.at[0], c.at[1]), PhysicalSize::new(c.size[0] as u32, c.size[1] as u32))
    };
    let room = win::game_client_rect().map_or(i32::MAX, |game| game.top + game.height - pos.y).max(1);
    let height = ((content_height * scale).ceil() as i32).clamp(1, room) as u32;
    if height != size.height {
        #[cfg(windows)]
        window.set_size(PhysicalSize::new(size.width, height)).map_err(|e| e.to_string())?;
        #[cfg(not(windows))]
        {
            win::resize(&window, size.width as i32, height as i32);
            remember_place(&window);
        }
    }
    Ok(())
}

#[tauri::command]
pub fn set_overlay_pinned(app: AppHandle, window: WebviewWindow, pinned: bool) {
    if !is_current(&app, &window) {
        // A pinned overlay left on screen has nothing to come back to: unpinned, it goes.
        if !pinned {
            close_left_behind(&app, &window);
        }
        return;
    }
    app.state::<OverlayState>().pinned.store(pinned, Ordering::SeqCst);
    if pinned && settings::current(&app).overlay.pinned_stays {
        prepare_spare(&app);
    }
}

#[tauri::command]
pub fn hide_overlay(app: AppHandle, window: WebviewWindow) {
    if is_current(&app, &window) {
        hide(&app);
    } else {
        close_left_behind(&app, &window);
    }
}

pub fn hide(app: &AppHandle) {
    crate::labels::hide_labels(app.clone());
    if is_visible(app) {
        crate::debug::line("[overlay] hidden");
    }
    let state = app.state::<OverlayState>();
    state.generation.fetch_add(1, Ordering::SeqCst);
    state.pinned.store(false, Ordering::SeqCst);
    state.visible.store(false, Ordering::SeqCst);
    let label = current_label(app);
    let _ = app.emit("overlay-hidden", &label);
    let Some(window) = app.get_webview_window(&label) else { return };
    // Shown with ShowWindow (to avoid stealing focus), so Tauri doesn't know it is
    // visible and its hide() would be a no-op: hide it the same way.
    raw_hide(&window);
}

fn watch_cursor(app: AppHandle, generation: u64, anchor: Anchor, scale: f64) {
    let Some(window) = app.get_webview_window(&current_label(&app)) else { return };
    #[cfg_attr(windows, allow(unused_mut))]
    let mut overlay = overlay_hwnd(&window).unwrap_or_default();
    let game = win::find_game_window().map(|h| h.0 as isize).unwrap_or_default();
    let threshold = CLOSE_DISTANCE * scale;
    let current = settings::current(&app);
    // Main and alternate keys alike.
    let sets = [&current.shortcuts, &current.alt_shortcuts];
    let keep_open: Vec<u16> =
        sets.iter().filter(|s| s.keep_open.is_set()).map(|s| s.keep_open.vk as u16).collect();
    // Holding the shortcut that opened the overlay keeps it open too (a mouse button bound to
    // a key, for instance): a mouse button is swallowed by the hook, so the hook tracks it.
    let openers: Vec<&crate::settings::Binding> = sets
        .iter()
        .map(|shortcuts| {
            if anchor.trade {
                if anchor.sticky { &shortcuts.trade_search } else { &shortcuts.trade_site }
            } else if anchor.sticky {
                // The compare key opens a sticky overlay too: either may be held.
                if shortcuts.compare.is_set() && !shortcuts.mod_check_sticky.is_set() { &shortcuts.compare } else { &shortcuts.mod_check_sticky }
            } else {
                &shortcuts.mod_check
            }
        })
        .filter(|b| b.is_set())
        .collect();
    let opener_held = || {
        openers.iter().any(|b| if b.is_mouse() { crate::hotkeys::action_button_held() } else { crate::hotkeys::key_held(b.vk as u16) })
    };
    let state = app.state::<OverlayState>();
    let is_current = || state.generation.load(Ordering::SeqCst) == generation;
    // Ignore a button already down when the overlay appears.
    let mut was_down = mouse_button_down();
    let mut origin = anchor.cursor;
    // A drag that began on the overlay (moving or resizing it) keeps it open until released,
    // even when the cursor goes past its edges.
    let mut drag_from_inside = false;
    // The overlay's place and size: when the app refits it (a currency picked, a list shorter),
    // the cursor may end up outside it without having moved.
    let mut last_rect = win::window_rect(overlay);
    let reason;

    loop {
        sleep(WATCH_INTERVAL);
        if !is_current() {
            return;
        }
        if win::find_game_window().is_none() {
            dismiss_without_game(&app);
            return;
        }
        if state.pinned.load(Ordering::SeqCst) {
            // Pinned: only the close button hides it. Once unpinned, measure
            // the "moved away" distance from where the cursor is then.
            origin = cursor_pos();
            was_down = mouse_button_down();
            continue;
        }
        // Linux: the overlay maps after this watcher starts; its id is known from then on.
        #[cfg(not(windows))]
        if overlay == 0 {
            overlay = overlay_hwnd(&window).unwrap_or_default();
            last_rect = win::window_rect(overlay);
            if overlay == 0 {
                continue;
            }
        }
        let fg = foreground();
        if fg != game && fg != overlay {
            reason = "focus left the game"; // Alt-Tab or another window took focus.
            break;
        }
        let (cx, cy) = cursor_pos();
        let rect = win::window_rect(overlay); // Live: the user may have moved or resized it.
        let inside = cx >= rect.left && cx < rect.right && cy >= rect.top && cy < rect.bottom;
        if (rect.left, rect.top, rect.right, rect.bottom) != (last_rect.left, last_rect.top, last_rect.right, last_rect.bottom) {
            // Refitted under the cursor: "moved away" counts from here, not from the hotkey.
            last_rect = rect;
            origin = (cx, cy);
        }
        let down = mouse_button_down();
        let clicked = down && !was_down;
        was_down = down;
        if clicked && !inside {
            reason = "click outside";
            break;
        }
        if clicked {
            drag_from_inside = true;
        }
        if !down {
            drag_from_inside = false;
        }
        if drag_from_inside {
            // Moved away from the item meanwhile: measure the distance from where the drag ended.
            origin = (cx, cy);
            continue;
        }
        // Released by the copy (Alt, the shortcut's key) but still held: counted as held.
        let held = keep_open.iter().any(|&k| crate::hotkeys::key_held(k)) || opener_held() || crate::mod_check_repeating();
        if fg == overlay || inside || anchor.sticky || held {
            continue; // Interacting with the overlay, opened to stay, or a keep-open key held.
        }
        let distance = (((cx - origin.0).pow(2) + (cy - origin.1).pow(2)) as f64).sqrt();
        if distance > threshold {
            reason = "cursor moved away";
            break;
        }
    }
    // Development only (cfg! rather than #[cfg], so release builds don't warn about `reason`).
    if cfg!(debug_assertions) {
        eprintln!("[overlay] hidden: {reason}");
    }
    crate::debug::line(format!("[overlay] closing: {reason}"));
    if is_current() {
        hide(&app);
    }
}

/// Called independently of cursor watchers: pinned windows left behind have no watcher.
pub fn dismiss_without_game(app: &AppHandle) {
    let state = app.state::<OverlayState>();
    if !invalidate_missing_game(&state, win::find_game_window().is_some()) { return; }
    hide(app);
    for window in overlay_windows(app) {
        raw_hide(&window);
    }
    let _ = app.emit("overlay-hidden", Option::<String>::None);
    crate::labels::hide_labels(app.clone());
}
fn invalidate_missing_game(state: &OverlayState, game_exists: bool) -> bool {
    if game_exists || state.anchor.lock().unwrap().take().is_none() {
        return false;
    }
    state.generation.fetch_add(1, Ordering::SeqCst);
    state.visible.store(false, Ordering::SeqCst);
    state.pinned.store(false, Ordering::SeqCst);
    true
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;

    #[test]
    fn game_exit_invalidates_visible_hidden_and_pinned_sessions() {
        for visible in [false, true] {
            for pinned in [false, true] {
                let state = OverlayState::default();
                *state.anchor.lock().unwrap() = Some(Anchor {
                    cursor: (-1600, 40),
                    game: Rect { left: -1920, top: -200, width: 1920, height: 1080 },
                    sticky: pinned, trade: false,
                });
                state.visible.store(visible, Ordering::SeqCst);
                state.pinned.store(pinned, Ordering::SeqCst);
                assert!(!invalidate_missing_game(&state, true));
                assert!(state.anchor.lock().unwrap().is_some());
                let generation = state.generation.load(Ordering::SeqCst);
                assert!(invalidate_missing_game(&state, false));
                assert!(state.anchor.lock().unwrap().is_none());
                assert!(!state.visible.load(Ordering::SeqCst));
                assert!(!state.pinned.load(Ordering::SeqCst));
                assert_ne!(state.generation.load(Ordering::SeqCst), generation);
                assert!(!invalidate_missing_game(&state, false));
            }
        }
    }
}