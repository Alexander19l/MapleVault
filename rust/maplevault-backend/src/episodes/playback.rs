use serde_json::{Map, Value};
use url::Url;

const STANDALONE_WINDOW_HOSTS: &[&str] = &["voe.sx", "zilla-networks.com"];
const DIRECT_WINDOW_HOSTS: &[&str] = &["pixeldrain.com"];
const BLOCKED_PLAYER_HOSTS: &[&str] = &[
    "gn1r5n.org",
    "myvidplay.com",
    "mixdroop.bz",
    "luluvdoo.com",
    "vgfplay.com",
    "filelions.top",
    "dooodster.com",
];

fn matches_host(hostname: &str, domains: &[&str]) -> bool {
    let h = hostname.to_ascii_lowercase();
    domains
        .iter()
        .any(|d| h == *d || h.ends_with(&format!(".{d}")))
}

pub fn is_blocked_player_host(url: &str) -> bool {
    Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| matches_host(h, BLOCKED_PLAYER_HOSTS)))
        .unwrap_or(false)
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
    server_name
        .to_ascii_lowercase()
        .split_whitespace()
        .any(|tok| tok == "hls")
}

fn safe_http_url(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > 4096 {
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

fn normalize_server(
    item: &Value,
    provider_id: &str,
    language: &str,
    referer: &str,
    force_window_all: bool,
    force_hls_window: bool,
) -> Option<Value> {
    let raw_url = item
        .get("url")
        .or_else(|| item.get("src"))
        .and_then(Value::as_str)?;
    let url = safe_http_url(raw_url)?;
    if is_blocked_player_host(&url) {
        return None;
    }
    let safe_referer = safe_http_url(referer)?;
    let server = item
        .get("server")
        .or_else(|| item.get("name"))
        .and_then(Value::as_str)
        .map(|s| s.trim().chars().take(80).collect::<String>())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Servidor".to_string());

    let requested_mode = item.get("playbackMode").and_then(Value::as_str);
    let playback_mode = match requested_mode {
        Some("direct-window") => "direct-window",
        Some("window") => "window",
        _ if requires_direct_window_player(&url) => "direct-window",
        _ if requires_standalone_window_player(&url)
            || force_window_all
            || (force_hls_window && requires_standalone_animeav1_player(&server)) =>
        {
            "window"
        }
        _ => "inline",
    };

    let mut map = item.as_object().cloned().unwrap_or_default();
    map.insert("server".to_string(), Value::String(server));
    map.insert("url".to_string(), Value::String(url));
    map.insert("providerId".to_string(), Value::String(provider_id.to_string()));
    map.insert("language".to_string(), Value::String(language.to_string()));
    map.insert("referer".to_string(), Value::String(safe_referer));
    map.insert("playbackMode".to_string(), Value::String(playback_mode.to_string()));
    Some(Value::Object(map))
}

pub fn decorate_playback_servers(
    value: &Value,
    provider_id: &str,
    language: &str,
    referer: &str,
    force_window_all: bool,
    force_hls_window: bool,
) -> Value {
    match value {
        Value::Array(arr) => Value::Array(
            arr.iter()
                .filter_map(|item| {
                    normalize_server(
                        item,
                        provider_id,
                        language,
                        referer,
                        force_window_all,
                        force_hls_window,
                    )
                })
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                if v.is_array() {
                    out.insert(
                        k.clone(),
                        decorate_playback_servers(
                            v,
                            provider_id,
                            language,
                            referer,
                            force_window_all,
                            force_hls_window,
                        ),
                    );
                } else {
                    out.insert(k.clone(), v.clone());
                }
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

pub fn prioritize_servers(value: &Value) -> Value {
    match value {
        Value::Array(arr) => {
            let mut items = arr.clone();
            items.sort_by_key(|item| {
                let name = item
                    .get("server")
                    .or_else(|| item.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if name.contains("mega") {
                    0u8
                } else if name.contains("jkplayer") || name.contains("desu") {
                    1u8
                } else if name.contains("okru") || name.contains("ok.ru") {
                    2u8
                } else if name.contains("mp4upload")
                    || name.contains("yourupload")
                    || name.contains("pdrain")
                    || name.contains("pixeldrain")
                    || name.contains("upnshare")
                {
                    3u8
                } else if name.contains("hls") {
                    4u8
                } else if name.contains("streamwish")
                    || name.contains("filemoon")
                    || name.contains("vidhide")
                {
                    5u8
                } else if name.contains("voe") {
                    6u8
                } else if name.contains("1fichier") {
                    7u8
                } else {
                    8u8
                }
            });
            Value::Array(items)
        }
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                out.insert(k.clone(), if v.is_array() { prioritize_servers(v) } else { v.clone() });
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn decorates_modes_and_prioritizes_mega_and_1fichier() {
        let raw = json!({
            "SUB": [
                { "server": "Voe", "url": "https://voe.sx/e/1" },
                { "server": "MixdropSpam", "url": "https://mixdroop.bz/e/spam" },
                { "server": "DeadLulu", "url": "https://luluvdoo.com/e/dead" },
                { "server": "DeadVgf", "url": "https://vgfplay.com/e/dead" },
                { "server": "PDrain", "url": "https://pixeldrain.com/u/abc" },
                { "server": "Mega", "url": "https://mega.nz/file/1" },
                { "server": "HLS", "url": "https://cdn.example/embed/1" },
                { "server": "Okru", "url": "https://ok.ru/videoembed/1" }
            ]
        });
        let dec = decorate_playback_servers(&raw, "animeav1", "es", "https://animeav1.com/media/x/1", false, true);
        let prio = prioritize_servers(&dec);
        let list = prio["SUB"].as_array().unwrap();
        assert_eq!(list.len(), 5);
        assert_eq!(list[0]["server"], "Mega");
        assert_eq!(list[0]["playbackMode"], "inline");
        assert_eq!(list[1]["server"], "Okru");
        assert_eq!(list[2]["server"], "PDrain");
        assert_eq!(list[2]["playbackMode"], "direct-window");
        assert_eq!(list[3]["server"], "HLS");
        assert_eq!(list[3]["playbackMode"], "window");
        assert_eq!(list[4]["server"], "Voe");
        assert_eq!(list[4]["playbackMode"], "window");
    }
}
