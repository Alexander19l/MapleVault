use regex::Regex;
use reqwest::Client;
use serde_json::Value;
use std::collections::HashSet;
use std::time::Duration;
use url::Url;

use crate::manga::{
    build_chapter_zip, MangaChapter, MangaChapterPages, MangaSearchItem, RequestGate,
    MAX_DOWNLOAD_BYTES, MAX_PAGE_COUNT, MAX_SEARCH_LIMIT,
};

const SHADEMANGA_SITE_URL: &str = "https://shademanga.com";
const SHADEMANGA_API_URL: &str = "https://shademanga.com/api";
const SHADEMANGA_CDN_HOST: &str = "cdn.shademanga.com";
const USER_AGENT: &str = "Mozilla/5.0 MapleVault/1.0";

fn get_public_id(val: Option<&Value>) -> Option<String> {
    let s = val?.as_str()?;
    Regex::new(r"^[A-Za-z0-9]{4,32}$")
        .unwrap()
        .is_match(s)
        .then(|| s.to_string())
}

fn get_text(val: Option<&Value>, max_len: usize) -> Option<String> {
    let s = val?.as_str()?;
    let norm = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if norm.is_empty() {
        None
    } else {
        Some(norm.chars().take(max_len).collect())
    }
}

pub fn is_safe_shademanga_image_url(value: &str) -> Option<String> {
    if value.is_empty() || value.len() > 4096 {
        return None;
    }
    let mut parsed = Url::parse(value).ok()?;
    if parsed.scheme() != "https"
        || parsed.host_str()?.to_ascii_lowercase() != SHADEMANGA_CDN_HOST
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return None;
    }
    parsed.set_fragment(None);
    Some(parsed.to_string())
}

pub fn to_search_item(val: &Value) -> Option<MangaSearchItem> {
    if val.get("esMayorDeEdad").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let id = get_public_id(val.get("publicId"))?;
    let title = get_text(val.get("titulo"), 240)?;
    let cover_url = val
        .get("portadaUrl")
        .and_then(Value::as_str)
        .and_then(is_safe_shademanga_image_url);
    Some(MangaSearchItem {
        id: id.clone(),
        title,
        title_english: None,
        title_romaji: None,
        synopsis: get_text(val.get("descripcion"), 20_000),
        status: get_text(val.get("estado"), 80),
        year: None,
        content_rating: Some("safe".to_string()),
        cover_url,
        source_url: format!("{SHADEMANGA_SITE_URL}/serie/{id}"),
        tags: None,
    })
}

fn get_page_number(url: &str) -> Option<u32> {
    let parsed = Url::parse(url).ok()?;
    let file_name = parsed.path_segments()?.last()?;
    let re = Regex::new(r"(?i)^(\d+)\.[a-z0-9]+$").unwrap();
    re.captures(file_name)?.get(1)?.as_str().parse::<u32>().ok().filter(|&n| n > 0)
}

fn get_image_ext(url: &str) -> &'static str {
    let lower = url.to_ascii_lowercase();
    if lower.ends_with(".png") {
        "png"
    } else if lower.ends_with(".jpg") {
        "jpg"
    } else if lower.ends_with(".jpeg") {
        "jpeg"
    } else {
        "webp"
    }
}

pub async fn search(client: &Client, gate: &RequestGate, query: &str, limit: usize) -> Result<Vec<MangaSearchItem>, String> {
    let q = query.trim().chars().take(120).collect::<String>();
    if q.is_empty() {
        return Ok(Vec::new());
    }
    let take = limit.clamp(1, MAX_SEARCH_LIMIT);
    gate.acquire().await;
    let body: Value = client
        .get(format!("{SHADEMANGA_API_URL}/series-locales/search-candidates"))
        .query(&[
            ("q", q),
            ("take", take.to_string()),
            ("excludeAdult", "true".to_string()),
        ])
        .header("User-Agent", USER_AGENT)
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    Ok(body
        .as_array()
        .map(|arr| arr.iter().filter_map(to_search_item).take(take).collect())
        .unwrap_or_default())
}

pub async fn get_recent(client: &Client, gate: &RequestGate, limit: usize) -> Result<Vec<MangaSearchItem>, String> {
    let take = limit.clamp(1, MAX_SEARCH_LIMIT);
    gate.acquire().await;
    let body: Value = client
        .get(format!("{SHADEMANGA_API_URL}/series-locales/novedades-recientes"))
        .header("User-Agent", USER_AGENT)
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    Ok(body
        .as_array()
        .map(|arr| arr.iter().filter_map(to_search_item).take(take).collect())
        .unwrap_or_default())
}

pub async fn get_details(client: &Client, gate: &RequestGate, manga_id: &str) -> Result<MangaSearchItem, String> {
    gate.acquire().await;
    let body: Value = client
        .get(format!("{SHADEMANGA_API_URL}/series-locales/{manga_id}"))
        .header("User-Agent", USER_AGENT)
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    let item = to_search_item(&body).ok_or_else(|| "ShadeManga no devolvió una ficha válida.".to_string())?;
    if item.id != manga_id {
        return Err("ShadeManga no devolvió una ficha válida.".to_string());
    }
    Ok(item)
}

