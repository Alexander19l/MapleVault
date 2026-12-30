use crate::DesktopAppState;
use maplevault_desktop_core::player_state::{
    OkResponse, PlayerAttachResponse, PlayerOpenResponse,
};
use maplevault_player_poc::adblock_engine::{ADBLOCK_CSS, ADBLOCK_JS, PLAYER_USER_AGENT};
use maplevault_player_poc::player_request::{PlayerAttachRequest, PlayerBounds, PlayerOpenRequest};
use tauri::{AppHandle, LogicalPosition, LogicalSize, Manager, WebviewBuilder, WebviewUrl, WebviewWindowBuilder};

const PLAYER_WINDOW_LABEL: &str = "player-window";
const PLAYER_VIEW_LABEL: &str = "player-inline";

fn player_wrapper_base_url(app: &AppHandle) -> String {
    let mut candidates = Vec::new();
    if let Ok(dir) = app.path().resource_dir() {
        candidates.push(dir.join("resources").join("player.html"));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            candidates.push(parent.join("resources").join("player.html"));
        }
    }
    candidates.push(
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("resources")
            .join("player.html"),
    );

    for p in candidates {
        if p.exists() {
            if let Ok(url) = url::Url::from_file_path(p) {
                return url.to_string();
            }
        }
    }
    "http://tauri.localhost/player.html".to_string()
}

fn should_allow_player_navigation(state: &DesktopAppState, target_url: &url::Url) -> bool {
    let scheme = target_url.scheme();
    if !matches!(scheme, "http" | "https" | "file") {
        return false;
    }
    if matches!(scheme, "http" | "https") && state.player.adblock_session.is_enabled() {
        let decision = state.player.adblock_engine.should_block(
            target_url.as_str(),
            "",
            maplevault_player_poc::adblock_engine::ResourceType::SubFrame,
        );
        if decision.blocked {
            state.player.adblock_session.record_block(
                maplevault_player_poc::adblock_logger::BlockEventType::BlockedAdRequest,
                target_url.as_str(),
                Some("sub_frame"),
                None,
            );
            return false;
        }
    }
    true
}

fn injection_script() -> String {
    format!(
        r#"
        (function() {{
          try {{
            const s = document.createElement('style');
            s.textContent = {css:?};
            (document.head || document.documentElement).appendChild(s);
          }} catch (_) {{}}
        }})();
        {js}
        "#,
        css = ADBLOCK_CSS,
        js = ADBLOCK_JS
    )
}

