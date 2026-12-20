mod backup;
#[cfg(windows)]
mod chat_command;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux::{chat_command, item_copy, ocr, win};
mod crash;
mod debug;
mod diagnostics;
mod hot_corner;
mod hotkeys;
#[cfg(windows)]
mod item_copy;
mod labels;
mod log;
#[cfg(windows)]
mod ocr;
mod overlay;
mod prices;
mod settings;
mod supporter;
mod trade;
mod trade_session;
mod tray;
#[cfg(windows)]
mod win;

use serde::Serialize;
use tauri::{AppHandle, Emitter};
use tauri_plugin_global_shortcut::ShortcutState;

/// Event sent to the frontend after each mod check.
#[derive(Clone, Serialize)]
#[serde(tag = "status", rename_all = "camelCase")]
enum ItemCopyEvent {
    /// trade: "panel" (price check in the overlay) or "site" (search opened in the browser).
    Copied { text: String, trade: Option<&'static str>, window: String },
    Failed { error: String, window: String },
}

/// Mod check: copies the hovered item (one in-game action) and shows the overlay.
/// A mod check closer than this to the previous trigger is the same key press repeated (key
/// repeat, or mouse software that repeats a key while its button is held): ignored, so one
/// press makes one copy. Each ignored repeat extends the wait, so a held key fires once.
const REPEAT_WINDOW: std::time::Duration = std::time::Duration::from_millis(400);
static LAST_TRIGGER: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
/// The mod check shortcut is still being repeated (mouse software repeating a key while its
/// button is held): counts as held, so the overlay stays open.
pub fn mod_check_repeating() -> bool {
    LAST_TRIGGER.lock().unwrap_or_else(|e| e.into_inner()).is_some_and(|at| at.elapsed() < REPEAT_WINDOW)
}

/// A copy is in progress: another one would fight over the clipboard.
static COPYING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// One copy or screen read at a time: holds its flag, and frees it when dropped, so an early
/// return or a panic can't leave it set (every later one would then be ignored).
struct Busy(&'static std::sync::atomic::AtomicBool);

impl Busy {
    /// None when one is already in progress.
    fn start(flag: &'static std::sync::atomic::AtomicBool) -> Option<Self> {
        // Built only when accepted: a refused guard would free the running one's flag when dropped.
        (!flag.swap(true, std::sync::atomic::Ordering::SeqCst)).then(|| Self(flag))
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

/// `sticky`: the overlay doesn't close when the mouse moves away (Escape or a click outside do).
/// What a mod check is for, besides showing the item.
#[derive(Clone, Copy, PartialEq)]
pub enum Trade {
    No,
    /// The price check in the overlay (stays open, to tick what to search).
    Panel,
    /// The search opened on the trade site, in the browser.
    Site,
    /// Not a trade: the item compared with the user's saved gear.
    Compare,
}

pub fn on_mod_check(app: &AppHandle, sticky: bool, trade: Trade) {
    let which = match trade {
        Trade::Panel => " (price check)",
        Trade::Site => " (trade site)",
        Trade::Compare => " (compare)",
        Trade::No if sticky => " (stays open)",
        Trade::No => "",
    };
    debug::line(format!("[copy] mod check{which} pressed"));
    if !win::is_game_focused() {
        debug::line("[copy] ignored: the game isn't in front");
        return;
    }
    {
        let mut last = LAST_TRIGGER.lock().unwrap_or_else(|e| e.into_inner());
        let now = std::time::Instant::now();
        let repeat = last.is_some_and(|at| now.duration_since(at) < REPEAT_WINDOW);
        *last = Some(now);
        if repeat {
            debug::line("[copy] ignored: same key press repeated (key repeat or mouse software)");
            return;
        }
    }
    let Some(busy) = Busy::start(&COPYING) else {
        debug::line("[copy] ignored: a copy is already in progress");
        return;
    };
    let Some(game) = win::game_client_rect() else {
        debug::line("[copy] ignored: no game window");
        return;
    };
    debug::line(format!(
        "[copy] sending the game's item copy (Ctrl+C); cursor {:?}, game area {}x{} at {},{}",
        win::cursor_pos(),
        game.width,
        game.height,
        game.left,
        game.top
    ));
    overlay::set_anchor(app, overlay::Anchor { cursor: win::cursor_pos(), game, sticky, trade: trade == Trade::Panel || trade == Trade::Site });

    // The copy shortcuts' own keys (the D of Ctrl + D, the V of Alt + V): released before the
    // copy, as Exiled Exchange 2 does, so the game never gets them (D may move the character).
    let current = settings::current(app);
    let shortcut_keys: Vec<u16> = [current.shortcuts, current.alt_shortcuts]
        .iter()
        .flat_map(|s| [&s.mod_check, &s.mod_check_sticky, &s.trade_search, &s.trade_site, &s.compare])
        .filter(|b| b.is_set() && !b.is_mouse())
        .filter_map(|b| u16::try_from(b.vk).ok())
        .collect();

    let app = app.clone();
    // Clipboard polling blocks, so keep it off the shortcut thread.
    std::thread::spawn(move || {
        let copied = item_copy::copy_hovered_item(&shortcut_keys);
        drop(busy);
        let event = match copied {
            Ok(text) => {
                debug::line(format!("[copy] item text received:\n{text}"));
                let trade = match trade {
                    Trade::No => None,
                    Trade::Panel => Some("panel"),
                    Trade::Site => Some("site"),
                    Trade::Compare => Some("compare"),
                };
                // Pinned overlay: shown in another overlay window, if the user wants the pinned one kept.
                let window = overlay::target_for_new_item(&app);
                ItemCopyEvent::Copied { text, trade, window }
            }
            Err(error) => {
                debug::line(format!("[copy] failed: {error}"));
                log::line(format!("Mod check: {error}"));
                ItemCopyEvent::Failed { error, window: overlay::current_label(&app) }
            }
        };
        let _ = app.emit("item-copy", event);
    });
}

/// A screen read is in progress.
static READING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// What a screen read found, for the overlay.
#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ScreenReadEvent {
    session: u64,
    lines: Vec<ocr::Line>,
    error: Option<String>,
    window: String,
    /// Read again by itself (the page under the price labels changed), not by the key.
    auto: bool,
}

/// The list under the price labels changed (a new stash page; Options → Experimental, "read
/// again"): only that part of the screen read again, without the key. Only while the game is in
/// front; nothing is sent to the game. The labels sit right of it, so they aren't read.
#[tauri::command]
fn screen_reread(app: AppHandle, area: labels::Area) {
    // Automatic screen capture is disabled: GGG requires a manual key press per read.
    let _ = (app, area);
}

/// Screen read: one capture of the game window, read with Windows' OCR, for what can't be
/// copied (the Well of Souls' options…). Nothing is sent to the game.
pub fn on_screen_read(app: &AppHandle) {
    if !settings::current(app).screen_read { return; }
    debug::line("[ocr] screen read pressed");
    if !win::is_game_focused() && !overlay::is_focused(app) {
        debug::line("[ocr] ignored: the game isn't in front");
        return;
    }
    screen_read(app);
}

fn screen_read(app: &AppHandle) {
    let auto = false;
    let Some(busy) = Busy::start(&READING) else {
        debug::line("[ocr] ignored: a screen read is already in progress");
        return;
    };
    let session = labels::begin_session();
    let Some(game) = win::game_client_rect() else {
        debug::line("[ocr] ignored: no game window");
        return;
    };
    overlay::set_anchor(app, overlay::Anchor { cursor: win::cursor_pos(), game, sticky: true, trade: false });
    let app = app.clone();
    std::thread::spawn(move || {
        let start = std::time::Instant::now();
        // Our overlays hidden for the capture: their own text isn't read.
        let hidden = overlay::hide_for_capture(&app);
        if !hidden.is_empty() {
            std::thread::sleep(std::time::Duration::from_millis(60));
        }
        if !settings::current(&app).screen_read || !win::is_game_focused() {
            overlay::show_after_capture(&app, &hidden);
            return;
        }
        let image = ocr::capture(game);
        overlay::show_after_capture(&app, &hidden);
        // Small game text reads better enlarged: twice up to 1600 px high.
        let scale = if game.height <= 1600 { 2 } else { 1 };
        let read = image.and_then(|image| ocr::read_both(&image, "en", scale, (game.left, game.top)));
        drop(busy);
        let window = overlay::current_label(&app);
        let event = match read {
            Ok(lines) => {
                // The count only: the text read stays out of the log.
                log::line(format!("Screen read: {} lines read in {} ms.", lines.len(), start.elapsed().as_millis()));
                ScreenReadEvent { session, lines, error: None, window, auto }
            }
            Err(error) => {
                debug::line(format!("[ocr] failed: {error}"));
                log::line(format!("Screen read: {error}"));
                ScreenReadEvent { session, lines: Vec::new(), error: Some(error), window, auto }
            }
        };
        if labels::session_current(session) && win::is_game_focused() && settings::current(&app).screen_read {
            let _ = app.emit("screen-read", event);
        }
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        // Must be the first plugin: a second launch just shows the running copy's window.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| tray::show_main_window(app)))
        .plugin(tauri_plugin_autostart::Builder::new().build())
        .plugin(tauri_plugin_dialog::init())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, shortcut, event| {
                    if event.state() == ShortcutState::Pressed {
                        hotkeys::on_shortcut(app, shortcut);
                    }
                })
                .build(),
        )
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_opener::init())
        .on_window_event(tray::on_window_event)
        .manage(overlay::OverlayState::default())
        .manage(settings::SettingsState::default())
        .manage(hotkeys::Registered::default())
        .invoke_handler(tauri::generate_handler![
            overlay::show_overlay,
            overlay::hide_overlay,
            overlay::overlay_max_height,
            overlay::set_overlay_pinned,
            overlay::remember_overlay_position,
            overlay::overlay_drag,
            overlay::fit_overlay_height,
            overlay::overlay_ready,
            labels::show_labels,
            labels::hide_labels,
            labels::read_region,
            labels::region_signature,
            trade::trade_search,
            trade::trade_exchange,
            trade::trade_fetch,
            trade::trade_travel,
            trade_session::trade_login_status,
            trade_session::trade_login_set,
            trade_session::trade_login_clear,
            prices::price_leagues,
            prices::price_overview,
            tray::open_options,
            tray::open_help,
            tray::back_to_overlay,
            screen_reread,
            overlay::overlay_keyboard,
            backup::export_settings,
            backup::import_pick,
            backup::import_apply,
            settings::get_settings,
            settings::save_settings,
            log::log_message,
            crash::report_crash,
            crash::take_pending_crash,
            crash::test_crash,
            diagnostics::diagnostic_info,
            diagnostics::open_log,
            debug::debug_status,
            debug::debug_record,
            debug::debug_line,
            debug::debug_report,
            debug::open_debug_report,
            supporter::supporter_status,
            supporter::unlock_supporter,
        ])
        .setup(|app| {
            let handle = app.handle().clone();
            log::init(&handle);
            log::line(format!("LazyPoe2 {} started.", handle.package_info().version));
            crash::install(&handle);
            #[cfg(target_os = "linux")]
            linux::hypr::install_rules();
            tray::create(app)?;
            // Loaded here unless a window already asked for them (see SettingsState).
            settings::current(&handle);
            hotkeys::start_mouse_hook(handle.clone());
            hot_corner::start(handle.clone());
            let watch = handle.clone();
            std::thread::spawn(move || hotkeys::watch_show_window_key(watch));
            std::thread::spawn(move || hotkeys::sync_keyboard_shortcuts(handle));
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod busy_tests {
    use super::Busy;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn a_second_one_is_refused_until_the_first_ends() {
        static FLAG: AtomicBool = AtomicBool::new(false);
        let first = Busy::start(&FLAG);
        assert!(first.is_some());
        assert!(Busy::start(&FLAG).is_none());
        assert!(Busy::start(&FLAG).is_none()); // a refusal doesn't free the first one's flag
        drop(first);
        assert!(Busy::start(&FLAG).is_some());
    }

    #[test]
    fn freed_by_an_early_return() {
        static FLAG: AtomicBool = AtomicBool::new(false);
        fn copy(game: Option<()>) -> Option<()> {
            let _busy = Busy::start(&FLAG)?;
            game
        }
        assert!(copy(None).is_none()); // no game window
        assert!(copy(Some(())).is_some()); // the next one isn't ignored
    }

    #[test]
    fn freed_when_its_thread_panics() {
        static FLAG: AtomicBool = AtomicBool::new(false);
        let busy = Busy::start(&FLAG).unwrap();
        let thread = std::thread::spawn(move || {
            let _busy = busy;
            panic!("expected by this test");
        });
        assert!(thread.join().is_err());
        assert!(Busy::start(&FLAG).is_some());
    }
}
