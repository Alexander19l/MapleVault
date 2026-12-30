use serde::{Deserialize, Serialize};
use url::Url;

pub const MAX_PLAYER_URL_LEN: usize = 4096;
pub const MAX_PLAYER_LABEL_LEN: usize = 100;
pub const MAX_BOUNDS_COORD: f64 = 16_384.0;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum PlayerWindowMode {
    Embedded,
    Direct,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct PlayerBounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl PlayerBounds {
    pub fn validate(self) -> Option<Self> {
        let coords = [self.x, self.y, self.width, self.height];
        if coords.iter().any(|v| !v.is_finite()) {
            return None;
        }
        if self.x.abs() > MAX_BOUNDS_COORD
            || self.y.abs() > MAX_BOUNDS_COORD
            || self.width <= 0.0
            || self.height <= 0.0
            || self.width > MAX_BOUNDS_COORD
            || self.height > MAX_BOUNDS_COORD
        {
            return None;
        }
        Some(self)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PlayerOpenRequest {
    pub url: Option<String>,
    pub title: Option<String>,
    pub server: Option<String>,
    pub referer: Option<String>,
    pub mode: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PlayerAttachRequest {
    pub url: Option<String>,
    pub title: Option<String>,
    pub server: Option<String>,
    pub referer: Option<String>,
    pub mode: Option<String>,
    pub bounds: Option<PlayerBounds>,
}

/// Mirrors `getSafePlayerUrl` in `app/desktop/electron/playerRequest.ts`.
pub fn get_safe_player_url(value: Option<&str>) -> Option<String> {
    let raw = value?.trim();
    if raw.is_empty() || raw.len() > MAX_PLAYER_URL_LEN {
        return None;
    }
    let parsed = Url::parse(raw).ok()?;
    if !matches!(parsed.scheme(), "http" | "https")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return None;
    }
    Some(parsed.to_string())
}

pub fn get_safe_player_referer(value: Option<&str>) -> Option<String> {
    get_safe_player_url(value)
}

pub fn get_safe_player_window_mode(value: Option<&str>) -> PlayerWindowMode {
    if value == Some("direct") {
        PlayerWindowMode::Direct
    } else {
        PlayerWindowMode::Embedded
    }
}

pub fn sanitize_player_label(value: Option<&str>, fallback: &str) -> String {
    let Some(raw) = value else {
        return fallback.to_string();
    };
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(MAX_PLAYER_LABEL_LEN)
        .collect();
    if cleaned.is_empty() {
        fallback.to_string()
    } else {
        cleaned
    }
}
