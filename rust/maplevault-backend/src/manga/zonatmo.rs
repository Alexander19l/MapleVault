use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use regex::Regex;
use reqwest::Client;
use scraper::{Html, Selector};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;
use url::Url;

use crate::manga::{
    build_chapter_zip, MangaChapter, MangaChapterPages, MangaSearchItem, RequestGate,
    MAX_DOWNLOAD_BYTES, MAX_PAGE_COUNT, MAX_SEARCH_LIMIT,
};

const ZONATMO_BASE_URL: &str = "https://zonatmo.org";
const USER_AGENT: &str = "Mozilla/5.0 MapleVault/1.0";
const DETAIL_CACHE_TTL: Duration = Duration::from_secs(5 * 60);
const DETAIL_CACHE_LIMIT: usize = 16;

#[derive(Clone)]
pub struct ZonaTmoState {
    pub gate: RequestGate,
    pub cache: Arc<Mutex<HashMap<String, (Instant, String)>>>,
}

impl Default for ZonaTmoState {
    fn default() -> Self {
        Self {
            gate: RequestGate::new(900),
            cache: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

pub fn encode_source_path(path: &str) -> String {
    URL_SAFE_NO_PAD.encode(path.as_bytes())
}

pub fn decode_source_path(value: &str) -> Option<String> {
    let bytes = URL_SAFE_NO_PAD.decode(value.as_bytes()).ok()?;
    let decoded = String::from_utf8(bytes).ok()?;
    decoded.starts_with("/library/").then_some(decoded)
}

fn get_allowed_url(value: &str, allowed_hosts: &[&str]) -> Option<String> {
    if value.is_empty() || value.len() > 4096 {
        return None;
    }
    let base = Url::parse(ZONATMO_BASE_URL).ok()?;
    let mut parsed = base.join(value).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    let allowed = allowed_hosts
        .iter()
        .any(|h| host == *h || host.ends_with(h));
    if parsed.scheme() != "https" || !allowed || !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    parsed.set_fragment(None);
    Some(parsed.to_string())
}

fn get_chapter_number(text: &str) -> Option<f64> {
    let re = Regex::new(r"(?i)cap[ií]tulo\s+([0-9]+(?:\.[0-9]+)?)").unwrap();
    re.captures(text).and_then(|c| c[1].parse::<f64>().ok())
}

fn get_page_number(text: &str) -> Option<u32> {
    let re = Regex::new(r"(?i)(?:p[aá]gina\s*)?(\d+)(?:\.[a-z]+)?$").unwrap();
    re.captures(text)
        .and_then(|c| c[1].parse::<u32>().ok())
        .filter(|&n| n > 0)
}

pub fn parse_search_html(html: &str, limit: usize) -> Vec<MangaSearchItem> {
    let doc = Html::parse_document(html);
    let link_sel = Selector::parse(".element a[href*='/library/']").unwrap();
    let title_sel = Selector::parse(".thumbnail-title h4").unwrap();
    let img_sel = Selector::parse("img").unwrap();
    let thumb_sel = Selector::parse(".thumbnail").unwrap();
    let style_url_re = Regex::new(r#"(?i)url\(['"]?([^'")]+)['"]?\)"#).unwrap();
    let cap = limit.clamp(1, MAX_SEARCH_LIMIT);
    let mut results = Vec::new();

    for el in doc.select(&link_sel) {
        if results.len() >= cap {
            break;
        }
        let Some(href) = el.value().attr("href") else {
            continue;
        };
        let Some(safe) = get_allowed_url(href, &["zonatmo.org"]) else {
            continue;
        };
        let Ok(parsed) = Url::parse(&safe) else {
            continue;
        };
        if !parsed.path().starts_with("/library/") {
            continue;
        }
        let path = match parsed.query() {
            Some(q) => format!("{}?{q}", parsed.path()),
            None => parsed.path().to_string(),
        };
        let title = el
            .select(&title_sel)
            .next()
            .map(|t| t.text().collect::<Vec<_>>().join(" "))
            .unwrap_or_default()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if title.is_empty() {
            continue;
        }
        let cover = el
            .select(&img_sel)
            .next()
            .and_then(|i| {
                i.value()
                    .attr("src")
                    .or_else(|| i.value().attr("data-src"))
                    .or_else(|| i.value().attr("data-original"))
            })
            .filter(|s| !s.trim().is_empty() && !s.starts_with("data:"))
            .and_then(|s| get_allowed_url(s, &["zonatmo.org"]))
            .or_else(|| {
                el.select(&thumb_sel).next().and_then(|t| {
                    t.value()
                        .attr("data-bg")
                        .or_else(|| t.value().attr("data-src"))
                        .or_else(|| {
                            t.value().attr("style").and_then(|st| {
                                style_url_re.captures(st).and_then(|c| c.get(1)).map(|m| m.as_str())
                            })
                        })
                        .and_then(|s| get_allowed_url(s.trim(), &["zonatmo.org"]))
                })
            });
        results.push(MangaSearchItem {
            id: encode_source_path(&path),
            title,
            title_english: None,
            title_romaji: None,
            synopsis: None,
            status: None,
            year: None,
            content_rating: None,
            cover_url: cover,
            source_url: format!("{ZONATMO_BASE_URL}{path}"),
            tags: None,
        });
    }
    results
}

async fn get_detail_html(client: &Client, state: &ZonaTmoState, manga_id: &str) -> Result<(String, String), String> {
    let path = decode_source_path(manga_id)
        .ok_or_else(|| "Identificador de manga de ZonaTMO inválido.".to_string())?;
    {
        let cache = state.cache.lock().await;
        if let Some((exp, html)) = cache.get(&path) {
            if *exp > Instant::now() {
                return Ok((html.clone(), path));
            }
        }
    }
    state.gate.acquire().await;
    let html = client
        .get(format!("{ZONATMO_BASE_URL}{path}"))
        .header("User-Agent", USER_AGENT)
        .header("Referer", ZONATMO_BASE_URL)
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .text()
        .await
        .map_err(|e| e.to_string())?;

    let mut cache = state.cache.lock().await;
    if cache.len() >= DETAIL_CACHE_LIMIT {
        if let Some(first_key) = cache.keys().next().cloned() {
            cache.remove(&first_key);
        }
    }
    cache.insert(path.clone(), (Instant::now() + DETAIL_CACHE_TTL, html.clone()));
    Ok((html, path))
}

pub async fn search(client: &Client, state: &ZonaTmoState, query: &str, limit: usize, page: usize) -> Result<Vec<MangaSearchItem>, String> {
    let q = query.trim().chars().take(120).collect::<String>();
    if q.is_empty() {
        return Ok(Vec::new());
    }
    state.gate.acquire().await;
    let html = client
        .get(format!("{ZONATMO_BASE_URL}/biblioteca"))
        .query(&[("title", q), ("_pg", (page + 1).max(1).to_string())])
        .header("User-Agent", USER_AGENT)
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .text()
        .await
        .map_err(|e| e.to_string())?;
    Ok(parse_search_html(&html, limit))
}

pub async fn get_recent(client: &Client, state: &ZonaTmoState, limit: usize) -> Result<Vec<MangaSearchItem>, String> {
    state.gate.acquire().await;
    let html = client
        .get(format!("{ZONATMO_BASE_URL}/biblioteca"))
        .query(&[("_pg", "1")])
        .header("User-Agent", USER_AGENT)
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .text()
        .await
        .map_err(|e| e.to_string())?;
    Ok(parse_search_html(&html, limit))
}

pub async fn get_details(client: &Client, state: &ZonaTmoState, manga_id: &str) -> Result<MangaSearchItem, String> {
    let (html, path) = get_detail_html(client, state, manga_id).await?;
    let doc = Html::parse_document(&html);
    let h1_sel = Selector::parse("h1.element-title, h1:not(.book-type)").unwrap();
    let syn_sel = Selector::parse("#manga-synopsis").unwrap();
    let og_sel = Selector::parse("meta[property='og:image']").unwrap();
    let title = doc
        .select(&h1_sel)
        .next()
        .map(|e| e.text().collect::<Vec<_>>().join(" ").split_whitespace().collect::<Vec<_>>().join(" "))
        .unwrap_or_default();
    if title.is_empty() {
        return Err("ZonaTMO no devolvió una ficha válida.".to_string());
    }
    let synopsis = doc
        .select(&syn_sel)
        .next()
        .map(|e| e.text().collect::<Vec<_>>().join(" ").split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|s| !s.is_empty());
    let cover_url = doc
        .select(&og_sel)
        .next()
        .and_then(|e| e.value().attr("content"))
        .and_then(|u| get_allowed_url(u, &["zonatmo.org"]));

    Ok(MangaSearchItem {
        id: manga_id.to_string(),
        title,
        title_english: None,
        title_romaji: None,
        synopsis,
        status: None,
        year: None,
        content_rating: None,
        cover_url,
        source_url: format!("{ZONATMO_BASE_URL}{path}"),
        tags: None,
    })
}

pub async fn get_chapters(client: &Client, state: &ZonaTmoState, manga_id: &str) -> Result<Vec<MangaChapter>, String> {
    let (html, path) = get_detail_html(client, state, manga_id).await?;
    let detail_url = format!("{ZONATMO_BASE_URL}{path}");
    let doc = Html::parse_document(&html);
    let li_sel = Selector::parse("li.upload-link").unwrap();
    let a_sel = Selector::parse("a[href*='/view_uploads/']").unwrap();
    let date_sel = Selector::parse(".text-muted").unwrap();
    let mut chapters = Vec::new();

    for item in doc.select(&li_sel) {
        if chapters.len() >= 10_000 {
            break;
        }
        let Some(href) = item.select(&a_sel).next().and_then(|a| a.value().attr("href")) else {
            continue;
        };
        let Some(reader_url) = get_allowed_url(href, &["zonatmo.org"]) else {
            continue;
        };
        let Ok(parsed) = Url::parse(&reader_url) else {
            continue;
        };
        let Some(chapter_id) = parsed.path_segments().and_then(|s| s.last()).map(str::to_string) else {
            continue;
        };
        if !chapter_id.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let text = item.text().collect::<Vec<_>>().join(" ");
        let published_at = item
            .select(&date_sel)
            .last()
            .map(|e| e.text().collect::<Vec<_>>().join(" ").trim().to_string())
            .filter(|s| !s.is_empty());
        chapters.push(MangaChapter {
            id: chapter_id,
            number: get_chapter_number(&text),
            volume: None,
            title: None,
            language: "es".to_string(),
            group: None,
            published_at,
            source_url: detail_url.clone(),
        });
    }

    chapters.sort_by(|a, b| {
        a.number
            .unwrap_or(f64::INFINITY)
            .partial_cmp(&b.number.unwrap_or(f64::INFINITY))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(chapters)
}

pub async fn get_pages(client: &Client, state: &ZonaTmoState, chapter_id: &str) -> Result<MangaChapterPages, String> {
    state.gate.acquire().await;
    let html = client
        .get(format!("{ZONATMO_BASE_URL}/view_uploads/{chapter_id}"))
        .header("User-Agent", USER_AGENT)
        .header("Referer", ZONATMO_BASE_URL)
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .text()
        .await
        .map_err(|e| e.to_string())?;
    let doc = Html::parse_document(&html);
    let img_sel = Selector::parse("img[alt^='Página']").unwrap();
    let mut pages: Vec<(Option<u32>, String)> = doc
        .select(&img_sel)
        .filter_map(|el| {
            let src = el.value().attr("src")?;
            let safe = get_allowed_url(src, &[".zonatmo.org"])?;
            let alt = el.value().attr("alt").unwrap_or(&safe);
            Some((get_page_number(alt), safe))
        })
        .collect();
    pages.sort_by_key(|(n, _)| n.unwrap_or(u32::MAX));
    if pages.is_empty() || pages.len() > MAX_PAGE_COUNT {
        return Err("ZonaTMO no devolvió páginas válidas para el capítulo.".to_string());
    }
    Ok(MangaChapterPages {
        chapter_id: chapter_id.to_string(),
        quality: "data".to_string(),
        pages: pages.into_iter().map(|(_, u)| u).collect(),
    })
}

pub async fn download_pages(client: &Client, state: &ZonaTmoState, pages: &[String]) -> Result<Vec<u8>, String> {
    if pages.is_empty() || pages.len() > MAX_PAGE_COUNT {
        return Err("El capítulo contiene una cantidad de páginas no válida.".to_string());
    }
    let mut files = Vec::with_capacity(pages.len());
    let mut total_bytes = 0usize;
    for (idx, raw_url) in pages.iter().enumerate() {
        let safe = get_allowed_url(raw_url, &[".zonatmo.org"])
            .ok_or_else(|| "La página no pertenece a una CDN permitida de ZonaTMO.".to_string())?;
        state.gate.acquire().await;
        let bytes = client
            .get(&safe)
            .header("User-Agent", USER_AGENT)
            .header("Referer", ZONATMO_BASE_URL)
            .timeout(Duration::from_secs(15))
            .send()
            .await
            .map_err(|e| e.to_string())?
            .bytes()
            .await
            .map_err(|e| e.to_string())?;
        total_bytes += bytes.len();
        if total_bytes > MAX_DOWNLOAD_BYTES {
            return Err("El capítulo supera el tamaño máximo permitido.".to_string());
        }
        files.push((format!("{:03}.webp", idx + 1), bytes.to_vec()));
    }
    build_chapter_zip(&files)
}
