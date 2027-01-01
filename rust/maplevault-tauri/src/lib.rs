mod commands;
mod player_webview;

use maplevault_desktop_core::config::{
    start_embedded_backend, CloseBehavior, CloseBehaviorState, DesktopApiConfig,
    EmbeddedBackendHandle,
};
use maplevault_desktop_core::manga_offline::manga_download_root;
use maplevault_desktop_core::player_state::PlayerControllerState;
use std::path::PathBuf;
use std::sync::Mutex;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Manager, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_autostart::MacosLauncher;
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

pub struct DesktopAppState {
    pub api_config: DesktopApiConfig,
    pub downloads_dir: PathBuf,
    pub db_dir: PathBuf,
    pub allowed_roots: Vec<PathBuf>,
    pub close_behavior: CloseBehaviorState,
    pub player: PlayerControllerState,
    pub is_quitting: Mutex<bool>,
    pub backend_handle: Mutex<Option<EmbeddedBackendHandle>>,
}

fn setup_tray(app: &tauri::AppHandle) -> tauri::Result<()> {
    let open_item = MenuItem::with_id(app, "open", "Abrir MapleVault", true, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "quit", "Cerrar por completo", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open_item, &quit_item])?;

    let mut builder = TrayIconBuilder::new()
        .menu(&menu)
        .tooltip("MapleVault se está ejecutando en segundo plano")
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => {
                if let Some(win) = app.get_webview_window("main") {
                    let _ = win.show();
                    let _ = win.unminimize();
                    let _ = win.set_focus();
                }
            }
            "quit" => {
                if let Some(state) = app.try_state::<DesktopAppState>() {
                    *state.is_quitting.lock().unwrap_or_else(|e| e.into_inner()) = true;
                }
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                if let Some(win) = tray.app_handle().get_webview_window("main") {
                    let _ = win.show();
                    let _ = win.unminimize();
                    let _ = win.set_focus();
                }
            }
        });

    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    let _ = builder.build(app)?;
    Ok(())
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            Some(vec![]),
        ))
        .setup(|app| {
            let data_dir = match std::env::var("MAPLEVAULT_DATA_DIR") {
                Ok(custom) if !custom.trim().is_empty() => PathBuf::from(custom.trim()),
                _ => app.path().app_data_dir()?,
            };
            std::fs::create_dir_all(&data_dir)?;
            let db_path = data_dir.join("database.sqlite");
            let downloads_dir = app.path().download_dir().unwrap_or_else(|_| data_dir.clone());
            let manga_root = manga_download_root(&downloads_dir);
            let logs_dir = data_dir.join("logs");

            let port_override = std::env::var("MAPLEVAULT_PORT")
                .ok()
                .and_then(|v| v.trim().parse::<u16>().ok())
                .filter(|&p| p > 0);
            let backend_handle =
                tauri::async_runtime::block_on(start_embedded_backend(db_path, port_override))
                    .map_err(|e| std::io::Error::other(e))?;
            let api_config = backend_handle.config.clone();
            eprintln!(
                "[MapleVault Desktop] Backend embebido listo en {} (datos: {})",
                api_config.base_url,
                data_dir.display()
            );

            let desktop_state = DesktopAppState {
                api_config,
                downloads_dir,
                db_dir: data_dir.clone(),
                allowed_roots: vec![manga_root, data_dir.clone()],
                close_behavior: CloseBehaviorState::new(CloseBehavior::Ask),
                player: PlayerControllerState::new(Some(logs_dir)),
                is_quitting: Mutex::new(false),
                backend_handle: Mutex::new(Some(backend_handle)),
            };
            app.manage(desktop_state);

            #[cfg(target_os = "linux")]
            player_webview::precompile_webkit_content_filter(&player_webview::webkit_filter_store_dir(&data_dir));

            let _ = setup_tray(app.handle());

            let mut main_builder = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                .title("MapleVault")
                .inner_size(1280.0, 800.0)
                .min_inner_size(1000.0, 700.0)
                .decorations(false)
                .background_color(tauri::window::Color(13, 15, 20, 255))
                .center()
                .on_page_load(|_window, payload| {
                    if matches!(payload.event(), tauri::webview::PageLoadEvent::Finished) {
                        eprintln!("[MapleVault Desktop] Main window loaded: {}", payload.url());
                    }
                })
                .initialization_script(maplevault_desktop_core::bridge::TAURI_ELECTRON_API_BRIDGE_JS);
            if let Some(icon) = app.default_window_icon() {
                main_builder = main_builder.icon(icon.clone())?;
            }
            let main_win = main_builder.build()?;

            #[cfg(target_os = "linux")]
            {
                let _ = main_win.with_webview(|platform_wv| {
                    use webkit2gtk::{CacheModel, SettingsExt, WebContextExt, WebViewExt};
                    let inner: webkit2gtk::WebView = platform_wv.inner();
                    if let Some(ctx) = inner.context() {
                        ctx.set_cache_model(CacheModel::WebBrowser);
                    }
                    if let Some(settings) = inner.settings() {
                        settings.set_enable_smooth_scrolling(true);
                    }
                });
            }

            let app_handle = app.handle().clone();
            main_win.on_window_event(move |event| {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    let Some(state) = app_handle.try_state::<DesktopAppState>() else {
                        return;
                    };
                    if *state.is_quitting.lock().unwrap_or_else(|e| e.into_inner()) {
                        return;
                    }
                    match state.close_behavior.get() {
                        CloseBehavior::Quit => {
                            *state.is_quitting.lock().unwrap_or_else(|e| e.into_inner()) = true;
                        }
                        CloseBehavior::Minimize => {
                            api.prevent_close();
                            if let Some(w) = app_handle.get_webview_window("main") {
                                let _ = w.hide();
                            }
                        }
                        CloseBehavior::Ask => {
                            api.prevent_close();
                            let ah = app_handle.clone();
                            app_handle
                                .dialog()
                                .message("¿Qué quieres hacer con MapleVault?")
                                .title("Cerrar MapleVault")
                                .kind(MessageDialogKind::Info)
                                .buttons(MessageDialogButtons::OkCancelCustom(
                                    "Minimizar".to_string(),
                                    "Cerrar".to_string(),
                                ))
                                .show(move |minimize| {
                                    if minimize {
                                        if let Some(w) = ah.get_webview_window("main") {
                                            let _ = w.hide();
                                        }
                                    } else {
                                        if let Some(st) = ah.try_state::<DesktopAppState>() {
                                            *st.is_quitting.lock().unwrap_or_else(|e| e.into_inner()) = true;
                                        }
                                        ah.exit(0);
                                    }
                                });
                        }
                    }
                }
            });

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::window_minimize,
            commands::window_maximize,
            commands::window_close,
            commands::window_is_maximized,
            commands::show_confirm,
            commands::app_get_api_config,
            commands::app_get_startup_settings,
            commands::app_set_startup_settings,
            commands::app_get_close_behavior,
            commands::app_set_close_behavior,
            commands::manga_save_archive,
            commands::manga_download_chapter_offline,
            commands::manga_list_offline_chapters,
            commands::manga_read_offline_chapter,
            commands::manga_open_folder,
            commands::player_open,
            commands::player_attach,
            commands::player_reposition,
            commands::player_detach,
            commands::adblock_get_stats,
            commands::adblock_get_log,
            commands::adblock_toggle,
            commands::adblock_reset_stats,
            commands::shell_open_external,
            commands::shell_open_path,
            commands::shell_show_item,
        ])
        .build(tauri::generate_context!())
        .expect("error al construir MapleVault Tauri v2")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                if let Some(state) = app.try_state::<DesktopAppState>() {
                    if let Some(handle) = state
                        .backend_handle
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .take()
                    {
                        tauri::async_runtime::block_on(handle.shutdown());
                    }
                }
            }
        });
}