#[cfg(windows)]
fn install_platform_protection(webview: &tauri::Webview, state: &DesktopAppState) {
    use maplevault_player_poc::adblock_engine::ResourceType;
    use maplevault_player_poc::adblock_logger::BlockEventType;
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2Settings2, COREWEBVIEW2_WEB_RESOURCE_CONTEXT,
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT,
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE,
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MEDIA, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT,
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST,
    };
    use webview2_com::{
        NewWindowRequestedEventHandler, WebResourceRequestedEventHandler,
    };
    use windows::core::{HSTRING, Interface, PWSTR};

    let engine = state.player.adblock_engine.clone();
    let session = state.player.adblock_session.clone();
    let player_ctrl = state.player.clone();
    let script = injection_script();

    let _ = webview.with_webview(move |platform_wv| unsafe {
        let Ok(core) = platform_wv.controller().CoreWebView2() else {
            return;
        };

        // 1. Standard Chrome User-Agent (mirrors PLAYER_USER_AGENT)
        if let Ok(settings) = core.Settings() {
            if let Ok(settings2) = settings.cast::<ICoreWebView2Settings2>() {
                let _ = settings2.SetUserAgent(&HSTRING::from(PLAYER_USER_AGENT));
            }
        }

        // 2. Inject guarded ADBLOCK_CSS + ADBLOCK_JS on every document created
        let _ = core.AddScriptToExecuteOnDocumentCreated(&HSTRING::from(script), None);

        // 3. Block popups / new windows
        let popup_session = session.clone();
        let mut nw_token = 0i64;
        let _ = core.add_NewWindowRequested(
            &NewWindowRequestedEventHandler::create(Box::new(move |_sender, args| {
                if let Some(args) = args {
                    if popup_session.is_enabled() {
                        let _ = args.SetHandled(true);
                        popup_session.record_block(
                            BlockEventType::BlockedPopup,
                            "popup",
                            Some("newWindow"),
                            None,
                        );
                    }
                }
                Ok(())
            })),
            &mut nw_token,
        );

        // 4. Intercept network requests: adblock-rust + SURGICAL subFrame-only Referer injection
        let _ = core.AddWebResourceRequestedFilter(
            &HSTRING::from("*"),
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
        );
        let env_opt = core
            .cast::<webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2_2>()
            .ok()
            .and_then(|c2| c2.Environment().ok());
        let mut wr_token = 0i64;
        let _ = core.add_WebResourceRequested(
            &WebResourceRequestedEventHandler::create(Box::new(move |_sender, args| {
                let Some(args) = args else {
                    return Ok(());
                };
                let Ok(req) = args.Request() else {
                    return Ok(());
                };
                let mut uri_raw = PWSTR::null();
                if req.Uri(&mut uri_raw).is_err() || uri_raw.is_null() {
                    return Ok(());
                }
                let url_str = uri_raw.to_string().unwrap_or_default();
                let mut ctx = COREWEBVIEW2_WEB_RESOURCE_CONTEXT::default();
                let _ = args.ResourceContext(&mut ctx);

                let res_type = match ctx {
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT => ResourceType::SubFrame,
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT => ResourceType::Script,
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST => ResourceType::Xhr,
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH => ResourceType::Fetch,
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MEDIA => ResourceType::Media,
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE => ResourceType::Image,
                    _ => ResourceType::Other,
                };

                // AdBlock evaluation (0.42 us/req native Rust)
                if session.is_enabled() {
                    let decision = engine.should_block(&url_str, "", res_type);
                    if decision.blocked {
                        session.record_block(
                            BlockEventType::BlockedAdRequest,
                            &url_str,
                            Some(res_type.as_adblock_str()),
                            None,
                        );
                        if let Some(ref env) = env_opt {
                            if let Ok(resp) = env.CreateWebResourceResponse(
                                None,
                                403,
                                &HSTRING::from("Blocked"),
                                &HSTRING::from("Content-Type: text/plain"),
                            ) {
                                let _ = args.SetResponse(&resp);
                            }
                        }
                        return Ok(());
                    }
                }

                // Surgical Referer injection: ONLY on subFrame document requests.
                // NEVER override XHR/Fetch/Media (breaks HLS CDN segments).
                if res_type == ResourceType::SubFrame {
                    if let Some(referer) = player_ctrl.referer_for_subframe(&url_str) {
                        if let Ok(headers) = req.Headers() {
                            let _ = headers.SetHeader(
                                &HSTRING::from("Referer"),
                                &HSTRING::from(referer),
                            );
                        }
                    }
                }

                Ok(())
            })),
            &mut wr_token,
        );
    });
}

#[cfg(target_os = "linux")]
const WEBKIT_FILTER_ID: &str = "maplevault-adblock-v2";

#[cfg(target_os = "linux")]
pub fn webkit_filter_store_dir(data_dir: &std::path::Path) -> std::path::PathBuf {
    data_dir.join("webkit_filters")
}

#[cfg(target_os = "linux")]
unsafe extern "C" fn on_webkit_filter_saved(
    source_object: *mut glib::gobject_ffi::GObject,
    res: *mut gio_sys::GAsyncResult,
    user_data: glib::ffi::gpointer,
) {
    let store = source_object as *mut webkit2gtk_sys::WebKitUserContentFilterStore;
    let manager = user_data as *mut webkit2gtk_sys::WebKitUserContentManager;
    let mut err: *mut glib::ffi::GError = std::ptr::null_mut();
    let filter = webkit2gtk_sys::webkit_user_content_filter_store_save_finish(store, res, &mut err);
    if !filter.is_null() {
        if !manager.is_null() {
            webkit2gtk_sys::webkit_user_content_manager_add_filter(manager, filter);
            eprintln!("[PlayerProtection] WebKitUserContentFilter nativo aplicado ({WEBKIT_FILTER_ID}).");
        } else {
            eprintln!("[PlayerProtection] WebKitUserContentFilter precompilado ({WEBKIT_FILTER_ID}).");
        }
        webkit2gtk_sys::webkit_user_content_filter_unref(filter);
    } else if !err.is_null() {
        let msg = if !(*err).message.is_null() {
            std::ffi::CStr::from_ptr((*err).message).to_string_lossy().into_owned()
        } else {
            "error desconocido".to_string()
        };
        eprintln!("[PlayerProtection] Error compilando WebKitUserContentFilter: {msg}");
        glib::ffi::g_error_free(err);
    }
    if !manager.is_null() {
        glib::gobject_ffi::g_object_unref(manager as *mut glib::gobject_ffi::GObject);
    }
    if !store.is_null() {
        glib::gobject_ffi::g_object_unref(store as *mut glib::gobject_ffi::GObject);
    }
}

