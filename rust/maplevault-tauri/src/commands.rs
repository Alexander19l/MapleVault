use crate::player_webview;
use crate::DesktopAppState;
use maplevault_backend::manga_offline::{ReadOfflineChapterResult, SaveArchiveResult};
use maplevault_desktop_core::config::{DesktopApiConfig, StartupSettings};
use maplevault_desktop_core::manga_offline::{
    handle_download_chapter_offline, handle_list_chapters, handle_read_chapter,
    handle_save_archive, manga_download_root, DownloadChapterOfflineRequest,
    ListChaptersRequest, ListChaptersResponse, OpenFolderResponse, ReadChapterRequest,
    SaveArchiveRequest,
};
use maplevault_desktop_core::player_state::{
    OkResponse, PlayerAttachResponse, PlayerOpenResponse,
};
use maplevault_desktop_core::security::{is_safe_external_url, validate_safe_local_path};
use maplevault_player_poc::adblock_logger::{
    AdblockResetResponse, AdblockStats, AdblockToggleResponse, BlockEvent,
};
use maplevault_player_poc::player_request::{PlayerAttachRequest, PlayerBounds, PlayerOpenRequest};
use tauri::{AppHandle, Manager, State};
use tauri_plugin_autostart::ManagerExt as AutostartExt;
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use tauri_plugin_opener::OpenerExt;

#[tauri::command]
pub fn window_minimize(app: AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.minimize();
    }
}

#[tauri::command]
pub fn window_maximize(app: AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        if win.is_maximized().unwrap_or(false) {
            let _ = win.unmaximize();
        } else {
            let _ = win.maximize();
        }
    }
}

#[tauri::command]
pub fn window_close(app: AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.close();
    }
}

#[tauri::command]
pub fn window_is_maximized(app: AppHandle) -> bool {
    app.get_webview_window("main")
        .and_then(|w| w.is_maximized().ok())
        .unwrap_or(false)
}

#[tauri::command]
pub async fn show_confirm(app: AppHandle, message: String) -> bool {
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .message(if message.trim().is_empty() {
            "¿Confirmas esta acción?".to_string()
        } else {
            message
        })
        .title("Confirmar acción")
        .kind(MessageDialogKind::Info)
        .buttons(MessageDialogButtons::OkCancelCustom(
            "Confirmar".to_string(),
            "Cancelar".to_string(),
        ))
        .show(move |confirmed| {
            let _ = tx.send(confirmed);
        });
    rx.await.unwrap_or(false)
}

#[tauri::command]
pub fn app_get_api_config(state: State<'_, DesktopAppState>) -> DesktopApiConfig {
    state.api_config.clone()
}

#[tauri::command]
pub fn app_get_startup_settings(app: AppHandle) -> StartupSettings {
    if cfg!(not(any(target_os = "windows", target_os = "linux"))) {
        return StartupSettings {
            supported: false,
            enabled: false,
            reason: Some("El inicio automático está disponible en Windows y Linux.".to_string()),
        };
    }
    if cfg!(debug_assertions) {
        return StartupSettings {
            supported: false,
            enabled: false,
            reason: Some("El inicio automático se habilita en la aplicación instalada, no en modo desarrollo.".to_string()),
        };
    }
    let enabled = app.autolaunch().is_enabled().unwrap_or(false);
    StartupSettings {
        supported: true,
        enabled,
        reason: None,
    }
}

#[tauri::command]
pub fn app_set_startup_settings(app: AppHandle, enabled: bool) -> StartupSettings {
    let current = app_get_startup_settings(app.clone());
    if !current.supported {
        return current;
    }
    if enabled {
        let _ = app.autolaunch().enable();
    } else {
        let _ = app.autolaunch().disable();
    }
    app_get_startup_settings(app)
}

#[tauri::command]
pub fn app_get_close_behavior(state: State<'_, DesktopAppState>) -> String {
    state.close_behavior.get().as_str().to_string()
}

#[tauri::command]
pub fn app_set_close_behavior(state: State<'_, DesktopAppState>, value: String) -> String {
    state.close_behavior.set(&value).as_str().to_string()
}

#[tauri::command]
pub fn manga_save_archive(
    state: State<'_, DesktopAppState>,
    request: SaveArchiveRequest,
) -> SaveArchiveResult {
    handle_save_archive(&request, &state.downloads_dir)
}

