use maplevault_player_poc::adblock_engine::AdblockEngine;
use maplevault_player_poc::adblock_logger::AdblockSessionState;
use maplevault_player_poc::player_request::{
    get_safe_player_referer, get_safe_player_url, get_safe_player_window_mode,
    sanitize_player_label, PlayerAttachRequest, PlayerBounds, PlayerOpenRequest, PlayerWindowMode,
};
use maplevault_player_poc::request_context::{
    PlayerRequestContext, PlayerRequestOwner, PlayerRequestRegistry,
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use url::Url;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PreparedPlayerTarget {
    pub navigation_url: String,
    pub target_url: String,
    pub title: String,
    pub server: String,
    pub referer: Option<String>,
    pub mode: PlayerWindowMode,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PreparedPlayerAttach {
    pub target: PreparedPlayerTarget,
    pub bounds: PlayerBounds,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlayerOpenResponse {
    pub opened: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlayerAttachResponse {
    pub attached: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OkResponse {
    pub ok: bool,
}

struct LayoutState {
    registry: PlayerRequestRegistry,
    active_view_bounds: Option<PlayerBounds>,
    pre_fullscreen_bounds: Option<PlayerBounds>,
    window_loaded_url: Option<String>,
}

#[derive(Clone)]
pub struct PlayerControllerState {
    pub adblock_engine: Arc<AdblockEngine>,
    pub adblock_session: AdblockSessionState,
    layout: Arc<Mutex<LayoutState>>,
}

impl Default for PlayerControllerState {
    fn default() -> Self {
        Self::new(None)
    }
}

fn build_wrapper_url(base_url: &str, target_url: &str, title: &str) -> Result<String, String> {
    let mut parsed = Url::parse(base_url).map_err(|_| "URL base del reproductor inválida.".to_string())?;
    parsed
        .query_pairs_mut()
        .append_pair("url", target_url)
        .append_pair("title", title);
    Ok(parsed.to_string())
}

impl PlayerControllerState {
    pub fn new(adblock_log_dir: Option<PathBuf>) -> Self {
        Self {
            adblock_engine: Arc::new(AdblockEngine::new()),
            adblock_session: AdblockSessionState::new(adblock_log_dir),
            layout: Arc::new(Mutex::new(LayoutState {
                registry: PlayerRequestRegistry::new(),
                active_view_bounds: None,
                pre_fullscreen_bounds: None,
                window_loaded_url: None,
            })),
        }
    }

    fn prepare_target(
        &self,
        owner: PlayerRequestOwner,
        raw_url: Option<&str>,
        raw_title: Option<&str>,
        raw_server: Option<&str>,
        raw_referer: Option<&str>,
        raw_mode: Option<&str>,
        player_html_base_url: &str,
    ) -> Result<PreparedPlayerTarget, String> {
        let target_url = get_safe_player_url(raw_url)
            .ok_or_else(|| "La URL del reproductor no es válida.".to_string())?;
        let anime_title = sanitize_player_label(raw_title, "Anime");
        let server = sanitize_player_label(raw_server, "Servidor");
        let referer = get_safe_player_referer(raw_referer);
        let mode = get_safe_player_window_mode(raw_mode);

        if mode == PlayerWindowMode::Direct && referer.is_none() {
            return Err("La fuente directa no proporcionó un origen válido.".to_string());
        }

        let title = format!("MapleVault Player - {anime_title} - {server}");
        let navigation_url = match mode {
            PlayerWindowMode::Direct => target_url.clone(),
            PlayerWindowMode::Embedded => build_wrapper_url(player_html_base_url, &target_url, &title)?,
        };

        let ctx = referer.as_ref().map(|r| PlayerRequestContext {
            target_url: target_url.clone(),
            referer: r.clone(),
        });
        let mut layout = self.layout.lock().unwrap_or_else(|e| e.into_inner());
        layout.registry.set(owner, ctx);

        Ok(PreparedPlayerTarget {
            navigation_url,
            target_url,
            title,
            server,
            referer,
            mode,
        })
    }

    pub fn prepare_player_open(
        &self,
        req: &PlayerOpenRequest,
        player_html_base_url: &str,
    ) -> Result<PreparedPlayerTarget, String> {
        let target = self.prepare_target(
            PlayerRequestOwner::Window,
            req.url.as_deref(),
            req.title.as_deref(),
            req.server.as_deref(),
            req.referer.as_deref(),
            req.mode.as_deref(),
            player_html_base_url,
        )?;
        let mut layout = self.layout.lock().unwrap_or_else(|e| e.into_inner());
        layout.window_loaded_url = Some(target.navigation_url.clone());
        Ok(target)
    }

    pub fn prepare_player_attach(
        &self,
        req: &PlayerAttachRequest,
        player_html_base_url: &str,
    ) -> Result<PreparedPlayerAttach, String> {
        let bounds = req
            .bounds
            .and_then(PlayerBounds::validate)
            .ok_or_else(|| "Dimensiones del reproductor inválidas.".to_string())?;
        let target = self.prepare_target(
            PlayerRequestOwner::View,
            req.url.as_deref(),
            req.title.as_deref(),
            req.server.as_deref(),
            req.referer.as_deref(),
            req.mode.as_deref(),
            player_html_base_url,
        )?;
        let mut layout = self.layout.lock().unwrap_or_else(|e| e.into_inner());
        layout.active_view_bounds = Some(bounds);
        Ok(PreparedPlayerAttach { target, bounds })
    }

    pub fn update_view_bounds(&self, bounds: PlayerBounds) -> Option<PlayerBounds> {
        let valid = bounds.validate()?;
        let mut layout = self.layout.lock().unwrap_or_else(|e| e.into_inner());
        layout.active_view_bounds = Some(valid);
        Some(valid)
    }

    pub fn detach_view(&self) {
        let mut layout = self.layout.lock().unwrap_or_else(|e| e.into_inner());
        layout.registry.set(PlayerRequestOwner::View, None);
        layout.active_view_bounds = None;
        layout.pre_fullscreen_bounds = None;
    }

    pub fn detach_window(&self) {
        let mut layout = self.layout.lock().unwrap_or_else(|e| e.into_inner());
        layout.registry.set(PlayerRequestOwner::Window, None);
        layout.window_loaded_url = None;
    }

    pub fn enter_fullscreen(&self, full_bounds: PlayerBounds) -> Option<PlayerBounds> {
        let valid = full_bounds.validate()?;
        let mut layout = self.layout.lock().unwrap_or_else(|e| e.into_inner());
        if layout.pre_fullscreen_bounds.is_none() {
            layout.pre_fullscreen_bounds = layout.active_view_bounds;
        }
        layout.active_view_bounds = Some(valid);
        Some(valid)
    }

    pub fn leave_fullscreen(&self) -> Option<PlayerBounds> {
        let mut layout = self.layout.lock().unwrap_or_else(|e| e.into_inner());
        let restored = layout.pre_fullscreen_bounds.take();
        if let Some(b) = restored {
            layout.active_view_bounds = Some(b);
        }
        restored
    }

    pub fn referer_for_subframe(&self, request_url: &str) -> Option<String> {
        let layout = self.layout.lock().unwrap_or_else(|e| e.into_inner());
        maplevault_player_poc::adblock_engine::compute_referer_header(
            request_url,
            maplevault_player_poc::adblock_engine::ResourceType::SubFrame,
            &layout.registry,
        )
    }

    pub fn window_loaded_url(&self) -> Option<String> {
        self.layout
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .window_loaded_url
            .clone()
    }
}