#[cfg(target_os = "linux")]
struct FilterLoadCtx {
    manager: *mut webkit2gtk_sys::WebKitUserContentManager,
    json: Vec<u8>,
}

#[cfg(target_os = "linux")]
unsafe extern "C" fn on_webkit_filter_loaded(
    source_object: *mut glib::gobject_ffi::GObject,
    res: *mut gio_sys::GAsyncResult,
    user_data: glib::ffi::gpointer,
) {
    let store = source_object as *mut webkit2gtk_sys::WebKitUserContentFilterStore;
    let ctx = Box::from_raw(user_data as *mut FilterLoadCtx);
    let mut err: *mut glib::ffi::GError = std::ptr::null_mut();
    let filter = webkit2gtk_sys::webkit_user_content_filter_store_load_finish(store, res, &mut err);
    if !filter.is_null() {
        if !ctx.manager.is_null() {
            webkit2gtk_sys::webkit_user_content_manager_add_filter(ctx.manager, filter);
            eprintln!("[PlayerProtection] WebKitUserContentFilter nativo aplicado ({WEBKIT_FILTER_ID}).");
            glib::gobject_ffi::g_object_unref(ctx.manager as *mut glib::gobject_ffi::GObject);
        }
        webkit2gtk_sys::webkit_user_content_filter_unref(filter);
        glib::gobject_ffi::g_object_unref(store as *mut glib::gobject_ffi::GObject);
        return;
    }
    if !err.is_null() {
        glib::ffi::g_error_free(err);
    }
    // Filter not yet compiled on disk — compile & save now (transfers manager & store ownership)
    let id = std::ffi::CString::new(WEBKIT_FILTER_ID).expect("valid filter id");
    let gbytes = glib::Bytes::from_owned(ctx.json);
    let raw_bytes: *mut glib::ffi::GBytes = glib::translate::ToGlibPtr::to_glib_none(&gbytes).0;
    webkit2gtk_sys::webkit_user_content_filter_store_save(
        store,
        id.as_ptr(),
        raw_bytes,
        std::ptr::null_mut(),
        Some(on_webkit_filter_saved),
        ctx.manager as glib::ffi::gpointer,
    );
}

#[cfg(target_os = "linux")]
pub fn precompile_webkit_content_filter(store_dir: &std::path::Path) {
    let _ = std::fs::create_dir_all(store_dir);
    let path_str = store_dir.to_string_lossy().into_owned();
    let Ok(c_path) = std::ffi::CString::new(path_str) else {
        return;
    };
    let Ok(id) = std::ffi::CString::new(WEBKIT_FILTER_ID) else {
        return;
    };
    let json = maplevault_player_poc::adblock_engine::build_webkit_content_blocker_json().into_bytes();
    unsafe {
        let store = webkit2gtk_sys::webkit_user_content_filter_store_new(c_path.as_ptr());
        if store.is_null() {
            return;
        }
        let gbytes = glib::Bytes::from_owned(json);
        let raw_bytes: *mut glib::ffi::GBytes = glib::translate::ToGlibPtr::to_glib_none(&gbytes).0;
        webkit2gtk_sys::webkit_user_content_filter_store_save(
            store,
            id.as_ptr(),
            raw_bytes,
            std::ptr::null_mut(),
            Some(on_webkit_filter_saved),
            std::ptr::null_mut(),
        );
    }
}