pub async fn get_chapters(client: &Client, gate: &RequestGate, manga_id: &str) -> Result<Vec<MangaChapter>, String> {
    gate.acquire().await;
    let body: Value = client
        .get(format!("{SHADEMANGA_API_URL}/series-locales/{manga_id}/capitulos"))
        .query(&[("todos", "true")])
        .header("User-Agent", USER_AGENT)
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    let Some(arr) = body.as_array() else {
        return Ok(Vec::new());
    };
    let mut chapters: Vec<MangaChapter> = arr
        .iter()
        .take(10_000)
        .filter_map(|c| {
            if c.get("visible").and_then(Value::as_bool) == Some(false) {
                return None;
            }
            let id = get_public_id(c.get("publicId"))?;
            let number = c
                .get("numeroCapitulo")
                .and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                .filter(|n| n.is_finite())?;
            Some(MangaChapter {
                id: id.clone(),
                number: Some(number),
                volume: None,
                title: get_text(c.get("titulo"), 240),
                language: "es".to_string(),
                group: get_text(c.pointer("/grupoScan/nombre"), 120),
                published_at: get_text(c.get("fechaSubida"), 80),
                source_url: format!("{SHADEMANGA_SITE_URL}/serie/{manga_id}/capitulo/{id}"),
            })
        })
        .collect();
    chapters.sort_by(|a, b| {
        a.number
            .unwrap_or(f64::INFINITY)
            .partial_cmp(&b.number.unwrap_or(f64::INFINITY))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(chapters)
}

pub async fn get_pages(client: &Client, gate: &RequestGate, chapter_id: &str) -> Result<MangaChapterPages, String> {
    gate.acquire().await;
    let body: Value = client
        .get(format!("{SHADEMANGA_API_URL}/series-locales/capitulo/{chapter_id}/paginas"))
        .query(&[("conteo", "0")])
        .header("User-Agent", USER_AGENT)
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    if body.get("publicCapituloId").and_then(Value::as_str) != Some(chapter_id) {
        return Err("ShadeManga no devolvió páginas para el capítulo solicitado.".to_string());
    }
    let raw_pages = body
        .get("paginas")
        .and_then(Value::as_array)
        .ok_or_else(|| "ShadeManga no devolvió páginas para el capítulo solicitado.".to_string())?;
    let mut indexed: Vec<(usize, Option<u32>, String)> = raw_pages
        .iter()
        .enumerate()
        .filter_map(|(idx, v)| {
            let safe = is_safe_shademanga_image_url(v.as_str()?)?;
            let num = get_page_number(&safe);
            Some((idx, num, safe))
        })
        .collect();
    if indexed.is_empty() || indexed.len() > MAX_PAGE_COUNT {
        return Err("ShadeManga devolvió una cantidad de páginas no válida.".to_string());
    }
    indexed.sort_by(|a, b| match (a.1, b.1) {
        (Some(na), Some(nb)) => na.cmp(&nb),
        _ => a.0.cmp(&b.0),
    });
    let mut unique = HashSet::new();
    let pages: Vec<String> = indexed.into_iter().map(|(_, _, u)| u).collect();
    if !pages.iter().all(|u| unique.insert(u.clone())) {
        return Err("ShadeManga devolvió páginas duplicadas.".to_string());
    }
    Ok(MangaChapterPages {
        chapter_id: chapter_id.to_string(),
        quality: "data".to_string(),
        pages,
    })
}

pub async fn download_pages(client: &Client, gate: &RequestGate, pages: &[String]) -> Result<Vec<u8>, String> {
    if pages.is_empty() || pages.len() > MAX_PAGE_COUNT {
        return Err("El capítulo contiene una cantidad de páginas no válida.".to_string());
    }
    let mut files = Vec::with_capacity(pages.len());
    let mut total_bytes = 0usize;
    for (idx, raw_url) in pages.iter().enumerate() {
        let safe = is_safe_shademanga_image_url(raw_url)
            .ok_or_else(|| "La página no pertenece a la CDN permitida de ShadeManga.".to_string())?;
        gate.acquire().await;
        let bytes = client
            .get(&safe)
            .header("User-Agent", USER_AGENT)
            .header("Referer", SHADEMANGA_SITE_URL)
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
        files.push((format!("{:03}.{}", idx + 1, get_image_ext(&safe)), bytes.to_vec()));
    }
    build_chapter_zip(&files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn filters_adult_series_and_restricts_cdn_host() {
        let adult = json!({ "publicId": "Abcd12", "titulo": "Adult", "esMayorDeEdad": true });
        assert!(to_search_item(&adult).is_none());

        let safe = json!({
            "publicId": "Abcd12",
            "titulo": "Solo Leveling",
            "portadaUrl": "https://cdn.shademanga.com/covers/1.webp"
        });
        assert_eq!(to_search_item(&safe).unwrap().id, "Abcd12");
        assert!(is_safe_shademanga_image_url("https://evil.shademanga.com/1.webp").is_none());
    }
}
