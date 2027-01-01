use base64::{engine::general_purpose::STANDARD as BASE64_STD, Engine as _};
use regex::Regex;
use reqwest::Client;
use rusqlite::{params, OptionalExtension};
use scraper::{Html, Selector};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;
use url::Url;

use crate::db::Database;
use crate::scraping::identity::{find_best_anime_title_match, is_anime_title_match, normalize_anime_title, AnimeTitleCandidate};

const SOURCE_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const MAX_SERIES_PROBES: usize = 7;
const MAX_SERVERS_PER_EPISODE: usize = 6;
const UNSUPPORTED_PLAYER_HOSTS: &[&str] = &[
    "gn1r5n.org",
    "myvidplay.com",
    "mixdroop.bz",
    "luluvdoo.com",
    "vgfplay.com",
    "filelions.top",
    "dooodster.com",
];
const DIRECT_WINDOW_PLAYER_HOSTS: &[&str] = &["play.echovideo.ru", "play2.echovideo.ru"];
pub const EXTERNAL_EPISODE_LIST_CACHE_TTL: Duration = Duration::from_secs(60);
pub const EXTERNAL_SERIES_MISS_CACHE_TTL: Duration = Duration::from_secs(5 * 60);
const MAX_EPISODE_LIST_CACHE_ENTRIES: usize = 128;
const MAX_SERIES_MISS_CACHE_ENTRIES: usize = 256;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalEpisodeProviderDescriptor {
    pub id: String,
    pub label: String,
    pub language: String,
    pub base_url: String,
    pub stability: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExternalEpisode {
    pub id: String,
    pub number: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub url: String,
}

#[derive(Debug, Clone)]
pub struct AnimeEpisodeIdentity {
    pub id: i64,
    pub title: String,
    pub title_romaji: Option<String>,
    pub title_english: Option<String>,
}

#[derive(Debug, Clone)]
pub struct EpisodeSourceBinding {
    pub anime_id: i64,
    pub provider_id: String,
    pub external_key: String,
    pub source_title: String,
    pub source_url: String,
}

#[derive(Clone, Default)]
pub struct ExternalEpisodeState {
    pub episode_list_cache: Arc<Mutex<HashMap<String, (Instant, Vec<ExternalEpisode>)>>>,
    pub series_miss_cache: Arc<Mutex<HashMap<String, Instant>>>,
    pub animepahe_sitemap_cache: Arc<Mutex<Option<(Instant, Vec<String>)>>>,
}

pub fn get_external_provider_descriptors() -> Vec<ExternalEpisodeProviderDescriptor> {
    vec![
        ExternalEpisodeProviderDescriptor {
            id: "monoschinos".to_string(),
            label: "MonosChinos".to_string(),
            language: "es".to_string(),
            base_url: "https://vww.monoschinos2.net".to_string(),
            stability: "stable".to_string(),
        },
        ExternalEpisodeProviderDescriptor {
            id: "latanime".to_string(),
            label: "LatAnime".to_string(),
            language: "es".to_string(),
            base_url: "https://latanime.org".to_string(),
            stability: "stable".to_string(),
        },
        ExternalEpisodeProviderDescriptor {
            id: "gogoanime".to_string(),
            label: "Gogoanime".to_string(),
            language: "en".to_string(),
            base_url: "https://gogoanime.by".to_string(),
            stability: "beta".to_string(),
        },
        ExternalEpisodeProviderDescriptor {
            id: "animepahe".to_string(),
            label: "Animepahe".to_string(),
            language: "en".to_string(),
            base_url: "https://animepahe.ch".to_string(),
            stability: "beta".to_string(),
        },
        ExternalEpisodeProviderDescriptor {
            id: "aniwaves".to_string(),
            label: "Aniwaves".to_string(),
            language: "en".to_string(),
            base_url: "https://aniwaves.ru".to_string(),
            stability: "degraded".to_string(),
        },
        ExternalEpisodeProviderDescriptor {
            id: "aniwatch".to_string(),
            label: "Aniwatch".to_string(),
            language: "en".to_string(),
            base_url: "https://aniwatch.co.at".to_string(),
            stability: "degraded".to_string(),
        },
    ]
}

pub fn get_provider_descriptor(provider_id: &str) -> Option<ExternalEpisodeProviderDescriptor> {
    get_external_provider_descriptors()
        .into_iter()
        .find(|d| d.id == provider_id)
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

fn get_allowed_url(raw: &str, allowed_hosts: &[&str]) -> Option<String> {
    let mut parsed = Url::parse(raw).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    let ok = allowed_hosts
        .iter()
        .any(|h| host == *h || host.ends_with(&format!(".{h}")));
    if parsed.scheme() != "https" || !ok || !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    parsed.set_fragment(None);
    Some(parsed.to_string())
}

fn resolve_allowed_url(raw: &str, base_url: &str, allowed_hosts: &[&str]) -> Option<String> {
    let base = Url::parse(base_url).ok()?;
    let joined = base.join(raw).ok()?;
    get_allowed_url(joined.as_str(), allowed_hosts)
}

pub fn get_external_server_playback_mode(raw_url: &str) -> Option<&'static str> {
    let safe = safe_http_url(raw_url)?;
    let host = Url::parse(&safe).ok()?.host_str()?.to_ascii_lowercase();
    if UNSUPPORTED_PLAYER_HOSTS.contains(&host.as_str()) {
        return None;
    }
    if DIRECT_WINDOW_PLAYER_HOSTS.contains(&host.as_str()) {
        Some("direct-window")
    } else {
        Some("window")
    }
}

fn server_name_from_url(raw_url: &str) -> String {
    Url::parse(raw_url)
        .ok()
        .and_then(|u| {
            u.host_str()
                .map(|h| h.trim_start_matches("www.").split('.').next().unwrap_or("Servidor").to_string())
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Servidor".to_string())
}

fn aliases_for(anime: &AnimeEpisodeIdentity) -> Vec<String> {
    let mut out = Vec::new();
    for cand in [Some(anime.title.as_str()), anime.title_romaji.as_deref(), anime.title_english.as_deref()] {
        if let Some(s) = cand.map(str::trim).filter(|s| !s.is_empty()) {
            if !out.iter().any(|x| x == s) {
                out.push(s.to_string());
            }
        }
    }
    out
}

fn title_to_slug(s: &str) -> String {
    normalize_anime_title(s).replace(' ', "-")
}

fn get_series_title(html: &str) -> String {
    let doc = Html::parse_document(html);
    let sel = Selector::parse(".entry-title, .anime-title, .infox h1, h1").unwrap();
    if let Some(h) = doc.select(&sel).next() {
        let t = h.text().collect::<Vec<_>>().join(" ").split_whitespace().collect::<Vec<_>>().join(" ");
        if !t.is_empty() {
            return t;
        }
    }
    let t_sel = Selector::parse("title").unwrap();
    doc.select(&t_sel)
        .next()
        .map(|el| el.text().collect::<Vec<_>>().join(" ").trim().to_string())
        .unwrap_or_default()
}

pub fn parse_wordpress_episodes(html: &str, base_url: &str, provider_key: &str) -> Vec<ExternalEpisode> {
    let doc = Html::parse_document(html);
    let primary_sel = Selector::parse(".eplister a[href], .episodelist a[href], #episode_related a[href]").unwrap();
    let fallback_sel = Selector::parse("a[href*='episode-']").unwrap();
    let host = Url::parse(base_url).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default();
    let num_re = Regex::new(r"(?i)(?:episode|ep\.?|cap[ií]tulo)?\s*#?\s*(\d+(?:\.\d+)?)").unwrap();
    let href_re = Regex::new(r"(?i)(?:episode|ep)-(\d+)(?:-(\d+))?(?:-|\/|$)").unwrap();

    let anchors: Vec<_> = {
        let primary: Vec<_> = doc.select(&primary_sel).collect();
        if primary.is_empty() {
            doc.select(&fallback_sel).collect()
        } else {
            primary
        }
    };

    let mut by_num: HashMap<i64, ExternalEpisode> = HashMap::new();
    for a in anchors {
        let Some(raw_href) = a.value().attr("href") else {
            continue;
        };
        let Some(abs_url) = resolve_allowed_url(raw_href, base_url, &[host.as_str()]) else {
            continue;
        };
        let text = a.text().collect::<Vec<_>>().join(" ").split_whitespace().collect::<Vec<_>>().join(" ");
        let data_num = a.value().attr("data-number").or_else(|| a.value().attr("data-num"));
        let num_opt = data_num
            .and_then(|s| s.parse::<f64>().ok())
            .or_else(|| num_re.captures(&text).and_then(|c| c[1].parse::<f64>().ok()))
            .or_else(|| {
                href_re.captures(&abs_url).and_then(|c| {
                    let whole = &c[1];
                    if let Some(dec) = c.get(2) {
                        format!("{whole}.{}", dec.as_str()).parse::<f64>().ok()
                    } else {
                        whole.parse::<f64>().ok()
                    }
                })
            });
        let Some(num) = num_opt.filter(|n| n.is_finite() && *n > 0.0) else {
            continue;
        };
        let key = (num * 1000.0).round() as i64;
        by_num.insert(
            key,
            ExternalEpisode {
                id: format!("{provider_key}:{num}"),
                number: num,
                title: (!text.is_empty()).then_some(text),
                url: abs_url,
            },
        );
    }

    let mut out: Vec<ExternalEpisode> = by_num.into_values().collect();
    out.sort_by(|a, b| a.number.partial_cmp(&b.number).unwrap_or(std::cmp::Ordering::Equal));
    out
}

fn is_tracker_or_script_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.contains("googletagmanager.com")
        || lower.contains("google-analytics.com")
        || lower.contains("doubleclick.net")
        || lower.contains("googlesyndication.com")
        || lower.contains("popads.net")
        || lower.contains("adsterra.com")
        || lower.contains("exoclick.com")
        || lower.contains("cloudflareinsights.com")
        || lower.ends_with(".js")
        || lower.contains(".js?")
        || lower.ends_with(".css")
}

pub fn parse_wordpress_servers(html: &str, base_url: &str) -> Vec<Value> {
    let doc = Html::parse_document(html);
    let data_sel = Selector::parse("[data-src]").unwrap();
    let iframe_sel = Selector::parse("iframe[src]").unwrap();
    let Ok(base) = Url::parse(base_url) else {
        return Vec::new();
    };
    let mut servers = Vec::new();
    let mut seen = HashSet::new();

    for el in doc.select(&data_sel) {
        let Some(raw) = el.value().attr("data-src") else {
            continue;
        };
        let decoded = raw.replace("&amp;", "&");
        let Ok(joined) = base.join(&decoded) else {
            continue;
        };
        let Some(safe) = safe_http_url(joined.as_str()) else {
            continue;
        };
        if is_tracker_or_script_url(&safe) || !seen.insert(safe.clone()) {
            continue;
        }
        let name = el
            .value()
            .attr("data-type")
            .or_else(|| el.value().attr("data-server"))
            .map(str::to_string)
            .unwrap_or_else(|| el.text().collect::<Vec<_>>().join(" "))
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let label = if name.is_empty() { server_name_from_url(&safe) } else { name.chars().take(80).collect() };
        servers.push(json!({ "server": label, "url": safe }));
    }

    for el in doc.select(&iframe_sel) {
        let Some(raw) = el.value().attr("src") else {
            continue;
        };
        let decoded = raw.replace("&amp;", "&");
        let Ok(joined) = base.join(&decoded) else {
            continue;
        };
        let Some(safe) = safe_http_url(joined.as_str()) else {
            continue;
        };
        if is_tracker_or_script_url(&safe) || !seen.insert(safe.clone()) {
            continue;
        }
        servers.push(json!({ "server": server_name_from_url(&safe), "url": safe }));
    }
    servers.truncate(MAX_SERVERS_PER_EPISODE);
    servers
}

fn clean_latanime_title(raw: &str) -> String {
    let re = Regex::new(r"(?i)(?:\s+(?:latino|castellano|sub\s+espa[nñ]ol|espa[nñ]ol|sub|hd|s\d+))+\s*$").unwrap();
    re.replace(raw.trim(), "").trim().to_string()
}

pub fn parse_latanime_episodes(html: &str, base_url: &str, provider_key: &str) -> Vec<ExternalEpisode> {
    let doc = Html::parse_document(html);
    let sel = Selector::parse("a[href*='/ver/']").unwrap();
    let num_re = Regex::new(r"(?i)-episodio-(\d+(?:\.\d+)?)(?:/|\?|$)").unwrap();
    let mut by_num: HashMap<i64, ExternalEpisode> = HashMap::new();

    for a in doc.select(&sel) {
        let Some(href) = a.value().attr("href") else { continue };
        let Some(url) = resolve_allowed_url(href, base_url, &["latanime.org"]) else { continue };
        let Some(caps) = num_re.captures(&url) else { continue };
        let Some(num) = caps[1].parse::<f64>().ok().filter(|n| n.is_finite() && *n > 0.0) else { continue };
        let key = (num * 1000.0).round() as i64;
        if by_num.contains_key(&key) {
            continue;
        }
        let text = a.text().collect::<Vec<_>>().join(" ").split_whitespace().collect::<Vec<_>>().join(" ");
        by_num.insert(
            key,
            ExternalEpisode {
                id: format!("{provider_key}:{num}"),
                number: num,
                title: (!text.is_empty()).then_some(text),
                url,
            },
        );
    }

    let mut out: Vec<ExternalEpisode> = by_num.into_values().collect();
    out.sort_by(|a, b| a.number.partial_cmp(&b.number).unwrap_or(std::cmp::Ordering::Equal));
    out
}

pub fn parse_monoschinos_episodes(html: &str, slug: &str, provider_key: &str) -> Vec<ExternalEpisode> {
    let base = "https://vww.monoschinos2.net";
    let count_re = Regex::new(r#"(?i)data-e="(\d+)""#).unwrap();
    if let Some(caps) = count_re.captures(html) {
        if let Ok(total) = caps[1].parse::<usize>() {
            let clamped = total.clamp(0, 5000);
            if clamped > 0 {
                return (1..=clamped)
                    .map(|n| ExternalEpisode {
                        id: format!("{provider_key}:{n}"),
                        number: n as f64,
                        title: Some(format!("Episodio {n}")),
                        url: format!("{base}/ver/{slug}-episodio-{n}"),
                    })
                    .collect();
            }
        }
    }

    // Fallback: parse explicit /ver/{slug}-episodio-{n} links
    let doc = Html::parse_document(html);
    let sel = Selector::parse("a[href*='/ver/']").unwrap();
    let num_re = Regex::new(r"(?i)-episodio-(\d+(?:\.\d+)?)(?:/|\?|$)").unwrap();
    let mut by_num: HashMap<i64, ExternalEpisode> = HashMap::new();
    for a in doc.select(&sel) {
        let Some(href) = a.value().attr("href") else { continue };
        let Some(url) = resolve_allowed_url(href, base, &["vww.monoschinos2.net", "monoschinos2.net"]) else { continue };
        let Some(caps) = num_re.captures(&url) else { continue };
        let Some(num) = caps[1].parse::<f64>().ok().filter(|n| n.is_finite() && *n > 0.0) else { continue };
        let key = (num * 1000.0).round() as i64;
        by_num.entry(key).or_insert_with(|| ExternalEpisode {
            id: format!("{provider_key}:{num}"),
            number: num,
            title: Some(format!("Episodio {num}")),
            url,
        });
    }
    let mut out: Vec<ExternalEpisode> = by_num.into_values().collect();
    out.sort_by(|a, b| a.number.partial_cmp(&b.number).unwrap_or(std::cmp::Ordering::Equal));
    out
}

async fn find_monoschinos(client: &Client, anime: &AnimeEpisodeIdentity, aliases: &[String]) -> Option<EpisodeSourceBinding> {
    let base = "https://vww.monoschinos2.net";
    let alias_refs: Vec<&str> = aliases.iter().map(String::as_str).collect();
    let mut queries: Vec<String> = aliases.iter().take(3).cloned().collect();
    for alias in aliases.iter().take(2) {
        if let Some((prefix, _)) = alias.split_once(':') {
            let p = prefix.trim().to_string();
            if p.chars().count() >= 5 && !queries.contains(&p) {
                queries.push(p);
            }
        }
    }

    let mut by_slug: HashMap<String, (AnimeTitleCandidate, String)> = HashMap::new();
    for alias in queries {
        let q = url::form_urlencoded::byte_serialize(alias.as_bytes()).collect::<String>();
        let search_url = format!("{base}/animes?buscar={q}");
        let Ok((html, _)) = fetch_html(client, &search_url, base).await else {
            continue;
        };
        let doc = Html::parse_document(&html);
        let a_sel = Selector::parse("a[href*='/anime/']").unwrap();
        let h_sel = Selector::parse("h2, h3, h4, h5").unwrap();

        for a in doc.select(&a_sel) {
            let Some(href) = a.value().attr("href") else { continue };
            let Some(safe_url) = resolve_allowed_url(href, &format!("{base}/"), &["vww.monoschinos2.net", "monoschinos2.net"]) else {
                continue;
            };
            let Ok(parsed) = Url::parse(&safe_url) else { continue };
            let Some(slug) = parsed.path_segments().and_then(|mut s| s.nth(1)).map(str::to_string) else { continue };
            if slug.is_empty() || by_slug.contains_key(&slug) {
                continue;
            }
            let raw_title = a
                .select(&h_sel)
                .next()
                .map(|e| e.text().collect::<Vec<_>>().join(" ").split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| slug.replace('-', " "));
            let cleaned = clean_latanime_title(&raw_title);
            let match_title = if cleaned.is_empty() { raw_title } else { cleaned };
            let normalized_url = format!("{base}/anime/{slug}");
            by_slug.insert(
                slug.clone(),
                (AnimeTitleCandidate { slug, title: match_title }, normalized_url),
            );
        }

        if !by_slug.is_empty() {
            let mut candidates: Vec<AnimeTitleCandidate> = by_slug.values().map(|(c, _)| c.clone()).collect();
            candidates.sort_by_key(|c| {
                if !c.slug.contains("-latino") && !c.slug.contains("-castellano") {
                    0u8
                } else if c.slug.contains("-latino") {
                    1u8
                } else {
                    2u8
                }
            });
            if let Some(m) = find_best_anime_title_match(&alias_refs, &candidates) {
                if let Some((_, source_url)) = by_slug.get(&m.candidate.slug) {
                    return Some(EpisodeSourceBinding {
                        anime_id: anime.id,
                        provider_id: "monoschinos".to_string(),
                        external_key: m.candidate.slug,
                        source_title: m.candidate.title,
                        source_url: source_url.clone(),
                    });
                }
            }
        }
    }
    None
}

pub fn parse_latanime_servers(html: &str, source_url: &str) -> Value {
    let doc = Html::parse_document(html);
    let sel = Selector::parse("[data-player]").unwrap();
    let mut servers = Vec::new();
    let mut seen = HashSet::new();

    for el in doc.select(&sel) {
        let Some(encoded) = el.value().attr("data-player").filter(|s| !s.is_empty() && s.len() <= 8192) else {
            continue;
        };
        let Ok(bytes) = BASE64_STD.decode(encoded.as_bytes()) else { continue };
        let Ok(raw_url) = String::from_utf8(bytes) else { continue };
        let normalized = raw_url.trim().replace("mega.nz/file/", "mega.nz/embed/");
        let Some(url) = safe_http_url(&normalized) else { continue };
        if is_tracker_or_script_url(&url) || !seen.insert(url.clone()) {
            continue;
        }
        let Some(mode) = get_external_server_playback_mode(&url) else { continue };
        let text = el.text().collect::<Vec<_>>().join(" ").split_whitespace().collect::<Vec<_>>().join(" ");
        let label = if text.is_empty() { server_name_from_url(&url) } else { text.chars().take(60).collect() };
        servers.push(json!({ "server": label, "url": url, "playbackMode": mode }));
        if servers.len() >= MAX_SERVERS_PER_EPISODE {
            break;
        }
    }

    let lower_src = source_url.to_ascii_lowercase();
    let variant = if lower_src.contains("-latino") {
        "LAT"
    } else if lower_src.contains("-castellano") {
        "CAST"
    } else {
        "SUB"
    };
    let mut map = serde_json::Map::new();
    if !servers.is_empty() {
        map.insert(variant.to_string(), Value::Array(servers));
    }
    Value::Object(map)
}

pub fn parse_aniwaves_episodes(html: &str, base_url: &str, provider_key: &str) -> Vec<ExternalEpisode> {
    let doc = Html::parse_document(html);
    let sel = Selector::parse("a[data-num]").unwrap();
    let host = Url::parse(base_url).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for a in doc.select(&sel) {
        let Some(num) = a.value().attr("data-num").and_then(|s| s.parse::<f64>().ok()).filter(|n| n.is_finite() && *n > 0.0) else {
            continue;
        };
        let Some(href) = a.value().attr("href") else {
            continue;
        };
        let Some(url) = resolve_allowed_url(href, base_url, &[host.as_str()]) else {
            continue;
        };
        if !seen.insert((num * 1000.0).round() as i64) {
            continue;
        }
        let title = a
            .value()
            .attr("title")
            .map(str::to_string)
            .unwrap_or_else(|| a.text().collect::<Vec<_>>().join(" "))
            .trim()
            .to_string();
        out.push(ExternalEpisode {
            id: format!("{provider_key}:{num}"),
            number: num,
            title: (!title.is_empty()).then_some(title),
            url,
        });
    }
    out.sort_by(|a, b| a.number.partial_cmp(&b.number).unwrap_or(std::cmp::Ordering::Equal));
    out
}

pub fn parse_aniwatch_episodes(html: &str, base_url: &str) -> Vec<ExternalEpisode> {
    let doc = Html::parse_document(html);
    let sel = Selector::parse(".ep-item[data-id]").unwrap();
    let host = Url::parse(base_url).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for a in doc.select(&sel) {
        let Some(ep_id) = a.value().attr("data-id").filter(|s| !s.is_empty()) else {
            continue;
        };
        let Some(num) = a.value().attr("data-number").and_then(|s| s.parse::<f64>().ok()).filter(|n| n.is_finite() && *n > 0.0) else {
            continue;
        };
        let Some(href) = a.value().attr("href") else {
            continue;
        };
        let Some(url) = resolve_allowed_url(href, base_url, &[host.as_str()]) else {
            continue;
        };
        if !seen.insert((num * 1000.0).round() as i64) {
            continue;
        }
        let title = a
            .value()
            .attr("title")
            .map(str::to_string)
            .unwrap_or_else(|| a.text().collect::<Vec<_>>().join(" "))
            .trim()
            .to_string();
        out.push(ExternalEpisode {
            id: ep_id.to_string(),
            number: num,
            title: (!title.is_empty()).then_some(title),
            url,
        });
    }
    out.sort_by(|a, b| a.number.partial_cmp(&b.number).unwrap_or(std::cmp::Ordering::Equal));
    out
}

pub fn parse_aniwatch_servers(html: &str) -> Value {
    let doc = Html::parse_document(html);
    let sel = Selector::parse(".server-item[data-hash]").unwrap();
    let mut sub: Vec<Value> = Vec::new();
    let mut dub: Vec<Value> = Vec::new();
    let mut seen = HashSet::new();

    for el in doc.select(&sel) {
        let Some(encoded) = el.value().attr("data-hash").filter(|s| !s.is_empty() && s.len() <= 8192) else {
            continue;
        };
        let Ok(bytes) = BASE64_STD.decode(encoded.as_bytes()) else {
            continue;
        };
        let Ok(raw_url) = String::from_utf8(bytes) else {
            continue;
        };
        let Some(url) = safe_http_url(&raw_url) else {
            continue;
        };
        if !seen.insert(url.clone()) {
            continue;
        }
        let type_hint = el.value().attr("data-type").unwrap_or("").to_lowercase();
        let server = el
            .value()
            .attr("data-server-name")
            .map(str::to_string)
            .unwrap_or_else(|| server_name_from_url(&url))
            .chars()
            .take(80)
            .collect::<String>();
        let item = json!({ "server": server, "url": url });
        if type_hint.contains("dub") {
            dub.push(item);
        } else {
            sub.push(item);
        }
    }

    let mut variants = serde_json::Map::new();
    if !sub.is_empty() {
        variants.insert("SUB".to_string(), Value::Array(sub));
    }
    if !dub.is_empty() {
        variants.insert("DUB".to_string(), Value::Array(dub));
    }
    Value::Object(variants)
}

pub async fn get_anime_identity(db: &Database, anime_id: i64) -> Option<AnimeEpisodeIdentity> {
    db.run(move |conn| {
        conn.query_row(
            "SELECT id, title, title_romaji, title_english FROM anime WHERE id = ?1",
            params![anime_id],
            |r| {
                Ok(AnimeEpisodeIdentity {
                    id: r.get(0)?,
                    title: r.get(1)?,
                    title_romaji: r.get(2)?,
                    title_english: r.get(3)?,
                })
            },
        )
        .optional()
        .map_err(Into::into)
    })
    .await
    .ok()
    .flatten()
}

pub async fn get_binding(db: &Database, anime_id: i64, provider_id: &str) -> Option<EpisodeSourceBinding> {
    let pid = provider_id.to_string();
    db.run(move |conn| {
        conn.query_row(
            "SELECT anime_id, provider_id, external_key, source_title, source_url
             FROM anime_episode_sources WHERE anime_id = ?1 AND provider_id = ?2",
            params![anime_id, pid],
            |r| {
                Ok(EpisodeSourceBinding {
                    anime_id: r.get(0)?,
                    provider_id: r.get(1)?,
                    external_key: r.get(2)?,
                    source_title: r.get(3)?,
                    source_url: r.get(4)?,
                })
            },
        )
        .optional()
        .map_err(Into::into)
    })
    .await
    .ok()
    .flatten()
}

pub async fn save_binding(db: &Database, b: &EpisodeSourceBinding) {
    let b = b.clone();
    let _ = db
        .run(move |conn| {
            conn.execute(
                "INSERT INTO anime_episode_sources (anime_id, provider_id, external_key, source_title, source_url, verified_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)
                 ON CONFLICT(anime_id, provider_id) DO UPDATE SET
                   external_key=excluded.external_key,
                   source_title=excluded.source_title,
                   source_url=excluded.source_url,
                   verified_at=CURRENT_TIMESTAMP,
                   updated_at=CURRENT_TIMESTAMP",
                params![b.anime_id, b.provider_id, b.external_key, b.source_title, b.source_url],
            )?;
            Ok(())
        })
        .await;
}

pub async fn clear_binding(db: &Database, anime_id: i64, provider_id: &str) {
    let pid = provider_id.to_string();
    let _ = db
        .run(move |conn| {
            conn.execute(
                "DELETE FROM anime_episode_sources WHERE anime_id = ?1 AND provider_id = ?2",
                params![anime_id, pid],
            )?;
            Ok(())
        })
        .await;
}

async fn fetch_html(client: &Client, url: &str, referer: &str) -> Result<(String, String), String> {
    let res = client
        .get(url)
        .header("User-Agent", SOURCE_UA)
        .header("Accept-Language", "en-US,en;q=0.9")
        .header("Referer", referer)
        .timeout(Duration::from_secs(12))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let final_url = res.url().to_string();
    let html = res.text().await.map_err(|e| e.to_string())?;
    Ok((html, final_url))
}

pub async fn resolve_binding(
    db: &Database,
    client: &Client,
    state: &ExternalEpisodeState,
    provider_id: &str,
    anime_id: i64,
) -> Result<Option<EpisodeSourceBinding>, String> {
    let Some(anime) = get_anime_identity(db, anime_id).await else {
        return Err("NOT_FOUND".to_string());
    };
    let aliases = aliases_for(&anime);
    let alias_refs: Vec<&str> = aliases.iter().map(String::as_str).collect();

    if let Some(cached) = get_binding(db, anime_id, provider_id).await {
        if is_anime_title_match(&alias_refs, &cached.source_title) {
            return Ok(Some(cached));
        }
        clear_binding(db, anime_id, provider_id).await;
    }

    let miss_key = format!("{provider_id}:{anime_id}");
    {
        let mut misses = state.series_miss_cache.lock().await;
        if let Some(&exp) = misses.get(&miss_key) {
            if exp > Instant::now() {
                return Ok(None);
            }
            misses.remove(&miss_key);
        }
    }

    let resolved = match provider_id {
        "monoschinos" => find_monoschinos(client, &anime, &aliases).await,
        "latanime" => find_latanime(client, &anime, &aliases).await,
        "gogoanime" => find_gogoanime(client, &anime, &aliases).await,
        "animepahe" => find_animepahe(client, state, &anime, &aliases).await,
        "aniwaves" => find_aniwaves(client, &anime, &aliases).await,
        "aniwatch" => find_aniwatch(client, &anime, &aliases).await,
        _ => None,
    };

    if let Some(binding) = resolved {
        save_binding(db, &binding).await;
        state.series_miss_cache.lock().await.remove(&miss_key);
        Ok(Some(binding))
    } else {
        let mut misses = state.series_miss_cache.lock().await;
        if misses.len() >= MAX_SERIES_MISS_CACHE_ENTRIES {
            if let Some(k) = misses.keys().next().cloned() {
                misses.remove(&k);
            }
        }
        misses.insert(miss_key, Instant::now() + EXTERNAL_SERIES_MISS_CACHE_TTL);
        Ok(None)
    }
}

async fn find_latanime(client: &Client, anime: &AnimeEpisodeIdentity, aliases: &[String]) -> Option<EpisodeSourceBinding> {
    let base = "https://latanime.org";
    let alias_refs: Vec<&str> = aliases.iter().map(String::as_str).collect();
    let mut by_slug: HashMap<String, (AnimeTitleCandidate, String)> = HashMap::new();

    for alias in aliases.iter().take(3) {
        let q = url::form_urlencoded::byte_serialize(alias.as_bytes()).collect::<String>();
        let search_url = format!("{base}/buscar?q={q}");
        let Ok((html, _)) = fetch_html(client, &search_url, base).await else {
            continue;
        };
        let doc = Html::parse_document(&html);
        let a_sel = Selector::parse("a[href*='/anime/']").unwrap();
        let h_sel = Selector::parse("h3, h2").unwrap();

        for a in doc.select(&a_sel) {
            let Some(href) = a.value().attr("href") else { continue };
            let Some(safe_url) = resolve_allowed_url(href, base, &["latanime.org"]) else { continue };
            let Ok(parsed) = Url::parse(&safe_url) else { continue };
            let Some(slug) = parsed.path_segments().and_then(|mut s| s.nth(1)).map(str::to_string) else { continue };
            if slug.is_empty() || by_slug.contains_key(&slug) {
                continue;
            }
            let raw_title = a
                .select(&h_sel)
                .next()
                .map(|e| e.text().collect::<Vec<_>>().join(" ").split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| slug.replace('-', " "));
            let cleaned = clean_latanime_title(&raw_title);
            let match_title = if cleaned.is_empty() { raw_title.clone() } else { cleaned };
            by_slug.insert(
                slug.clone(),
                (AnimeTitleCandidate { slug, title: match_title }, safe_url),
            );
        }

        if !by_slug.is_empty() {
            // Prefer Latino / Sub over Castellano when titles match equally
            let mut candidates: Vec<AnimeTitleCandidate> = by_slug.values().map(|(c, _)| c.clone()).collect();
            candidates.sort_by_key(|c| {
                if c.slug.contains("-latino") {
                    0u8
                } else if c.slug.contains("-castellano") {
                    2u8
                } else {
                    1u8
                }
            });
            if let Some(m) = find_best_anime_title_match(&alias_refs, &candidates) {
                if let Some((_, source_url)) = by_slug.get(&m.candidate.slug) {
                    return Some(EpisodeSourceBinding {
                        anime_id: anime.id,
                        provider_id: "latanime".to_string(),
                        external_key: m.candidate.slug,
                        source_title: m.candidate.title,
                        source_url: source_url.clone(),
                    });
                }
            }
        }
    }
    None
}

async fn find_gogoanime(client: &Client, anime: &AnimeEpisodeIdentity, aliases: &[String]) -> Option<EpisodeSourceBinding> {
    let base = "https://gogoanime.by";
    let alias_refs: Vec<&str> = aliases.iter().map(String::as_str).collect();

    // 1. Live search first for better recall on varied/random titles
    for alias in aliases.iter().take(2) {
        let q = url::form_urlencoded::byte_serialize(alias.as_bytes()).collect::<String>();
        let search_url = format!("{base}/?s={q}");
        if let Ok((html, _)) = fetch_html(client, &search_url, base).await {
            let doc = Html::parse_document(&html);
            let art_sel = Selector::parse("article").unwrap();
            let a_sel = Selector::parse("a[href*='/series/']").unwrap();
            let h_sel = Selector::parse("h2, h3, .tt").unwrap();
            let mut cands = Vec::new();
            let mut urls_by_key = HashMap::new();
            for art in doc.select(&art_sel) {
                let Some(a) = art.select(&a_sel).next() else { continue };
                let Some(href) = a.value().attr("href") else { continue };
                let Some(safe) = resolve_allowed_url(href, base, &["gogoanime.by"]) else { continue };
                let Ok(parsed) = Url::parse(&safe) else { continue };
                let Some(key) = parsed.path_segments().and_then(|mut s| s.nth(1)).map(str::to_string) else { continue };
                if urls_by_key.contains_key(&key) { continue }
                let title = art
                    .select(&h_sel)
                    .next()
                    .map(|e| e.text().collect::<Vec<_>>().join(" ").trim().to_string())
                    .or_else(|| a.value().attr("title").map(str::to_string))
                    .unwrap_or_else(|| key.replace('-', " "));
                urls_by_key.insert(key.clone(), safe);
                cands.push(AnimeTitleCandidate { slug: key, title });
            }
            if let Some(m) = find_best_anime_title_match(&alias_refs, &cands) {
                if let Some(source_url) = urls_by_key.get(&m.candidate.slug) {
                    return Some(EpisodeSourceBinding {
                        anime_id: anime.id,
                        provider_id: "gogoanime".to_string(),
                        external_key: m.candidate.slug,
                        source_title: m.candidate.title,
                        source_url: source_url.clone(),
                    });
                }
            }
        }
    }

    // 2. Fallback slug probing
    let base_slugs: Vec<String> = aliases.iter().map(|a| title_to_slug(a)).filter(|s| !s.is_empty()).collect();
    let mut slugs = base_slugs.clone();
    for s in base_slugs.iter().take(2) {
        slugs.push(format!("{s}-online"));
        slugs.push(format!("{s}-watch"));
    }
    slugs.truncate(MAX_SERIES_PROBES);

    for slug in slugs {
        let url = format!("{base}/series/{slug}/");
        if let Ok((html, final_url)) = fetch_html(client, &url, base).await {
            if let Some(safe) = get_allowed_url(&final_url, &["gogoanime.by"]) {
                let title = get_series_title(&html);
                if is_anime_title_match(&alias_refs, &title) {
                    if let Ok(parsed) = Url::parse(&safe) {
                        if let Some(key) = parsed.path_segments().and_then(|mut s| s.nth(1)).map(str::to_string) {
                            return Some(EpisodeSourceBinding {
                                anime_id: anime.id,
                                provider_id: "gogoanime".to_string(),
                                external_key: key,
                                source_title: title,
                                source_url: safe,
                            });
                        }
                    }
                }
            }
        }
    }
    None
}

async fn find_animepahe(client: &Client, state: &ExternalEpisodeState, anime: &AnimeEpisodeIdentity, aliases: &[String]) -> Option<EpisodeSourceBinding> {
    let base = "https://animepahe.ch";
    let urls = {
        let mut cache = state.animepahe_sitemap_cache.lock().await;
        if let Some((exp, list)) = cache.as_ref() {
            if *exp > Instant::now() {
                list.clone()
            } else {
                *cache = None;
                Vec::new()
            }
        } else {
            Vec::new()
        }
    };
    let sitemap_urls = if !urls.is_empty() {
        urls
    } else {
        let fetched = match fetch_html(client, &format!("{base}/series-sitemap.xml"), base).await {
            Ok((xml, _)) => {
                let re = Regex::new(r"(?i)<loc>([^<]+)</loc>").unwrap();
                re.captures_iter(&xml)
                    .map(|c| c[1].trim().to_string())
                    .filter(|u| u.contains("/series/"))
                    .collect::<Vec<_>>()
            }
            Err(_) => Vec::new(),
        };
        let ttl = if fetched.is_empty() { Duration::from_secs(60) } else { Duration::from_secs(15 * 60) };
        *state.animepahe_sitemap_cache.lock().await = Some((Instant::now() + ttl, fetched.clone()));
        fetched
    };

    let cands: Vec<AnimeTitleCandidate> = sitemap_urls
        .iter()
        .filter_map(|u| {
            let safe = get_allowed_url(u, &["animepahe.ch"])?;
            let key = Url::parse(&safe).ok()?.path_segments()?.nth(1)?.to_string();
            Some(AnimeTitleCandidate { slug: key.clone(), title: key.replace('-', " ") })
        })
        .collect();
    let alias_refs: Vec<&str> = aliases.iter().map(String::as_str).collect();
    let mut probe_urls = Vec::new();
    if let Some(m) = find_best_anime_title_match(&alias_refs, &cands) {
        probe_urls.push(format!("{base}/series/{}/", m.candidate.slug));
    }
    if let Some(first) = aliases.first() {
        let slug = title_to_slug(first);
        if !slug.is_empty() {
            probe_urls.push(format!("{base}/series/{slug}/"));
        }
    }
    probe_urls.dedup();
    for url in probe_urls {
        if let Ok((html, final_url)) = fetch_html(client, &url, base).await {
            if let Some(safe) = get_allowed_url(&final_url, &["animepahe.ch"]) {
                if let Ok(parsed) = Url::parse(&safe) {
                    if let Some(key) = parsed.path_segments().and_then(|mut s| s.nth(1)).map(str::to_string) {
                        let title = {
                            let t = get_series_title(&html);
                            if t.is_empty() { key.replace('-', " ") } else { t }
                        };
                        if is_anime_title_match(&alias_refs, &title) {
                            return Some(EpisodeSourceBinding {
                                anime_id: anime.id,
                                provider_id: "animepahe".to_string(),
                                external_key: key,
                                source_title: title,
                                source_url: safe,
                            });
                        }
                    }
                }
            }
        }
    }
    None
}

async fn find_aniwaves(client: &Client, anime: &AnimeEpisodeIdentity, aliases: &[String]) -> Option<EpisodeSourceBinding> {
    let base = "https://aniwaves.ru";
    let alias_refs: Vec<&str> = aliases.iter().map(String::as_str).collect();
    let id_re = Regex::new(r"-(\d+)/?$").unwrap();
    for alias in aliases {
        let search_url = format!("{base}/filter?keyword={}", url::form_urlencoded::byte_serialize(alias.as_bytes()).collect::<String>());
        if let Ok((html, _)) = fetch_html(client, &search_url, base).await {
            let doc = Html::parse_document(&html);
            let sel = Selector::parse("a.name.d-title[href], .name.d-title a[href]").unwrap();
            let mut entries = Vec::new();
            let mut urls_by_key = HashMap::new();
            for el in doc.select(&sel) {
                let Some(href) = el.value().attr("href") else { continue };
                let Some(url) = resolve_allowed_url(href, base, &["aniwaves.ru"]) else { continue };
                let title = el.text().collect::<Vec<_>>().join(" ").trim().to_string();
                if let Some(caps) = id_re.captures(&url) {
                    let key = caps[1].to_string();
                    urls_by_key.insert(key.clone(), url);
                    entries.push(AnimeTitleCandidate { slug: key, title });
                }
            }
            if let Some(m) = find_best_anime_title_match(&alias_refs, &entries) {
                if let Some(source_url) = urls_by_key.get(&m.candidate.slug) {
                    return Some(EpisodeSourceBinding {
                        anime_id: anime.id,
                        provider_id: "aniwaves".to_string(),
                        external_key: m.candidate.slug,
                        source_title: m.candidate.title,
                        source_url: source_url.clone(),
                    });
                }
            }
        }
    }
    None
}

async fn find_aniwatch(client: &Client, anime: &AnimeEpisodeIdentity, aliases: &[String]) -> Option<EpisodeSourceBinding> {
    let base = "https://aniwatch.co.at";
    let alias_refs: Vec<&str> = aliases.iter().map(String::as_str).collect();
    let id_re = Regex::new(r#"(?i)(?:["']anime_id["']\s*:\s*["'](\d+)["']|\banimeId\s*=\s*["']?(\d+))"#).unwrap();
    for alias in aliases {
        let search_url = format!("{base}/?s={}", url::form_urlencoded::byte_serialize(alias.as_bytes()).collect::<String>());
        if let Ok((html, _)) = fetch_html(client, &search_url, base).await {
            let (cands, urls_by_idx) = {
                let doc = Html::parse_document(&html);
                let sel = Selector::parse("a.dynamic-name[href]").unwrap();
                let mut cands = Vec::new();
                let mut urls_by_idx = HashMap::new();
                for (idx, el) in doc.select(&sel).enumerate() {
                    let Some(href) = el.value().attr("href") else { continue };
                    let Some(url) = resolve_allowed_url(href, base, &["aniwatch.co.at"]) else { continue };
                    let title = el.text().collect::<Vec<_>>().join(" ").trim().to_string();
                    if !title.is_empty() {
                        urls_by_idx.insert(idx.to_string(), url);
                        cands.push(AnimeTitleCandidate { slug: idx.to_string(), title });
                    }
                }
                (cands, urls_by_idx)
            };
            if let Some(m) = find_best_anime_title_match(&alias_refs, &cands) {
                if let Some(source_url) = urls_by_idx.get(&m.candidate.slug) {
                    if let Ok((ep_html, _)) = fetch_html(client, source_url, base).await {
                        if let Some(caps) = id_re.captures(&ep_html) {
                            let anime_id = caps.get(1).or_else(|| caps.get(2)).map(|c| c.as_str().to_string());
                            if let Some(key) = anime_id {
                                return Some(EpisodeSourceBinding {
                                    anime_id: anime.id,
                                    provider_id: "aniwatch".to_string(),
                                    external_key: key,
                                    source_title: m.candidate.title,
                                    source_url: source_url.clone(),
                                });
                            }
                        }
                    }
                }
            }
        }
    }
    None
}

pub async fn get_cached_episodes(
    client: &Client,
    state: &ExternalEpisodeState,
    provider_id: &str,
    binding: &EpisodeSourceBinding,
) -> Result<Vec<ExternalEpisode>, String> {
    let key = format!("{provider_id}:{}:{}:{}", binding.anime_id, binding.external_key, binding.source_url);
    {
        let cache = state.episode_list_cache.lock().await;
        if let Some((exp, eps)) = cache.get(&key) {
            if *exp > Instant::now() {
                return Ok(eps.clone());
            }
        }
    }
    let episodes = match provider_id {
        "monoschinos" => {
            let (html, _) = fetch_html(client, &binding.source_url, "https://vww.monoschinos2.net").await?;
            parse_monoschinos_episodes(&html, &binding.external_key, &binding.external_key)
        }
        "latanime" => {
            let (html, _) = fetch_html(client, &binding.source_url, "https://latanime.org").await?;
            parse_latanime_episodes(&html, "https://latanime.org", &binding.external_key)
        }
        "gogoanime" => {
            let (html, _) = fetch_html(client, &binding.source_url, "https://gogoanime.by").await?;
            parse_wordpress_episodes(&html, "https://gogoanime.by", &binding.external_key)
        }
        "animepahe" => {
            let (html, _) = fetch_html(client, &binding.source_url, "https://animepahe.ch").await?;
            parse_wordpress_episodes(&html, "https://animepahe.ch", &binding.external_key)
        }
        "aniwaves" => {
            let url = format!("https://aniwaves.ru/ajax/episode/list/{}", binding.external_key);
            let body: Value = client.get(&url).header("User-Agent", SOURCE_UA).header("Referer", &binding.source_url).timeout(Duration::from_secs(12)).send().await.map_err(|e| e.to_string())?.json().await.map_err(|e| e.to_string())?;
            let html = body.get("result").and_then(Value::as_str).ok_or_else(|| "Aniwaves no devolvió una lista de episodios válida.".to_string())?;
            parse_aniwaves_episodes(html, "https://aniwaves.ru", &binding.external_key)
        }
        "aniwatch" => {
            let url = format!("https://aniwatch.co.at/wp-json/hianime/v1/episode/list/{}", binding.external_key);
            let body: Value = client.get(&url).header("User-Agent", SOURCE_UA).header("Referer", &binding.source_url).timeout(Duration::from_secs(12)).send().await.map_err(|e| e.to_string())?.json().await.map_err(|e| e.to_string())?;
            let html = body.get("html").and_then(Value::as_str).ok_or_else(|| "Aniwatch no devolvió una lista de episodios válida.".to_string())?;
            parse_aniwatch_episodes(html, "https://aniwatch.co.at")
        }
        _ => return Err("Proveedor no soportado".to_string()),
    };

    let mut cache = state.episode_list_cache.lock().await;
    if cache.len() >= MAX_EPISODE_LIST_CACHE_ENTRIES {
        if let Some(k) = cache.keys().next().cloned() {
            cache.remove(&k);
        }
    }
    cache.insert(key, (Instant::now() + EXTERNAL_EPISODE_LIST_CACHE_TTL, episodes.clone()));
    Ok(episodes)
}

pub async fn get_episode_servers(
    client: &Client,
    provider_id: &str,
    binding: &EpisodeSourceBinding,
    episode: &ExternalEpisode,
) -> Result<(String, Value), String> {
    match provider_id {
        "monoschinos" => {
            let (html, _) = fetch_html(client, &episode.url, &binding.source_url).await?;
            let enc_re = Regex::new(r#"(?i)data-encrypt="([^"]+)""#).unwrap();
            let Some(caps) = enc_re.captures(&html) else {
                return Ok((episode.url.clone(), json!({})));
            };
            let enc = caps[1].to_string();
            let opt_html = client
                .post("https://vww.monoschinos2.net/ajax_pagination")
                .header("User-Agent", SOURCE_UA)
                .header("Content-Type", "application/x-www-form-urlencoded; charset=UTF-8")
                .header("Origin", "https://vww.monoschinos2.net")
                .header("Referer", &episode.url)
                .header("X-Requested-With", "XMLHttpRequest")
                .body(format!("acc=opt&i={enc}"))
                .timeout(Duration::from_secs(12))
                .send()
                .await
                .map_err(|e| e.to_string())?
                .text()
                .await
                .map_err(|e| e.to_string())?;
            Ok((episode.url.clone(), parse_latanime_servers(&opt_html, &binding.source_url)))
        }
        "latanime" => {
            let (html, _) = fetch_html(client, &episode.url, &binding.source_url).await?;
            Ok((episode.url.clone(), parse_latanime_servers(&html, &binding.source_url)))
        }
        "gogoanime" => {
            let (html, _) = fetch_html(client, &episode.url, "https://gogoanime.by").await?;
            Ok((episode.url.clone(), json!({ "SUB": parse_wordpress_servers(&html, "https://gogoanime.by") })))
        }
        "animepahe" => {
            let (html, _) = fetch_html(client, &episode.url, "https://animepahe.ch").await?;
            Ok((episode.url.clone(), json!({ "SUB": parse_wordpress_servers(&html, "https://animepahe.ch") })))
        }
        "aniwatch" => {
            let url = format!("https://aniwatch.co.at/wp-json/hianime/v1/episode/servers/{}", episode.id);
            let body: Value = client.get(&url).header("User-Agent", SOURCE_UA).header("Referer", &episode.url).timeout(Duration::from_secs(12)).send().await.map_err(|e| e.to_string())?.json().await.map_err(|e| e.to_string())?;
            let html = body.get("html").and_then(Value::as_str).ok_or_else(|| "Aniwatch no devolvió servidores para este episodio.".to_string())?;
            Ok((episode.url.clone(), parse_aniwatch_servers(html)))
        }
        "aniwaves" => {
            let list_url = format!("https://aniwaves.ru/ajax/server/list?servers={}&eps={}", binding.external_key, episode.number);
            let body: Value = client.get(&list_url).header("User-Agent", SOURCE_UA).header("Referer", &binding.source_url).timeout(Duration::from_secs(12)).send().await.map_err(|e| e.to_string())?.json().await.map_err(|e| e.to_string())?;
            let html = body.get("result").and_then(Value::as_str).ok_or_else(|| "Aniwaves no devolvió servidores para este episodio.".to_string())?;
            let items: Vec<(String, String)> = {
                let doc = Html::parse_document(html);
                let sel = Selector::parse("li[data-link-id], li[data-id]").unwrap();
                doc.select(&sel)
                    .take(MAX_SERVERS_PER_EPISODE)
                    .filter_map(|el| {
                        let id = el.value().attr("data-link-id").or_else(|| el.value().attr("data-id"))?;
                        let label = el.text().collect::<Vec<_>>().join(" ").trim().to_string();
                        Some((id.to_string(), label))
                    })
                    .collect()
            };
            let mut sub = Vec::new();
            for (link_id, label) in items {
                let src_url = format!("https://aniwaves.ru/ajax/sources?id={link_id}");
                if let Ok(resp) = client.get(&src_url).header("User-Agent", SOURCE_UA).header("Referer", &binding.source_url).header("X-Requested-With", "XMLHttpRequest").timeout(Duration::from_secs(12)).send().await {
                    if let Ok(data) = resp.json::<Value>().await {
                        if data.get("status").and_then(Value::as_i64) == Some(200) {
                            if let Some(u) = data.pointer("/result/url").and_then(Value::as_str) {
                                if let Some(mode) = get_external_server_playback_mode(u) {
                                    let sv = if label.is_empty() { server_name_from_url(u) } else { label };
                                    sub.push(json!({ "server": sv, "url": u, "playbackMode": mode }));
                                }
                            }
                        }
                    }
                }
            }
            Ok((episode.url.clone(), json!({ "SUB": sub })))
        }
        _ => Err("Proveedor no soportado".to_string()),
    }
}

pub fn has_external_episode_servers(variants: &Value) -> bool {
    variants
        .as_object()
        .map(|m| {
            m.values()
                .any(|v| v.as_array().map(|a| !a.is_empty()).unwrap_or(false))
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_parsers_and_host_policy_work() {
        assert_eq!(get_external_server_playback_mode("https://gn1r5n.org/e/1"), None);
        assert_eq!(get_external_server_playback_mode("https://play.echovideo.ru/e/1"), Some("direct-window"));
        assert_eq!(get_external_server_playback_mode("https://voe.sx/e/1"), Some("window"));

        let wp_html = r#"<div class="eplister"><a href="/series/frieren-episode-1/">Episode 1</a></div>"#;
        let eps = parse_wordpress_episodes(wp_html, "https://gogoanime.by", "frieren");
        assert_eq!(eps.len(), 1);
        assert_eq!(eps[0].number, 1.0);

        let aw_html = r#"<a data-num="3" href="/watch/frieren-1/ep-3">Ep 3</a>"#;
        let aw_eps = parse_aniwaves_episodes(aw_html, "https://aniwaves.ru", "1");
        assert_eq!(aw_eps.len(), 1);
        assert_eq!(aw_eps[0].number, 3.0);

        let encoded = BASE64_STD.encode("https://megacloud.tv/embed/1");
        let ani_sv = format!(r#"<div class="server-item" data-type="dub" data-server-name="HD-1" data-hash="{encoded}"></div>"#);
        let variants = parse_aniwatch_servers(&ani_sv);
        assert_eq!(variants["DUB"][0]["server"], "HD-1");

        // LatAnime episodes & base64 data-player servers
        let la_html = r#"<a href="https://latanime.org/ver/mi-serie-latino-episodio-2">2</a><a href="https://latanime.org/ver/mi-serie-latino-episodio-1">1</a>"#;
        let la_eps = parse_latanime_episodes(la_html, "https://latanime.org", "mi-serie-latino");
        assert_eq!(la_eps.len(), 2);
        assert_eq!(la_eps[0].number, 1.0);
        let la_enc = BASE64_STD.encode("https://filemoon.sx/e/abc123");
        let la_sv_html = format!(r#"<a data-player="{la_enc}">filemoon</a>"#);
        let la_sv = parse_latanime_servers(&la_sv_html, "https://latanime.org/anime/mi-serie-latino");
        assert_eq!(la_sv["LAT"][0]["server"], "filemoon");
        assert_eq!(la_sv["LAT"][0]["url"], "https://filemoon.sx/e/abc123");

        // Check LatAnime clean_latanime_title strips repeated language badges
        assert_eq!(clean_latanime_title("Tomo-chan Is a Girl! Latino Latino"), "Tomo-chan Is a Girl!");
        assert_eq!(clean_latanime_title("Frieren Castellano"), "Frieren");

        // MonosChinos episode extraction via data-e and fallback links + server parsing
        let mc_html = r#"<div id="dt" data-e="24" data-i="3168" data-u="kabukichou-sherlock"></div>"#;
        let mc_eps = parse_monoschinos_episodes(mc_html, "kabukichou-sherlock", "kabukichou-sherlock");
        assert_eq!(mc_eps.len(), 24);
        assert_eq!(mc_eps[0].url, "https://vww.monoschinos2.net/ver/kabukichou-sherlock-episodio-1");
        assert_eq!(mc_eps[23].number, 24.0);
        let mc_enc = BASE64_STD.encode("https://mp4upload.com/embed-6oao5exy391m.html");
        let mc_sv_html = format!(r#"<li><button data-player="{mc_enc}">mp4upload</button></li>"#);
        let mc_sv = parse_latanime_servers(&mc_sv_html, "https://vww.monoschinos2.net/anime/kabukichou-sherlock");
        assert_eq!(mc_sv["SUB"][0]["server"], "mp4upload");
        assert_eq!(mc_sv["SUB"][0]["url"], "https://mp4upload.com/embed-6oao5exy391m.html");

        // Tracker URLs stripped from WordPress servers & &amp; decoded
        let wp_sv_html = r#"<iframe src="https://www.googletagmanager.com/gtag/js?id=G-1"></iframe><div data-src="https://megaplay.buzz/stream/1?a=1&amp;b=2" data-server="MegaPlay"></div>"#;
        let wp_sv = parse_wordpress_servers(wp_sv_html, "https://animepahe.ch");
        assert_eq!(wp_sv.len(), 1);
        assert_eq!(wp_sv[0]["url"], "https://megaplay.buzz/stream/1?a=1&b=2");
    }
}