#[cfg(target_os = "linux")]
fn install_platform_protection(webview: &tauri::Webview, state: &DesktopAppState) {
    use glib::translate::ToGlibPtr;
    use webkit2gtk::SettingsExt;
    use webkit2gtk::WebViewExt;

    let store_dir = webkit_filter_store_dir(&state.db_dir);
    let adblock_enabled = state.player.adblock_session.is_enabled();

    let _ = webview.with_webview(move |platform_wv| {
        let inner: webkit2gtk::WebView = platform_wv.inner();

        // 1. Disable automatic window.open popups natively inside WebKitGTK settings
        if let Some(settings) = inner.settings() {
            settings.set_javascript_can_open_windows_automatically(false);
        }

        if !adblock_enabled {
            return;
        }

        // 2. Attach native C++ WebKitUserContentFilter blocking ads/VAST/IMA/trackers at network level
        let _ = std::fs::create_dir_all(&store_dir);
        let path_str = store_dir.to_string_lossy().into_owned();
        let Ok(c_path) = std::ffi::CString::new(path_str) else {
            return;
        };
        let Ok(id) = std::ffi::CString::new(WEBKIT_FILTER_ID) else {
            return;
        };
        let json = maplevault_player_poc::adblock_engine::build_webkit_content_blocker_json()
            .into_bytes();

        unsafe {
            let raw_wv: *mut webkit2gtk_sys::WebKitWebView = inner.to_glib_none().0;
            let manager = webkit2gtk_sys::webkit_web_view_get_user_content_manager(raw_wv);
            if manager.is_null() {
                return;
            }
            let store = webkit2gtk_sys::webkit_user_content_filter_store_new(c_path.as_ptr());
            if store.is_null() {
                return;
            }
            glib::gobject_ffi::g_object_ref(manager as *mut glib::gobject_ffi::GObject);
            let ctx = Box::new(FilterLoadCtx { manager, json });
            webkit2gtk_sys::webkit_user_content_filter_store_load(
                store,
                id.as_ptr(),
                std::ptr::null_mut(),
                Some(on_webkit_filter_loaded),
                Box::into_raw(ctx) as glib::ffi::gpointer,
            );
        }

        eprintln!(
            "[PlayerProtection] Linux WebKitGTK activo: javascript_can_open_windows_automatically(false) + WebKitUserContentFilter ({WEBKIT_FILTER_ID}) + on_new_window DENY + JS/CSS."
        );
    });
}

#[cfg(not(any(windows, target_os = "linux")))]
fn install_platform_protection(_webview: &tauri::Webview, _state: &DesktopAppState) {
    eprintln!(
        "[PlayerProtection] Plataforma activa: on_new_window DENY + adblock-rust en navegación + CSS/JS en todos los iframes."
    );
}

pub fn open_player_window(
    app: &AppHandle,
    state: &DesktopAppState,
    req: &PlayerOpenRequest,
) -> PlayerOpenResponse {
    let base_url = player_wrapper_base_url(app);
    let target = match state.player.prepare_player_open(req, &base_url) {
        Ok(t) => t,
        Err(err) => {
            return PlayerOpenResponse {
                opened: false,
                error: Some(err),
            }
        }
    };

    let Ok(parsed_nav) = url::Url::parse(&target.navigation_url) else {
        return PlayerOpenResponse {
            opened: false,
            error: Some("URL de navegación inválida.".to_string()),
        };
    };

    if let Some(existing) = app.get_webview_window(PLAYER_WINDOW_LABEL) {
        let _ = existing.set_title(&target.title);
        let _ = existing.navigate(parsed_nav);
        let _ = existing.show();
        let _ = existing.set_focus();
        return PlayerOpenResponse {
            opened: true,
            error: None,
        };
    }

    let script = injection_script();
    let nav_app = app.clone();
    let nw_app = app.clone();
    let mut builder = WebviewWindowBuilder::new(app, PLAYER_WINDOW_LABEL, WebviewUrl::External(parsed_nav))
        .title(&target.title)
        .inner_size(960.0, 540.0)
        .min_inner_size(640.0, 360.0)
        .user_agent(PLAYER_USER_AGENT)
        .initialization_script_for_all_frames(&script)
        .on_navigation(move |nav_url| {
            nav_app
                .try_state::<DesktopAppState>()
                .map(|st| should_allow_player_navigation(&st, nav_url))
                .unwrap_or(false)
        })
        .on_new_window(move |url, _features| {
            if let Some(st) = nw_app.try_state::<DesktopAppState>() {
                if st.player.adblock_session.is_enabled() {
                    st.player.adblock_session.record_block(
                        maplevault_player_poc::adblock_logger::BlockEventType::BlockedPopup,
                        url.as_str(),
                        Some("newWindow"),
                        None,
                    );
                }
            }
            tauri::webview::NewWindowResponse::Deny
        });
    if let Some(icon) = app.default_window_icon() {
        builder = match builder.icon(icon.clone()) {
            Ok(b) => b,
            Err(err) => {
                return PlayerOpenResponse {
                    opened: false,
                    error: Some(err.to_string()),
                };
            }
        };
    }
    let built = builder.build();

    match built {
        Ok(win) => {
            install_platform_protection(win.as_ref(), state);
            let player_ctrl = state.player.clone();
            win.on_window_event(move |ev| {
                if let tauri::WindowEvent::Destroyed = ev {
                    player_ctrl.detach_window();
                }
            });
            PlayerOpenResponse {
                opened: true,
                error: None,
            }
        }
        Err(err) => PlayerOpenResponse {
            opened: false,
            error: Some(err.to_string()),
        },
    }
}

