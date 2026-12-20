//! "Record a problem": a detailed log of what LazyPoe2 does (keys it reserves, shortcuts it
//! receives, the game window, item copies, the overlay, the craft shown…), written to its own
//! file while the user reproduces a problem, then copied as one report.
//!
//! Off by default and never kept on: it stops by itself after `MAX_DURATION` and at each start
//! (the state lives in memory only). It records LazyPoe2's own activity, never the keys typed.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Emitter};

use crate::log;

/// A recording stops by itself after this long.
const MAX_DURATION: Duration = Duration::from_secs(15 * 60);
/// Past this size, the recording stops (a stuck loop must not fill the disk).
const MAX_SIZE: u64 = 4 * 1024 * 1024;

static ON: AtomicBool = AtomicBool::new(false);
/// Bumped at each start, so an old auto-stop timer doesn't stop a newer recording.
static GENERATION: AtomicU64 = AtomicU64::new(0);
static STARTED: Mutex<Option<Instant>> = Mutex::new(None);
static WRITE: Mutex<()> = Mutex::new(());

/// True while a recording is on: callers skip building costly messages otherwise.
pub fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

fn path() -> Option<PathBuf> {
    log::path().and_then(|p| p.parent()).map(|dir| dir.join("debug-report.txt"))
}

/// Replaces the user's profile folder in paths, so the report doesn't carry their Windows name.
fn anonymize(text: &str) -> String {
    match std::env::var("USERPROFILE") {
        Ok(profile) if !profile.is_empty() => text.replace(&profile, "%USERPROFILE%"),
        _ => text.to_string(),
    }
}

/// Appends a line to the recording, when one is on.
pub fn line(message: impl AsRef<str>) {
    // LAZYPOE2_DEBUG=1: every debug line on stderr too, without a recording (development).
    static TO_STDERR: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *TO_STDERR.get_or_init(|| std::env::var_os("LAZYPOE2_DEBUG").is_some()) {
        eprintln!("{}", message.as_ref());
    }
    if !on() {
        return;
    }
    let Some(path) = path() else { return };
    let elapsed = STARTED.lock().unwrap_or_else(|e| e.into_inner()).map(|s| s.elapsed()).unwrap_or_default();
    let _guard = WRITE.lock().unwrap_or_else(|e| e.into_inner());
    if fs::metadata(&path).is_ok_and(|m| m.len() > MAX_SIZE) {
        ON.store(false, Ordering::Relaxed);
        log::line("Problem recording stopped: the report is full.");
        return;
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
        let ms = elapsed.as_millis();
        let _ = writeln!(file, "[{:>4}.{:03}] {}", ms / 1000, ms % 1000, anonymize(message.as_ref()));
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DebugStatus {
    recording: bool,
    /// Seconds left before it stops by itself.
    seconds_left: u64,
    /// Lines in the report file (0 when there is none).
    lines: usize,
}

fn status() -> DebugStatus {
    let left = STARTED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .filter(|_| on())
        .map(|s| MAX_DURATION.saturating_sub(s.elapsed()).as_secs())
        .unwrap_or(0);
    let lines = path().and_then(|p| fs::read_to_string(p).ok()).map(|t| t.lines().count()).unwrap_or(0);
    DebugStatus { recording: on(), seconds_left: left, lines }
}

fn set(app: &AppHandle, recording: bool, reason: &str) {
    if recording {
        let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
        if let Some(path) = path() {
            let _ = fs::write(&path, ""); // A new recording starts from an empty report.
        }
        *STARTED.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
        ON.store(true, Ordering::Relaxed);
        line(format!("Recording started ({reason})."));
        line(crate::diagnostics::summary(app));
        crate::hotkeys::log_registered(app);
        log::line("Problem recording started.");
        let app = app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(MAX_DURATION);
            if GENERATION.load(Ordering::SeqCst) == generation && on() {
                set(&app, false, "15 minutes passed");
            }
        });
    } else if on() {
        line(format!("Recording stopped ({reason})."));
        ON.store(false, Ordering::Relaxed);
        log::line("Problem recording stopped.");
    }
    let _ = app.emit("debug-changed", status());
}

#[tauri::command]
pub fn debug_status() -> DebugStatus {
    status()
}

#[tauri::command]
pub fn debug_record(app: AppHandle, recording: bool) -> DebugStatus {
    set(&app, recording, if recording { "started by the user" } else { "stopped by the user" });
    status()
}

/// Lines from the frontend (what the overlay understood and showed).
#[tauri::command]
pub fn debug_line(message: String) {
    line(format!("[ui] {}", message.chars().take(20_000).collect::<String>()));
}

/// The whole report, to paste in a bug report: system summary, then the recording.
#[tauri::command]
pub fn debug_report(app: AppHandle) -> String {
    let recording = path().and_then(|p| fs::read_to_string(p).ok()).unwrap_or_default();
    let recording = if recording.trim().is_empty() { "(nothing recorded)".to_string() } else { recording };
    anonymize(&format!(
        "{}\n\n--- Problem recording ---\n{}",
        crate::diagnostics::summary(&app),
        recording.trim_end()
    ))
}

/// Opens the report file in the default text editor.
#[tauri::command]
pub fn open_debug_report(app: AppHandle) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let path = path().ok_or("no log folder")?;
    if !path.exists() {
        let _ = fs::write(&path, "");
    }
    app.opener().open_path(path.to_string_lossy(), None::<&str>).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anonymize_replaces_the_profile_folder() {
        let Ok(profile) = std::env::var("USERPROFILE") else { return };
        let text = format!(r"{profile}\AppData\Roaming\com.lazypoe2.app\settings.json");
        assert_eq!(anonymize(&text), r"%USERPROFILE%\AppData\Roaming\com.lazypoe2.app\settings.json");
    }
}
