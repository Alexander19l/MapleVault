/// Zero-change `window.electronAPI` bridge script injected into the Tauri v2 main webview.
/// Single source of truth shared with `scripts/verify-rust-phase2-bridge.mjs`.
pub const TAURI_ELECTRON_API_BRIDGE_JS: &str = include_str!("tauri_bridge.js");

/// Complete list of all 26 IPC command names exposed by the Tauri v2 shell.
pub const TAURI_BRIDGE_COMMANDS: &[&str] = &[
    "window_minimize",
    "window_maximize",
    "window_close",
    "window_is_maximized",
    "show_confirm",
    "app_get_api_config",
    "app_get_startup_settings",
    "app_set_startup_settings",
    "app_get_close_behavior",
    "app_set_close_behavior",
    "manga_save_archive",
    "manga_download_chapter_offline",
    "manga_list_offline_chapters",
    "manga_read_offline_chapter",
    "manga_open_folder",
    "player_open",
    "player_attach",
    "player_reposition",
    "player_detach",
    "adblock_get_stats",
    "adblock_get_log",
    "adblock_toggle",
    "adblock_reset_stats",
    "shell_open_external",
    "shell_open_path",
    "shell_show_item",
];