pub fn attach_player_view(
    app: &AppHandle,
    state: &DesktopAppState,
    req: &PlayerAttachRequest,
) -> PlayerAttachResponse {
    let base_url = player_wrapper_base_url(app);
    let prepared = match state.player.prepare_player_attach(req, &base_url) {
        Ok(p) => p,
        Err(err) => {
            return PlayerAttachResponse {
                attached: false,
                error: Some(err),
            }
        }
    };

    let Ok(parsed_nav) = url::Url::parse(&prepared.target.navigation_url) else {
        return PlayerAttachResponse {
            attached: false,
            error: Some("URL de navegación inválida.".to_string()),
        };
    };

    let Some(main_win) = app.get_webview_window("main") else {
        return PlayerAttachResponse {
            attached: false,
            error: Some("Ventana principal no disponible.".to_string()),
        };
    };

    if let Some(existing) = main_win.get_webview(PLAYER_VIEW_LABEL) {
        let _ = existing.set_position(LogicalPosition::new(prepared.bounds.x, prepared.bounds.y));
        let _ = existing.set_size(LogicalSize::new(prepared.bounds.width, prepared.bounds.height));
        let _ = existing.navigate(parsed_nav);
        return PlayerAttachResponse {
            attached: true,
            error: None,
        };
    }

    let script = injection_script();
    let nav_app = app.clone();
    let nw_app = app.clone();
    let builder = WebviewBuilder::new(PLAYER_VIEW_LABEL, WebviewUrl::External(parsed_nav))
        .user_agent(PLAYER_USER_AGENT)
        .initialization_script_for_all_frames(&script)
        .on_navigation(move |nav_url| {
            nav_app
                .try_state::<DesktopAppState>()
                .map(|st| should_allow_player_navigation(&st, nav_url))
                .unwrap_or(false)
        })
        .on_new_window(move |url, _features| {
            if let Some(st) = nw_app.try_state::<DesktopAppState>() {
                if st.player.adblock_session.is_enabled() {
                    st.player.adblock_session.record_block(
                        maplevault_player_poc::adblock_logger::BlockEventType::BlockedPopup,
                        url.as_str(),
                        Some("newWindow"),
                        None,
                    );
                }
            }
            tauri::webview::NewWindowResponse::Deny
        });

    let Some(parent_window) = app.get_window("main") else {
        return PlayerAttachResponse {
            attached: false,
            error: Some("Ventana principal no disponible.".to_string()),
        };
    };
    match parent_window.add_child(
        builder,
        LogicalPosition::new(prepared.bounds.x, prepared.bounds.y),
        LogicalSize::new(prepared.bounds.width, prepared.bounds.height),
    ) {
        Ok(wv) => {
            install_platform_protection(&wv, state);
            PlayerAttachResponse {
                attached: true,
                error: None,
            }
        }
        Err(err) => PlayerAttachResponse {
            attached: false,
            error: Some(err.to_string()),
        },
    }
}

pub fn reposition_player_view(
    app: &AppHandle,
    state: &DesktopAppState,
    bounds: PlayerBounds,
) -> OkResponse {
    let Some(valid) = state.player.update_view_bounds(bounds) else {
        return OkResponse { ok: false };
    };
    if let Some(main_win) = app.get_webview_window("main") {
        if let Some(wv) = main_win.get_webview(PLAYER_VIEW_LABEL) {
            let _ = wv.set_position(LogicalPosition::new(valid.x, valid.y));
            let _ = wv.set_size(LogicalSize::new(valid.width, valid.height));
            return OkResponse { ok: true };
        }
    }
    OkResponse { ok: false }
}

pub fn detach_player_view(app: &AppHandle, state: &DesktopAppState) -> OkResponse {
    state.player.detach_view();
    if let Some(main_win) = app.get_webview_window("main") {
        if let Some(wv) = main_win.get_webview(PLAYER_VIEW_LABEL) {
            let _ = wv.close();
        }
    }
    OkResponse { ok: true }
}
