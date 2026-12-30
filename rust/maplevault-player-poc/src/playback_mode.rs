use serde::{Deserialize, Serialize};
use url::Url;

/// Exact mirrors of `STANDALONE_WINDOW_HOSTS` and `DIRECT_WINDOW_HOSTS`
/// in `app/backend/src/episodes/playbackServer.ts`.
const STANDALONE_WINDOW_HOSTS: &[&str] = &["voe.sx", "zilla-networks.com"];
const DIRECT_WINDOW_HOSTS: &[&str] = &["pixeldrain.com"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlaybackMode {
    Inline,
    Window,
    DirectWindow,
}

fn matches_host(hostname: &str, domains: &[&str]) -> bool {
    let h = hostname.to_ascii_lowercase();
    domains
        .iter()
        .any(|d| h == *d || h.ends_with(&format!(".{d}")))
}

pub fn requires_standalone_window_player(url: &str) -> bool {
    Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| matches_host(h, STANDALONE_WINDOW_HOSTS)))
        .unwrap_or(false)
}

pub fn requires_direct_window_player(url: &str) -> bool {
    Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| matches_host(h, DIRECT_WINDOW_HOSTS)))
        .unwrap_or(false)
}

pub fn requires_standalone_animeav1_player(server_name: &str) -> bool {
    let lower = server_name.to_ascii_lowercase();
    lower.split_whitespace().any(|tok| tok == "hls")
}

pub fn resolve_playback_mode(server_name: &str, url: &str, force_window: bool) -> PlaybackMode {
    if requires_direct_window_player(url) {
        PlaybackMode::DirectWindow
    } else if requires_standalone_window_player(url)
        || force_window
        || requires_standalone_animeav1_player(server_name)
    {
        PlaybackMode::Window
    } else {
        PlaybackMode::Inline
    }
}
