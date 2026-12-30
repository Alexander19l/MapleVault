use base64::{engine::general_purpose::STANDARD as BASE64_STD, Engine as _};
use regex::Regex;
use reqwest::Client;
use scraper::{Html, Selector};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use url::Url;

use crate::db::Database;
use crate::scraping::identity::{find_best_anime_title_match, AnimeTitleCandidate};
use crate::scraping::{log_scraping, simplify_title};

const SOURCE_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";

const JK_EXCLUDED: &[&str] = &[
    "buscar", "directorio", "horario", "genero", "tipo", "ver", "herramientas", "logo",
    "notificaciones", "comunidad", "aplicacion", "historial", "estrenos", "top", "perfil",
    "registro", "login", "logout", "admin", "guardado",
];

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AnimeAV1Episode {
    pub id: i64,
    pub number: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AnimeAV1Category {
    pub name: String,
    pub slug: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AnimeAV1MediaData {
    pub title: String,
    pub alt_titles: Vec<String>,
    pub slug: String,
    pub mal_id: Option<i64>,
    pub start_date: Option<String>,
    pub end_date: Option<String>,
    pub category: Option<AnimeAV1Category>,
    pub episodes: Vec<AnimeAV1Episode>,
    pub declared_episodes_count: Option<i64>,
    pub extraction_source: String,
}

/// Deserializes SvelteKit `devalue` flat arrays with a recursion guard.
pub fn deserialize_sveltekit(index: usize, flat: &[Value], depth: usize) -> Value {
    if depth > 48 {
        return Value::Null;
    }
    let Some(val) = flat.get(index) else {
        return Value::Null;
    };
    match val {
        Value::Array(items) => Value::Array(
            items
                .iter()
                .filter_map(Value::as_u64)
                .map(|idx| deserialize_sveltekit(idx as usize, flat, depth + 1))
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                if let Some(idx) = v.as_u64() {
                    out.insert(k.clone(), deserialize_sveltekit(idx as usize, flat, depth + 1));
                } else {
                    out.insert(k.clone(), v.clone());
                }
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

pub fn extract_animeav1_catalog_candidates(html: &str) -> Vec<AnimeTitleCandidate> {
    let doc = Html::parse_document(html);
    let article_sel = Selector::parse("article").unwrap();
    let link_sel = Selector::parse("a[href]").unwrap();
    let heading_sel = Selector::parse("h1, h2, h3, h4, [class*='title']").unwrap();
    let img_sel = Selector::parse("img").unwrap();
    let mut by_slug: HashMap<String, AnimeTitleCandidate> = HashMap::new();

    for article in doc.select(&article_sel) {
        let link = article.select(&link_sel).find(|a| {
            a.value()
                .attr("href")
                .map(|h| h.starts_with("/media/") && h.split('/').count() == 3)
                .unwrap_or(false)
        });
        let Some(href) = link.and_then(|a| a.value().attr("href")) else {
            continue;
        };
        let slug = href.split('/').nth(2).unwrap_or("").to_string();
        let heading = article
            .select(&heading_sel)
            .next()
            .map(|el| el.text().collect::<Vec<_>>().join(" ").trim().to_string())
            .unwrap_or_default();
        let alt = article
            .select(&img_sel)
            .next()
            .and_then(|el| el.value().attr("alt"))
            .unwrap_or("")
            .trim()
            .to_string();
        let alt_clean = Regex::new(r"(?i)^portada\s+de\s+")
            .unwrap()
            .replace(&alt, "")
            .trim()
            .to_string();
        let title = if !heading.is_empty() { heading } else { alt_clean };
        if !slug.is_empty() && !title.is_empty() {
            by_slug.insert(slug.clone(), AnimeTitleCandidate { slug, title });
        }
    }

    if by_slug.is_empty() {
        for a in doc.select(&link_sel) {
            let Some(href) = a.value().attr("href") else {
                continue;
            };
            if href.starts_with("/media/") {
                let parts: Vec<&str> = href.split('/').collect();
                if parts.len() == 3 {
                    let slug = parts[2].to_string();
                    let title = a
                        .value()
                        .attr("title")
                        .map(str::to_string)
                        .unwrap_or_else(|| a.text().collect::<Vec<_>>().join(" "))
                        .trim()
                        .to_string();
                    if !slug.is_empty() && !title.is_empty() {
                        by_slug.insert(slug.clone(), AnimeTitleCandidate { slug, title });
                    }
                }
            }
        }
    }

    by_slug.into_values().collect()
}

pub fn extract_animeav1_media_data(data: &Value, fallback_slug: &str) -> Result<AnimeAV1MediaData, String> {
    let nodes = data
        .get("nodes")
        .and_then(Value::as_array)
        .ok_or_else(|| "Formato SvelteKit no reconocido".to_string())?;

    for node in nodes {
        if node.get("type").and_then(Value::as_str) != Some("data") {
            continue;
        }
        let Some(flat) = node.get("data").and_then(Value::as_array) else {
            continue;
        };
        let root = deserialize_sveltekit(0, flat, 0);
        let Some(media) = root.get("media") else {
            continue;
        };
        if media.is_null() {
            continue;
        }

        let mut episodes: Vec<AnimeAV1Episode> = media
            .get("episodes")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|ep| {
                        Some(AnimeAV1Episode {
                            id: ep.get("id")?.as_i64()?,
                            number: ep.get("number")?.as_i64()?,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        episodes.sort_by_key(|e| e.number);

        let category = media.get("category").and_then(|c| {
            if c.is_object() {
                Some(AnimeAV1Category {
                    name: c.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                    slug: c.get("slug").and_then(Value::as_str).unwrap_or("").to_string(),
                })
            } else {
                None
            }
        });

        let declared = media
            .get("episodesCount")
            .and_then(Value::as_i64)
            .map(|n| n.max(0))
            .or(Some(episodes.len() as i64));

        let mut alt_titles: Vec<String> = Vec::new();
        if let Some(aka) = media.get("aka") {
            match aka {
                Value::Object(map) => {
                    for v in map.values() {
                        if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                            if !alt_titles.iter().any(|x| x.eq_ignore_ascii_case(s)) {
                                alt_titles.push(s.to_string());
                            }
                        }
                    }
                }
                Value::Array(arr) => {
                    for v in arr {
                        if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                            if !alt_titles.iter().any(|x| x.eq_ignore_ascii_case(s)) {
                                alt_titles.push(s.to_string());
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        return Ok(AnimeAV1MediaData {
            title: media.get("title").and_then(Value::as_str).unwrap_or("").trim().to_string(),
            alt_titles,
            slug: media
                .get("slug")
                .and_then(Value::as_str)
                .unwrap_or(fallback_slug)
                .trim()
                .to_string(),
            mal_id: media.get("malId").and_then(Value::as_i64).filter(|&n| n > 0),
            start_date: media.get("startDate").and_then(Value::as_str).map(str::to_string),
            end_date: media.get("endDate").and_then(Value::as_str).map(str::to_string),
            category,
            episodes,
            declared_episodes_count: declared,
            extraction_source: "sveltekit".to_string(),
        });
    }

    Err("AnimeAV1 no devolvió metadata de la serie".to_string())
}

pub fn extract_animeav1_media_data_from_html(html: &str, fallback_slug: &str) -> AnimeAV1MediaData {
    let doc = Html::parse_document(html);
    let link_sel = Selector::parse("a[href]").unwrap();
    let h1_sel = Selector::parse("h1").unwrap();
    let og_sel = Selector::parse("meta[property='og:title']").unwrap();
    let ep_re = Regex::new(&format!(r"^/media/{}/(\d+)/?$", regex::escape(fallback_slug))).unwrap();
    let mut by_num: HashMap<i64, AnimeAV1Episode> = HashMap::new();

    for a in doc.select(&link_sel) {
        let Some(href) = a.value().attr("href").map(str::trim) else {
            continue;
        };
        let pathname = Url::parse("https://animeav1.com")
            .and_then(|base| base.join(href))
            .map(|u| u.path().to_string())
            .unwrap_or_else(|_| href.to_string());
        if let Some(caps) = ep_re.captures(&pathname) {
            if let Ok(num) = caps[1].parse::<i64>() {
                by_num.insert(num, AnimeAV1Episode { id: num, number: num });
            }
        }
    }

    let mut episodes: Vec<AnimeAV1Episode> = by_num.into_values().collect();
    episodes.sort_by_key(|e| e.number);
    let title = doc
        .select(&h1_sel)
        .next()
        .map(|el| el.text().collect::<Vec<_>>().join(" ").trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            doc.select(&og_sel)
                .next()
                .and_then(|el| el.value().attr("content"))
                .map(|s| s.trim().to_string())
        })
        .unwrap_or_default();

    let count = episodes.len() as i64;
    AnimeAV1MediaData {
        title,
        alt_titles: Vec::new(),
        slug: fallback_slug.to_string(),
        mal_id: None,
        start_date: None,
        end_date: None,
        category: None,
        episodes,
        declared_episodes_count: Some(count),
        extraction_source: "html".to_string(),
    }
}

pub async fn get_animeav1_slug(
    db: &Database,
    client: &Client,
    title: &str,
    romaji: Option<&str>,
    english: Option<&str>,
    excluded_slugs: &[String],
) -> Option<String> {
    let mut aliases: Vec<String> = [Some(title), romaji, english]
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    aliases.dedup();
    let mut queries = aliases.clone();
    let simp = simplify_title(title);
    if !simp.is_empty() && !queries.contains(&simp) {
        queries.push(simp);
    }
    // Add short prefix queries (before ':' or first 4 words) so long light-novel titles are found
    for alias in &aliases {
        if let Some((prefix, _)) = alias.split_once(':') {
            let p = prefix.trim().to_string();
            if p.len() >= 6 && !queries.contains(&p) {
                queries.push(p);
            }
        }
        let words: Vec<&str> = alias.split_whitespace().collect();
        if words.len() > 4 {
            let short = words[..4].join(" ");
            if short.len() >= 6 && !queries.contains(&short) {
                queries.push(short);
            }
        }
    }
    queries.truncate(5);

    // Execute catalog search queries in parallel for fast responsiveness
    let mut join_set = tokio::task::JoinSet::new();
    for q in queries {
        let client_clone = client.clone();
        join_set.spawn(async move {
            if let Ok(res) = client_clone
                .get("https://animeav1.com/catalogo")
                .query(&[("search", q.as_str())])
                .header("User-Agent", SOURCE_UA)
                .timeout(Duration::from_secs(8))
                .send()
                .await
            {
                if let Ok(html) = res.text().await {
                    return extract_animeav1_catalog_candidates(&html);
                }
            }
            Vec::new()
        });
    }

    let mut candidates_by_slug: HashMap<String, AnimeTitleCandidate> = HashMap::new();
    while let Some(res) = join_set.join_next().await {
        if let Ok(list) = res {
            for cand in list {
                candidates_by_slug.insert(cand.slug.clone(), cand);
            }
        }
    }

    let excluded: HashSet<&str> = excluded_slugs.iter().map(String::as_str).collect();
    let candidates: Vec<AnimeTitleCandidate> = candidates_by_slug
        .into_values()
        .filter(|c| !excluded.contains(c.slug.as_str()))
        .collect();
    let alias_refs: Vec<&str> = aliases.iter().map(String::as_str).collect();
    if let Some(m) = find_best_anime_title_match(&alias_refs, &candidates) {
        log_scraping(
            db,
            "AnimeAV1 Scraping",
            &format!("Buscar slug para: \"{title}\""),
            "success",
            &format!("Coincidencia validada: {} ({})", m.candidate.title, m.candidate.slug),
        )
        .await;
        return Some(m.candidate.slug);
    }

    // Fallback: return best candidate sharing >= 2 significant tokens so caller can verify by exact malId
    let alias_tokens: HashSet<String> = aliases
        .iter()
        .flat_map(|a| {
            crate::scraping::identity::normalize_anime_title(a)
                .split_whitespace()
                .filter(|t| t.len() >= 3 && !matches!(*t, "the" | "and" | "for" | "with" | "season" | "part"))
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .collect();
    if alias_tokens.len() >= 2 {
        let mut ranked: Vec<(usize, AnimeTitleCandidate)> = candidates
            .into_iter()
            .filter_map(|c| {
                let norm = crate::scraping::identity::normalize_anime_title(&c.title);
                let shared = norm
                    .split_whitespace()
                    .filter(|t| alias_tokens.contains(*t))
                    .collect::<HashSet<_>>()
                    .len();
                (shared >= 2).then_some((shared, c))
            })
            .collect();
        ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.title.len().cmp(&b.1.title.len())));
        if let Some((_, best)) = ranked.into_iter().next() {
            return Some(best.slug);
        }
    }
    None
}

pub async fn get_animeav1_media(client: &Client, slug: &str) -> Result<AnimeAV1MediaData, String> {
    let base_url = format!("https://animeav1.com/media/{slug}");
    let mut from_data: Option<AnimeAV1MediaData> = None;
    let mut data_err: Option<String> = None;

    match client
        .get(format!("{base_url}/__data.json"))
        .header("User-Agent", SOURCE_UA)
        .timeout(Duration::from_secs(8))
        .send()
        .await
    {
        Ok(res) if res.status().is_success() => {
            if let Ok(json_val) = res.json::<Value>().await {
                match extract_animeav1_media_data(&json_val, slug) {
                    Ok(media) => {
                        if !media.episodes.is_empty() {
                            return Ok(media);
                        }
                        from_data = Some(media);
                    }
                    Err(e) => data_err = Some(e),
                }
            }
        }
        Ok(r) => data_err = Some(format!("HTTP {}", r.status().as_u16())),
        Err(e) => data_err = Some(e.to_string()),
    }

    if let Ok(res) = client
        .get(&base_url)
        .header("User-Agent", SOURCE_UA)
        .timeout(Duration::from_secs(8))
        .send()
        .await
    {
        if let Ok(html) = res.text().await {
            let mut html_media = extract_animeav1_media_data_from_html(&html, slug);
            if !html_media.episodes.is_empty() {
                if let Some(d) = from_data {
                    if html_media.title.is_empty() {
                        html_media.title = d.title;
                    }
                    html_media.mal_id = d.mal_id;
                    html_media.start_date = d.start_date;
                    html_media.end_date = d.end_date;
                    html_media.category = d.category;
                }
                return Ok(html_media);
            }
        }
    }

    if let Some(d) = from_data {
        if d.declared_episodes_count.unwrap_or(0) > 0 {
            return Err(format!(
                "AnimeAV1 informa {} capítulos, pero no fue posible extraerlos.",
                d.declared_episodes_count.unwrap_or(0)
            ));
        }
        return Ok(d);
    }

    Err(data_err.unwrap_or_else(|| "AnimeAV1 no devolvió metadata ni capítulos de la serie.".to_string()))
}

pub async fn get_animeav1_embeds(client: &Client, slug: &str, number: i64) -> Result<Value, String> {
    let url = format!("https://animeav1.com/media/{slug}/{number}/__data.json");
    let res = client
        .get(&url)
        .header("User-Agent", SOURCE_UA)
        .timeout(Duration::from_secs(8))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let data: Value = res.json().await.map_err(|e| e.to_string())?;
    let nodes = data
        .get("nodes")
        .and_then(Value::as_array)
        .ok_or_else(|| "Formato SvelteKit no reconocido".to_string())?;
    for node in nodes {
        if node.get("type").and_then(Value::as_str) != Some("data") {
            continue;
        }
        if let Some(flat) = node.get("data").and_then(Value::as_array) {
            let root = deserialize_sveltekit(0, flat, 0);
            if let Some(embeds) = root.get("embeds") {
                return Ok(embeds.clone());
            }
        }
    }
    Ok(json!({}))
}

// =========================================================================
// TioAnime
// =========================================================================

pub fn parse_tioanime_slug(html: &str) -> Option<String> {
    parse_tioanime_candidates(html).into_iter().next().map(|c| c.slug)
}

pub fn parse_tioanime_candidates(html: &str) -> Vec<AnimeTitleCandidate> {
    let doc = Html::parse_document(html);
    let card_sel = Selector::parse("article.anime, ul.animes li article").unwrap();
    let a_sel = Selector::parse("a[href*='/anime/']").unwrap();
    let h_sel = Selector::parse("h3.title, h3, h2, .title").unwrap();
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    for card in doc.select(&card_sel) {
        let Some(href) = card.select(&a_sel).next().and_then(|a| a.value().attr("href")) else {
            continue;
        };
        let Some(rest) = href.split("/anime/").nth(1) else { continue };
        let cand = rest.split(['/', '?']).next().unwrap_or("");
        if cand.len() <= 2 || cand.contains('.') || !seen.insert(cand.to_string()) {
            continue;
        }
        let title = card
            .select(&h_sel)
            .next()
            .map(|e| e.text().collect::<Vec<_>>().join(" ").trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| cand.replace('-', " "));
        out.push(AnimeTitleCandidate { slug: cand.to_string(), title });
    }

    if out.is_empty() {
        for el in doc.select(&a_sel) {
            let href = el.value().attr("href").unwrap_or("");
            if let Some(rest) = href.split("/anime/").nth(1) {
                let cand = rest.split(['/', '?']).next().unwrap_or("");
                if cand.len() > 2 && !cand.contains('.') && seen.insert(cand.to_string()) {
                    let title = el.text().collect::<Vec<_>>().join(" ").trim().to_string();
                    out.push(AnimeTitleCandidate {
                        slug: cand.to_string(),
                        title: if title.is_empty() { cand.replace('-', " ") } else { title },
                    });
                }
            }
        }
    }
    out
}

pub fn parse_tioanime_episodes(html: &str, slug: &str) -> Vec<Value> {
    let doc = Html::parse_document(html);
    let a_sel = Selector::parse("a[href*='/ver/']").unwrap();
    let num_re = Regex::new(r"[-_](\d+)$").unwrap();
    let mut episodes: Vec<(i64, String)> = Vec::new();
    let mut seen: HashSet<i64> = HashSet::new();

    for el in doc.select(&a_sel) {
        let href = el.value().attr("href").unwrap_or("");
        if let Some(ep_slug) = href.split("/ver/").nth(1) {
            if let Some(caps) = num_re.captures(ep_slug) {
                if let Ok(num) = caps[1].parse::<i64>() {
                    if seen.insert(num) {
                        episodes.push((num, format!("https://tioanime.com/ver/{ep_slug}")));
                    }
                }
            }
        }
    }

    if episodes.is_empty() {
        let s_sel = Selector::parse("script:not([src])").unwrap();
        let script_text = doc
            .select(&s_sel)
            .map(|e| e.text().collect::<Vec<_>>().join(""))
            .collect::<Vec<_>>()
            .join("\n");
        let ep_re = Regex::new(r"episodes\s*=\s*\[([^\]]+)\]").unwrap();
        let d_re = Regex::new(r"\d+").unwrap();
        if let Some(caps) = ep_re.captures(&script_text) {
            for m in d_re.find_iter(&caps[1]) {
                if let Ok(num) = m.as_str().parse::<i64>() {
                    if seen.insert(num) {
                        episodes.push((num, format!("https://tioanime.com/ver/{slug}-{num}")));
                    }
                }
            }
        }
    }

    episodes.sort_by_key(|(n, _)| *n);
    episodes
        .into_iter()
        .map(|(n, u)| json!({ "number": n, "url": u }))
        .collect()
}

pub fn parse_tioanime_servers(html: &str) -> Vec<Value> {
    let doc = Html::parse_document(html);
    let s_sel = Selector::parse("script:not([src])").unwrap();
    let script_text = doc
        .select(&s_sel)
        .map(|e| e.text().collect::<Vec<_>>().join(""))
        .collect::<Vec<_>>()
        .join("\n");
    let mut servers: Vec<Value> = Vec::new();
    let videos_re = Regex::new(r"(?s)(?:var\s+)?videos\s*=\s*(\[.*?\]);").unwrap();
    if let Some(caps) = videos_re.captures(&script_text) {
        if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&caps[1]) {
            for item in arr {
                if let Some(pair) = item.as_array() {
                    if pair.len() >= 2 {
                        servers.push(json!({
                            "server": pair[0].as_str().unwrap_or("Servidor"),
                            "url": pair[1].as_str().unwrap_or("")
                        }));
                    }
                } else if item.is_object() {
                    if let (Some(sv), Some(u)) = (
                        item.get("server").and_then(Value::as_str),
                        item.get("url").and_then(Value::as_str),
                    ) {
                        servers.push(json!({ "server": sv, "url": u }));
                    }
                }
            }
        } else {
            let pair_re = Regex::new(r#"\["([^"]+)"\s*,\s*"([^"]+)"\]"#).unwrap();
            for m in pair_re.captures_iter(&caps[1]) {
                servers.push(json!({ "server": &m[1], "url": &m[2] }));
            }
        }
    }

    if servers.is_empty() {
        let i_sel = Selector::parse("iframe[src]").unwrap();
        for el in doc.select(&i_sel) {
            let src = el.value().attr("src").unwrap_or("");
            if src.starts_with("http") {
                if let Ok(parsed) = Url::parse(src) {
                    let domain = parsed.host_str().unwrap_or("Servidor").trim_start_matches("www.");
                    servers.push(json!({ "server": domain, "url": src }));
                }
            }
        }
    }
    servers
}

pub async fn get_tioanime_slug(client: &Client, title: &str, romaji: Option<&str>, english: Option<&str>) -> Option<String> {
    let aliases: Vec<String> = [Some(title), romaji, english]
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    let mut queries = aliases.clone();
    let simp = simplify_title(title);
    if !simp.is_empty() && !queries.contains(&simp) {
        queries.push(simp);
    }
    queries.dedup();
    let alias_refs: Vec<&str> = aliases.iter().map(String::as_str).collect();
    let mut by_slug: HashMap<String, AnimeTitleCandidate> = HashMap::new();
    for q in queries {
        if let Ok(res) = client
            .get("https://tioanime.com/directorio")
            .query(&[("q", q.as_str())])
            .header("User-Agent", SOURCE_UA)
            .timeout(Duration::from_secs(8))
            .send()
            .await
        {
            if let Ok(html) = res.text().await {
                for cand in parse_tioanime_candidates(&html) {
                    by_slug.insert(cand.slug.clone(), cand);
                }
            }
        }
        if !by_slug.is_empty() {
            let list: Vec<AnimeTitleCandidate> = by_slug.values().cloned().collect();
            if let Some(m) = find_best_anime_title_match(&alias_refs, &list) {
                return Some(m.candidate.slug);
            }
        }
    }
    None
}

pub async fn get_tioanime_episodes(client: &Client, slug: &str) -> Result<Vec<Value>, String> {
    let html = client
        .get(format!("https://tioanime.com/anime/{slug}"))
        .header("User-Agent", SOURCE_UA)
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .text()
        .await
        .map_err(|e| e.to_string())?;
    Ok(parse_tioanime_episodes(&html, slug))
}

pub async fn get_tioanime_servers(client: &Client, episode_url: &str) -> Result<Vec<Value>, String> {
    let html = client
        .get(episode_url)
        .header("User-Agent", SOURCE_UA)
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .text()
        .await
        .map_err(|e| e.to_string())?;
    Ok(parse_tioanime_servers(&html))
}

// =========================================================================
// AnimeFLV
// =========================================================================

pub fn parse_animeflv_slug(html: &str) -> Option<String> {
    let doc = Html::parse_document(html);
    let sel = Selector::parse("ul.ListAnimes li article.Anime a, ul.UlAnimes li a, .Anime a").unwrap();
    for el in doc.select(&sel) {
        let href = el.value().attr("href").unwrap_or("");
        if let Some(slug) = href.strip_prefix("/anime/") {
            if !slug.is_empty() {
                return Some(slug.to_string());
            }
        }
    }
    None
}

pub fn parse_animeflv_episodes(html: &str, slug: &str) -> Vec<Value> {
    let mut episodes: Vec<(i64, String)> = Vec::new();
    let re = Regex::new(r"var episodes = (\[.*?\]);").unwrap();
    if let Some(caps) = re.captures(html) {
        if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&caps[1]) {
            for item in arr {
                if let Some(num) = item.as_array().and_then(|a| a.first()).and_then(Value::as_i64) {
                    episodes.push((num, format!("https://www3.animeflv.net/ver/{slug}-{num}")));
                }
            }
        }
    }
    if episodes.is_empty() {
        let doc = Html::parse_document(html);
        let sel = Selector::parse("ul.ListEpisodes li a").unwrap();
        let ep_re = Regex::new(r"/ver/.+-(\d+)$").unwrap();
        for el in doc.select(&sel) {
            let href = el.value().attr("href").unwrap_or("");
            if let Some(caps) = ep_re.captures(href) {
                if let Ok(num) = caps[1].parse::<i64>() {
                    episodes.push((num, format!("https://www3.animeflv.net{href}")));
                }
            }
        }
    }
    episodes.sort_by_key(|(n, _)| *n);
    episodes
        .into_iter()
        .map(|(n, u)| json!({ "number": n, "url": u }))
        .collect()
}

pub fn parse_animeflv_servers(html: &str) -> Vec<Value> {
    let mut servers: Vec<Value> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let re = Regex::new(r"var videos = (\{.*?\});").unwrap();
    if let Some(caps) = re.captures(html) {
        if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&caps[1]) {
            let list = map
                .get("SUB")
                .or_else(|| map.get("LAT"))
                .or_else(|| map.values().next())
                .and_then(Value::as_array);
            if let Some(arr) = list {
                for item in arr {
                    let Some(sv) = item.get("server").and_then(Value::as_str) else {
                        continue;
                    };
                    let Some(code) = item.get("code").and_then(Value::as_str) else {
                        continue;
                    };
                    let mut url = code.to_string();
                    if !url.starts_with("http") {
                        match sv.to_lowercase().as_str() {
                            "mega" => url = format!("https://mega.nz/embed#!{code}"),
                            "okru" => url = format!("https://ok.ru/videoembed/{code}"),
                            _ => {}
                        }
                    }
                    url = url.replace("mega.nz/file/", "mega.nz/embed/");
                    if seen.insert(url.clone()) {
                        servers.push(json!({ "server": sv, "url": url }));
                    }
                }
            }
        }
    }

    let doc = Html::parse_document(html);
    let tr_sel = Selector::parse("table.Downloads tbody tr").unwrap();
    let td_sel = Selector::parse("td").unwrap();
    let btn_sel = Selector::parse("a.Button").unwrap();
    for tr in doc.select(&tr_sel) {
        let sv = tr
            .select(&td_sel)
            .next()
            .map(|e| e.text().collect::<Vec<_>>().join(" ").trim().to_string())
            .unwrap_or_default();
        if let Some(href) = tr.select(&btn_sel).next().and_then(|a| a.value().attr("href")) {
            let normalized = href.replace("mega.nz/file/", "mega.nz/embed/");
            if !sv.is_empty() && seen.insert(normalized.clone()) {
                servers.push(json!({ "server": sv, "url": normalized }));
            }
        }
    }
    servers
}

pub async fn get_animeflv_slug(client: &Client, title: &str, romaji: Option<&str>, english: Option<&str>) -> Option<String> {
    let mut queries: Vec<String> = [Some(title), romaji, english]
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    let simp = simplify_title(title);
    if !simp.is_empty() && !queries.contains(&simp) {
        queries.push(simp);
    }
    for q in queries {
        if let Ok(res) = client
            .get("https://www3.animeflv.net/browse")
            .query(&[("q", q.as_str())])
            .header("User-Agent", SOURCE_UA)
            .timeout(Duration::from_secs(8))
            .send()
            .await
        {
            if let Ok(html) = res.text().await {
                if let Some(slug) = parse_animeflv_slug(&html) {
                    return Some(slug);
                }
            }
        }
    }
    None
}

pub async fn get_animeflv_episodes(client: &Client, slug: &str) -> Result<Vec<Value>, String> {
    let html = client
        .get(format!("https://www3.animeflv.net/anime/{slug}"))
        .header("User-Agent", SOURCE_UA)
        .timeout(Duration::from_secs(8))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .text()
        .await
        .map_err(|e| e.to_string())?;
    Ok(parse_animeflv_episodes(&html, slug))
}

pub async fn get_animeflv_servers(client: &Client, episode_url: &str) -> Result<Vec<Value>, String> {
    let html = client
        .get(episode_url)
        .header("User-Agent", SOURCE_UA)
        .timeout(Duration::from_secs(8))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .text()
        .await
        .map_err(|e| e.to_string())?;
    Ok(parse_animeflv_servers(&html))
}

// =========================================================================
// JKAnime
// =========================================================================

pub fn parse_jkanime_candidates(html: &str) -> Vec<AnimeTitleCandidate> {
    let doc = Html::parse_document(html);
    let card_sel = Selector::parse("div.anime__item, div.card, .filtro-resultados article, article").unwrap();
    let a_sel = Selector::parse("a[href]").unwrap();
    let h_sel = Selector::parse("h5, h4, h3, .anime__item__text a, .title").unwrap();
    let re = Regex::new(r"jkanime\.net/([a-zA-Z0-9\-_]+)/?$").unwrap();
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    for card in doc.select(&card_sel) {
        let mut slug_opt = None;
        for a in card.select(&a_sel) {
            let href = a.value().attr("href").unwrap_or("");
            if let Some(caps) = re.captures(href) {
                let cand = &caps[1];
                if !JK_EXCLUDED.contains(&cand) {
                    slug_opt = Some(cand.to_string());
                    break;
                }
            }
        }
        let Some(slug) = slug_opt else { continue };
        if !seen.insert(slug.clone()) { continue }
        let title = card
            .select(&h_sel)
            .next()
            .map(|e| e.text().collect::<Vec<_>>().join(" ").trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| slug.replace('-', " "));
        out.push(AnimeTitleCandidate { slug, title });
    }

    if out.is_empty() {
        for el in doc.select(&a_sel) {
            let href = el.value().attr("href").unwrap_or("");
            if let Some(caps) = re.captures(href) {
                let cand = &caps[1];
                if !JK_EXCLUDED.contains(&cand) && seen.insert(cand.to_string()) {
                    let title = el.text().collect::<Vec<_>>().join(" ").trim().to_string();
                    out.push(AnimeTitleCandidate {
                        slug: cand.to_string(),
                        title: if title.is_empty() { cand.replace('-', " ") } else { title },
                    });
                }
            }
        }
    }
    out
}

pub fn parse_jkanime_slug(html: &str) -> Option<String> {
    parse_jkanime_candidates(html).into_iter().next().map(|c| c.slug)
}

pub fn parse_jkanime_servers(html: &str) -> Vec<Value> {
    let doc = Html::parse_document(html);
    let s_sel = Selector::parse("script:not([src])").unwrap();
    let mut all_scripts = String::new();
    let mut server_script = String::new();
    for el in doc.select(&s_sel) {
        let txt = el.text().collect::<Vec<_>>().join("");
        if txt.contains("var servers = [") {
            server_script = txt.clone();
        }
        all_scripts.push_str(&txt);
        all_scripts.push('\n');
    }
    let mut servers: Vec<Value> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let re = Regex::new(r"var servers = (\[.*?\]);").unwrap();
    if let Some(caps) = re.captures(&server_script) {
        if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&caps[1]) {
            for item in arr {
                let (Some(remote), Some(sv)) = (
                    item.get("remote").and_then(Value::as_str),
                    item.get("server").and_then(Value::as_str),
                ) else {
                    continue;
                };
                if let Ok(bytes) = BASE64_STD.decode(remote.as_bytes()) {
                    if let Ok(raw_url) = String::from_utf8(bytes) {
                        let url = raw_url.trim().replace("mega.nz/file/", "mega.nz/embed/");
                        let lower = url.to_ascii_lowercase();
                        // Omit direct file-download pages (not embeddable players)
                        if lower.contains("mediafire.com/file/") || lower.contains("1fichier.com/") {
                            continue;
                        }
                        if (url.starts_with("https://") || url.starts_with("http://")) && seen.insert(url.clone()) {
                            servers.push(json!({ "server": sv, "url": url }));
                        }
                    }
                }
            }
        }
    }

    // Also extract native jkplayer iframe players from video[N] = '<iframe src="...">'
    let video_re = Regex::new(r#"video\[(\d+)\]\s*=\s*'([^']*<iframe[^>]+src="([^"]+)"[^']*)'"#).unwrap();
    for caps in video_re.captures_iter(&all_scripts) {
        let raw_src = caps[3].trim();
        if raw_src.contains("{id}") || raw_src.contains('{') {
            continue;
        }
        let abs = if raw_src.starts_with('/') {
            format!("https://jkanime.net{raw_src}")
        } else {
            raw_src.to_string()
        };
        if (abs.starts_with("https://") || abs.starts_with("http://")) && seen.insert(abs.clone()) {
            let idx = &caps[1];
            let label = if abs.contains("/jkplayer/umv") {
                "Desu".to_string()
            } else if abs.contains("/jkplayer/um") {
                "JKPlayer".to_string()
            } else {
                format!("Mirror {idx}")
            };
            servers.push(json!({ "server": label, "url": abs }));
        }
    }

    if servers.is_empty() {
        let i_sel = Selector::parse("iframe[src]").unwrap();
        for el in doc.select(&i_sel) {
            let src = el.value().attr("src").unwrap_or("");
            if src.starts_with("http") && seen.insert(src.to_string()) {
                if let Ok(parsed) = Url::parse(src) {
                    let domain = parsed.host_str().unwrap_or("Servidor").trim_start_matches("www.");
                    servers.push(json!({ "server": domain, "url": src }));
                }
            }
        }
    }
    servers
}

pub async fn get_jkanime_slug(client: &Client, title: &str, romaji: Option<&str>, english: Option<&str>) -> Option<String> {
    let aliases: Vec<String> = [Some(title), romaji, english]
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    let mut queries = aliases.clone();
    let simp = simplify_title(title);
    if !simp.is_empty() && !queries.contains(&simp) {
        queries.push(simp);
    }
    queries.dedup();
    let alias_refs: Vec<&str> = aliases.iter().map(String::as_str).collect();
    let mut by_slug: HashMap<String, AnimeTitleCandidate> = HashMap::new();
    for q in queries {
        let encoded = q
            .trim()
            .chars()
            .map(|c| match c {
                'a'..='z' | 'A'..='Z' | '0'..='9' | '-' | '_' | '.' => c.to_string(),
                ' ' => "%20".to_string(),
                other => {
                    let mut buf = [0u8; 4];
                    other
                        .encode_utf8(&mut buf)
                        .bytes()
                        .map(|b| format!("%{b:02X}"))
                        .collect::<String>()
                }
            })
            .collect::<String>();
        let search_url = format!("https://jkanime.net/buscar/{encoded}/");
        if let Ok(res) = client
            .get(&search_url)
            .header("User-Agent", SOURCE_UA)
            .timeout(Duration::from_secs(8))
            .send()
            .await
        {
            if let Ok(html) = res.text().await {
                for cand in parse_jkanime_candidates(&html) {
                    by_slug.insert(cand.slug.clone(), cand);
                }
            }
        }
        if !by_slug.is_empty() {
            let list: Vec<AnimeTitleCandidate> = by_slug.values().cloned().collect();
            if let Some(m) = find_best_anime_title_match(&alias_refs, &list) {
                return Some(m.candidate.slug);
            }
        }
    }
    None
}

pub async fn get_jkanime_episodes(client: &Client, slug: &str) -> Result<Vec<Value>, String> {
    let detail_url = format!("https://jkanime.net/{slug}/");
    let res = client
        .get(&detail_url)
        .header("User-Agent", SOURCE_UA)
        .timeout(Duration::from_secs(8))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let cookies = res
        .headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter_map(|c| c.split(';').next())
        .collect::<Vec<_>>()
        .join("; ");
    let html = res.text().await.map_err(|e| e.to_string())?;

    let (token, last_option_text) = {
        let doc = Html::parse_document(&html);
        let tok_sel = Selector::parse("meta[name='csrf-token']").unwrap();
        let opt_sel = Selector::parse(".anime__pagination option").unwrap();
        let token = doc
            .select(&tok_sel)
            .next()
            .and_then(|el| el.value().attr("content"))
            .map(str::to_string);
        let last_opt = doc
            .select(&opt_sel)
            .last()
            .map(|el| el.text().collect::<Vec<_>>().join(" "));
        (token, last_opt)
    };
    let id_re = Regex::new(r"ajax/(?:episodes|search_episode|votado)/(\d+)").unwrap();
    let anime_id = id_re.captures(&html).map(|c| c[1].to_string());

    let mut total = 0i64;
    if let (Some(tok), Some(aid)) = (token, anime_id) {
        if let Ok(ajax_res) = client
            .post(format!("https://jkanime.net/ajax/episodes/{aid}/1"))
            .header("User-Agent", SOURCE_UA)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .header("Referer", &detail_url)
            .header("Cookie", &cookies)
            .timeout(Duration::from_secs(8))
            .body(format!("_token={}", url::form_urlencoded::byte_serialize(tok.as_bytes()).collect::<String>()))
            .send()
            .await
        {
            if let Ok(body) = ajax_res.json::<Value>().await {
                if let Some(n) = body.get("total").and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))) {
                    total = n;
                }
            }
        }
    }

    if total == 0 {
        if let Some(last) = last_option_text {
            let re = Regex::new(r"-\s*(\d+)").unwrap();
            if let Some(caps) = re.captures(&last) {
                total = caps[1].parse::<i64>().unwrap_or(0);
            }
        }
    }
    if total == 0 {
        total = 12;
    }

    Ok((1..=total)
        .map(|i| json!({ "number": i, "url": format!("https://jkanime.net/{slug}/{i}/") }))
        .collect())
}

pub async fn get_jkanime_servers(client: &Client, episode_url: &str) -> Result<Vec<Value>, String> {
    let html = client
        .get(episode_url)
        .header("User-Agent", SOURCE_UA)
        .timeout(Duration::from_secs(8))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .text()
        .await
        .map_err(|e| e.to_string())?;
    Ok(parse_jkanime_servers(&html))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sveltekit_devalue_and_animeav1_html_fallback_work() {
        let data = json!({
            "nodes": [{
                "type": "data",
                "data": [
                    { "media": 1 },
                    { "title": 2, "slug": 3, "malId": 4, "episodes": 5, "episodesCount": 6 },
                    "Frieren",
                    "frieren",
                    52991,
                    [7],
                    1,
                    { "id": 8, "number": 9 },
                    100,
                    1
                ]
            }]
        });
        let media = extract_animeav1_media_data(&data, "frieren").unwrap();
        assert_eq!(media.title, "Frieren");
        assert_eq!(media.mal_id, Some(52991));
        assert_eq!(media.episodes.len(), 1);
        assert_eq!(media.extraction_source, "sveltekit");

        let html = r#"<h1>Frieren</h1><a href="/media/frieren/2">2</a><a href="/media/frieren/1">1</a>"#;
        let hm = extract_animeav1_media_data_from_html(html, "frieren");
        assert_eq!(hm.episodes.len(), 2);
        assert_eq!(hm.episodes[0].number, 1);
        assert_eq!(hm.extraction_source, "html");
    }

    #[test]
    fn tioanime_animeflv_and_jkanime_parsers_extract_episodes_and_servers() {
        let tio = r#"<a href="/ver/frieren-2">Ep 2</a><a href="/ver/frieren-1">Ep 1</a>"#;
        assert_eq!(parse_tioanime_episodes(tio, "frieren").len(), 2);

        let tio_sv = r#"<script>var videos = [["Voe","https://voe.sx/e/abc"]];</script>"#;
        let parsed_tio = parse_tioanime_servers(tio_sv);
        assert_eq!(parsed_tio[0]["server"], "Voe");

        let flv_sv = r#"<script>var videos = {"SUB":[{"server":"mega","code":"abc123"}]};</script>"#;
        let parsed_flv = parse_animeflv_servers(flv_sv);
        assert_eq!(parsed_flv[0]["url"], "https://mega.nz/embed#!abc123");

        let encoded = BASE64_STD.encode("https://mega.nz/embed/xyz");
        let jk_sv = format!(r#"<script>var servers = [{{"server":"Mega","remote":"{encoded}"}}];</script>"#);
        let parsed_jk = parse_jkanime_servers(&jk_sv);
        assert_eq!(parsed_jk[0]["url"], "https://mega.nz/embed/xyz");
    }
}