#[tauri::command]
pub async fn manga_download_chapter_offline(
    state: State<'_, DesktopAppState>,
    request: DownloadChapterOfflineRequest,
) -> Result<SaveArchiveResult, String> {
    let base_url = state.api_config.base_url.clone();
    let token = state.api_config.token.clone();
    let dl_dir = state.downloads_dir.clone();
    Ok(handle_download_chapter_offline(&request, &base_url, &token, &dl_dir).await)
}

#[tauri::command]
pub fn manga_list_offline_chapters(
    state: State<'_, DesktopAppState>,
    request: ListChaptersRequest,
) -> ListChaptersResponse {
    handle_list_chapters(&request, &state.downloads_dir)
}

#[tauri::command]
pub fn manga_read_offline_chapter(
    state: State<'_, DesktopAppState>,
    request: ReadChapterRequest,
) -> ReadOfflineChapterResult {
    handle_read_chapter(&request, &state.downloads_dir)
}

#[tauri::command]
pub fn manga_open_folder(app: AppHandle, state: State<'_, DesktopAppState>) -> OpenFolderResponse {
    let folder = manga_download_root(&state.downloads_dir);
    let _ = std::fs::create_dir_all(&folder);
    let folder_str = folder.to_string_lossy().to_string();
    let err = app.opener().open_path(&folder_str, None::<&str>).err().map(|e| e.to_string());
    OpenFolderResponse {
        path: folder_str,
        error: err,
    }
}

#[tauri::command]
pub async fn player_open(
    app: AppHandle,
    state: State<'_, DesktopAppState>,
    request: PlayerOpenRequest,
) -> Result<PlayerOpenResponse, String> {
    Ok(player_webview::open_player_window(&app, &state, &request))
}

#[tauri::command]
pub async fn player_attach(
    app: AppHandle,
    state: State<'_, DesktopAppState>,
    request: PlayerAttachRequest,
) -> Result<PlayerAttachResponse, String> {
    Ok(player_webview::attach_player_view(&app, &state, &request))
}

#[tauri::command]
pub fn player_reposition(
    app: AppHandle,
    state: State<'_, DesktopAppState>,
    bounds: PlayerBounds,
) -> OkResponse {
    player_webview::reposition_player_view(&app, &state, bounds)
}

#[tauri::command]
pub fn player_detach(app: AppHandle, state: State<'_, DesktopAppState>) -> OkResponse {
    player_webview::detach_player_view(&app, &state)
}

#[tauri::command]
pub fn adblock_get_stats(state: State<'_, DesktopAppState>) -> AdblockStats {
    state.player.adblock_session.get_stats(
        state.player.adblock_engine.blacklist_len(),
        state.player.adblock_engine.whitelist_len(),
    )
}

#[tauri::command]
pub fn adblock_get_log(state: State<'_, DesktopAppState>) -> Vec<BlockEvent> {
    state.player.adblock_session.get_log()
}

#[tauri::command]
pub fn adblock_toggle(state: State<'_, DesktopAppState>, enabled: bool) -> AdblockToggleResponse {
    state.player.adblock_session.toggle(enabled)
}

#[tauri::command]
pub fn adblock_reset_stats(state: State<'_, DesktopAppState>) -> AdblockResetResponse {
    state.player.adblock_session.reset_stats()
}

#[tauri::command]
pub fn shell_open_external(app: AppHandle, url: String) {
    if let Some(safe) = is_safe_external_url(&url) {
        let _ = app.opener().open_url(safe, None::<&str>);
    }
}

#[tauri::command]
pub fn shell_open_path(app: AppHandle, state: State<'_, DesktopAppState>, file_path: String) {
    // Authoritative S8 guard: only allow opening canonical paths inside MapleVault roots.
    if let Ok(safe_path) = validate_safe_local_path(&file_path, &state.allowed_roots) {
        let _ = app.opener().open_path(safe_path.to_string_lossy().to_string(), None::<&str>);
    }
}

#[tauri::command]
pub fn shell_show_item(app: AppHandle, state: State<'_, DesktopAppState>, file_path: String) {
    if let Ok(safe_path) = validate_safe_local_path(&file_path, &state.allowed_roots) {
        let _ = app.opener().reveal_item_in_dir(safe_path);
    }
}
