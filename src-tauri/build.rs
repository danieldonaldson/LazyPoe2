/// The app's own commands (the ones of `generate_handler!` in lib.rs). Declared here, a window can
/// only call those its file in capabilities/ allows; src/permissions.test.ts checks the lists.
const COMMANDS: &[&str] = &[
    "show_overlay",
    "hide_overlay",
    "overlay_max_height",
    "set_overlay_pinned",
    "remember_overlay_position",
    "overlay_drag",
    "fit_overlay_height",
    "overlay_ready",
    "show_labels",
    "hide_labels",
    "read_region",
    "region_signature",
    "trade_search",
    "trade_exchange",
    "trade_fetch",
    "trade_travel",
    "trade_login_status",
    "trade_login_set",
    "trade_login_clear",
    "price_leagues",
    "price_overview",
    "open_options",
    "open_help",
    "back_to_overlay",
    "screen_reread",
    "overlay_keyboard",
    "export_settings",
    "import_pick",
    "import_apply",
    "get_settings",
    "save_settings",
    "log_message",
    "report_crash",
    "take_pending_crash",
    "test_crash",
    "diagnostic_info",
    "open_log",
    "debug_status",
    "debug_record",
    "debug_line",
    "debug_report",
    "open_debug_report",
    "supporter_status",
    "unlock_supporter",
];

fn main() {
    // Donor codes are checked with a secret key, kept out of the repository (supporter.key,
    // in .gitignore). Builds without it get a placeholder key: real codes then don't work.
    println!("cargo:rerun-if-changed=supporter.key");
    let key = std::fs::read_to_string("supporter.key")
        .map(|k| k.trim().to_string())
        .unwrap_or_else(|_| "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=".to_string());
    println!("cargo:rustc-env=LAZYPOE2_SUPPORTER_KEY={key}");

    let app = tauri_build::AppManifest::new().commands(COMMANDS);
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(app)).expect("failed to run tauri-build");
}
