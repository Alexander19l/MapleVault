use reqwest::Client;
use serde_json::Value;
use std::collections::HashSet;
use std::time::Duration;
use url::Url;

use crate::manga::{
    build_chapter_zip, MangaChapter, MangaChapterPages, MangaSearchFilters, MangaSearchItem,
    MangaTagOption, RequestGate, MAX_DOWNLOAD_BYTES, MAX_PAGE_COUNT, MAX_SEARCH_LIMIT,
};

const MANGADEX_BASE_URL: &str = "https://api.mangadex.org";
const MANGADEX_USER_AGENT: &str = "MapleVault/1.0";
const MANGADEX_UPLOADS_HOST: &str = "uploads.mangadex.org";
const MANGADEX_AT_HOME_SUFFIX: &str = ".mangadex.network";
const MAX_CHAPTER_LIMIT: usize = 100;
const MAX_TOTAL_CHAPTERS: usize = 10_000;
const EXCLUDED_TAG_NAMES: &[&str] = &["loli"];

fn get_localized(value: Option<&Value>, preferred: &[&str]) -> Option<String> {
    let map = value?.as_object()?;
    for lang in preferred {
        if let Some(s) = map.get(*lang).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            return Some(s.to_string());
        }
    }
    map.values()
        .find_map(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn get_cover_url(entity: &Value) -> Option<String> {
    let id = entity.get("id").and_then(Value::as_str)?;
    let rels = entity.get("relationships").and_then(Value::as_array)?;
    let file_name = rels
        .iter()
        .find(|r| r.get("type").and_then(Value::as_str) == Some("cover_art"))
        .and_then(|r| r.pointer("/attributes/fileName"))
        .and_then(Value::as_str)
        .filter(|s| s.len() <= 255)?;
    Some(format!(
        "https://{MANGADEX_UPLOADS_HOST}/covers/{id}/{file_name}.512.jpg"
    ))
}

pub fn to_search_item(entity: &Value) -> Option<MangaSearchItem> {
    if entity.get("type").and_then(Value::as_str) != Some("manga") {
        return None;
    }
    let id = entity.get("id").and_then(Value::as_str)?.to_string();
    let attrs = entity.get("attributes")?;
    let title = get_localized(attrs.get("title"), &["es", "en", "ja-ro", "ja"])
        .unwrap_or_else(|| "Título no disponible".to_string());
    let alt_titles = attrs.get("altTitles").and_then(Value::as_array);
    let title_english = alt_titles.and_then(|arr| {
        arr.iter().find_map(|item| get_localized(Some(item), &["en"]))
    });
    let title_romaji = alt_titles.and_then(|arr| {
        arr.iter().find_map(|item| get_localized(Some(item), &["ja-ro", "ja-latn"]))
    });
    let tags: Vec<String> = attrs
        .get("tags")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|t| get_localized(t.pointer("/attributes/name"), &["es", "en"]))
                .collect()
        })
        .unwrap_or_default();

    Some(MangaSearchItem {
        id: id.clone(),
        title,
        title_english,
        title_romaji,
        synopsis: get_localized(attrs.get("description"), &["es", "en", "ja-ro", "ja"]),
        status: attrs.get("status").and_then(Value::as_str).map(str::to_string),
        year: attrs.get("year").and_then(Value::as_i64),
        content_rating: attrs.get("contentRating").and_then(Value::as_str).map(str::to_string),
        cover_url: get_cover_url(entity),
        source_url: format!("https://mangadex.org/title/{id}"),
        tags: Some(tags),
    })
}

pub fn to_chapter(entity: &Value) -> Option<MangaChapter> {
    if entity.get("type").and_then(Value::as_str) != Some("chapter") {
        return None;
    }
    let id = entity.get("id").and_then(Value::as_str)?.to_string();
    let attrs = entity.get("attributes")?;
    let lang = match attrs.get("translatedLanguage").and_then(Value::as_str)? {
        "es" | "es-la" => "es",
        "en" => "en",
        _ => return None,
    };
    let number = attrs
        .get("chapter")
        .and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse::<f64>().ok())))
        .filter(|n| n.is_finite());
    let group = entity
        .get("relationships")
        .and_then(Value::as_array)
        .and_then(|rels| {
            rels.iter()
                .find(|r| r.get("type").and_then(Value::as_str) == Some("scanlation_group"))
                .and_then(|r| r.pointer("/attributes/name"))
                .and_then(Value::as_str)
                .map(str::to_string)
        });

    Some(MangaChapter {
        id: id.clone(),
        number,
        volume: attrs.get("volume").and_then(Value::as_str).map(str::to_string),
        title: attrs.get("title").and_then(Value::as_str).map(str::to_string),
        language: lang.to_string(),
        group,
        published_at: attrs.get("publishAt").and_then(Value::as_str).map(str::to_string),
        source_url: format!("https://mangadex.org/chapter/{id}"),
    })
}

pub fn is_safe_mangadex_image_url(value: &str) -> Option<String> {
    if value.is_empty() || value.len() > 4096 {
        return None;
    }
    let mut parsed = Url::parse(value).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    let allowed = host == MANGADEX_UPLOADS_HOST || host.ends_with(MANGADEX_AT_HOME_SUFFIX);
    if parsed.scheme() != "https" || !allowed || !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    parsed.set_fragment(None);
    Some(parsed.to_string())
}

pub async fn search(
    client: &Client,
    gate: &RequestGate,
    query: &str,
    limit: usize,
    filters: &MangaSearchFilters,
) -> Result<Vec<MangaSearchItem>, String> {
    let q = query.trim().chars().take(160).collect::<String>();
    if q.is_empty() && !filters.recent {
        return Ok(Vec::new());
    }
    let safe_limit = limit.clamp(1, MAX_SEARCH_LIMIT);
    let offset = filters.page.min(100) * safe_limit;
    let mut params: Vec<(&str, String)> = vec![
        ("limit", safe_limit.to_string()),
        ("offset", offset.to_string()),
        ("contentRating[]", "safe".to_string()),
        ("contentRating[]", "suggestive".to_string()),
        ("includes[]", "cover_art".to_string()),
    ];
    if !q.is_empty() {
        params.push(("title", q));
    }
    if filters.recent {
        params.push(("order[latestUploadedChapter]", "desc".to_string()));
    }
    let included: Vec<&String> = filters.genres.iter().chain(filters.tags.iter()).take(8).collect();
    if !included.is_empty() {
        for tag in included {
            params.push(("includedTags[]", tag.clone()));
        }
        params.push(("includedTagsMode", "AND".to_string()));
    }
    if let Some(st) = filters.status.as_deref().filter(|s| !s.is_empty()) {
        params.push(("status[]", st.to_string()));
    }

    gate.acquire().await;
    let body: Value = client
        .get(format!("{MANGADEX_BASE_URL}/manga"))
        .header("User-Agent", MANGADEX_USER_AGENT)
        .query(&params)
        .timeout(Duration::from_secs(12))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    if body.get("result").and_then(Value::as_str) != Some("ok") {
        return Ok(Vec::new());
    }
    Ok(body
        .get("data")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(to_search_item).collect())
        .unwrap_or_default())
}

pub async fn get_tags(client: &Client, gate: &RequestGate) -> Result<Vec<MangaTagOption>, String> {
    gate.acquire().await;
    let body: Value = client
        .get(format!("{MANGADEX_BASE_URL}/manga/tag"))
        .header("User-Agent", MANGADEX_USER_AGENT)
        .query(&[("limit", "100")])
        .timeout(Duration::from_secs(12))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    Ok(body
        .get("data")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|tag| {
                    let id = tag.get("id").and_then(Value::as_str)?.to_string();
                    let name = get_localized(tag.pointer("/attributes/name"), &["es", "en"])?;
                    if EXCLUDED_TAG_NAMES.contains(&name.to_ascii_lowercase().as_str()) {
                        return None;
                    }
                    let group = match tag.pointer("/attributes/group").and_then(Value::as_str) {
                        Some("genre") => "genre",
                        Some("theme") => "theme",
                        Some("format") => "format",
                        _ => "other",
                    };
                    Some(MangaTagOption {
                        id,
                        name,
                        group: group.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default())
}

pub async fn get_details(
    client: &Client,
    gate: &RequestGate,
    manga_id: &str,
) -> Result<MangaSearchItem, String> {
    gate.acquire().await;
    let body: Value = client
        .get(format!("{MANGADEX_BASE_URL}/manga/{manga_id}"))
        .header("User-Agent", MANGADEX_USER_AGENT)
        .query(&[("includes[]", "cover_art")])
        .timeout(Duration::from_secs(12))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    if body.get("result").and_then(Value::as_str) != Some("ok") {
        return Err("MangaDex no devolvió una ficha válida.".to_string());
    }
    body.get("data")
        .and_then(to_search_item)
        .ok_or_else(|| "MangaDex no devolvió una ficha válida.".to_string())
}

pub async fn get_chapters(
    client: &Client,
    gate: &RequestGate,
    manga_id: &str,
    languages: &[String],
) -> Result<Vec<MangaChapter>, String> {
    let mut translated_langs: Vec<&str> = Vec::new();
    for l in languages {
        if l == "es" {
            if !translated_langs.contains(&"es") {
                translated_langs.push("es");
            }
            if !translated_langs.contains(&"es-la") {
                translated_langs.push("es-la");
            }
        } else if l == "en" && !translated_langs.contains(&"en") {
            translated_langs.push("en");
        }
    }
    if translated_langs.is_empty() {
        translated_langs = vec!["es", "es-la", "en"];
    }

    let mut seen: HashSet<String> = HashSet::new();
    let mut chapters: Vec<MangaChapter> = Vec::new();
    let mut expected_total: Option<usize> = None;
    let mut offset = 0usize;

    while offset < MAX_TOTAL_CHAPTERS {
        let mut params: Vec<(&str, String)> = vec![
            ("contentRating[]", "safe".to_string()),
            ("contentRating[]", "suggestive".to_string()),
            ("includes[]", "scanlation_group".to_string()),
            ("order[chapter]", "asc".to_string()),
            ("limit", MAX_CHAPTER_LIMIT.to_string()),
            ("offset", offset.to_string()),
        ];
        for tl in &translated_langs {
            params.push(("translatedLanguage[]", (*tl).to_string()));
        }
        gate.acquire().await;
        let body: Value = client
            .get(format!("{MANGADEX_BASE_URL}/manga/{manga_id}/feed"))
            .header("User-Agent", MANGADEX_USER_AGENT)
            .query(&params)
            .timeout(Duration::from_secs(12))
            .send()
            .await
            .map_err(|e| e.to_string())?
            .json()
            .await
            .map_err(|e| e.to_string())?;
        if let Some(total) = body.get("total").and_then(Value::as_u64) {
            expected_total = Some(total as usize);
        }
        let page = body.get("data").and_then(Value::as_array).cloned().unwrap_or_default();
        let page_len = page.len();
        for entity in page {
            if let Some(ch) = to_chapter(&entity) {
                if seen.insert(ch.id.clone()) {
                    chapters.push(ch);
                }
            }
        }
        offset += MAX_CHAPTER_LIMIT;
        if page_len == 0
            || expected_total.map(|t| offset >= t).unwrap_or(false)
            || (expected_total.is_none() && page_len < MAX_CHAPTER_LIMIT)
        {
            break;
        }
    }

    chapters.sort_by(|a, b| {
        let an = a.number.unwrap_or(f64::INFINITY);
        let bn = b.number.unwrap_or(f64::INFINITY);
        an.partial_cmp(&bn)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.language.cmp(&b.language).reverse()) // 'es' before 'en'
            .then_with(|| a.published_at.cmp(&b.published_at))
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(chapters)
}

pub async fn get_pages(
    client: &Client,
    gate: &RequestGate,
    chapter_id: &str,
    quality: &str,
) -> Result<MangaChapterPages, String> {
    gate.acquire().await;
    let body: Value = client
        .get(format!("{MANGADEX_BASE_URL}/at-home/server/{chapter_id}"))
        .header("User-Agent", MANGADEX_USER_AGENT)
        .timeout(Duration::from_secs(12))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    let base_url = body.get("baseUrl").and_then(Value::as_str).unwrap_or("");
    let hash = body.pointer("/chapter/hash").and_then(Value::as_str).unwrap_or("");
    let (mut chosen_quality, field) = if quality == "data-saver" {
        ("data-saver", "dataSaver")
    } else {
        ("data", "data")
    };
    let mut files = body
        .pointer(&format!("/chapter/{field}"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if chosen_quality == "data" && files.is_empty() {
        let fallback = body
            .pointer("/chapter/dataSaver")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if !fallback.is_empty() {
            files = fallback;
            chosen_quality = "data-saver";
        }
    }
    if base_url.is_empty() || hash.is_empty() || files.len() > MAX_PAGE_COUNT {
        return Err("El capítulo no tiene páginas disponibles.".to_string());
    }
    let pages: Vec<String> = files
        .iter()
        .filter_map(Value::as_str)
        .filter(|f| f.len() <= 512)
        .filter_map(|f| is_safe_mangadex_image_url(&format!("{base_url}/{chosen_quality}/{hash}/{f}")))
        .collect();
    if pages.is_empty() {
        return Err("El capítulo no tiene páginas disponibles.".to_string());
    }
    Ok(MangaChapterPages {
        chapter_id: chapter_id.to_string(),
        quality: chosen_quality.to_string(),
        pages,
    })
}

pub async fn download_pages(
    client: &Client,
    gate: &RequestGate,
    pages: &[String],
) -> Result<Vec<u8>, String> {
    if pages.is_empty() || pages.len() > MAX_PAGE_COUNT {
        return Err("El capítulo contiene una cantidad de páginas no válida.".to_string());
    }
    let mut files = Vec::with_capacity(pages.len());
    let mut total_bytes = 0usize;
    for (idx, raw_url) in pages.iter().enumerate() {
        let safe_url = is_safe_mangadex_image_url(raw_url)
            .ok_or_else(|| "La página del capítulo no pertenece a MangaDex.".to_string())?;
        gate.acquire().await;
        let bytes = client
            .get(&safe_url)
            .header("User-Agent", MANGADEX_USER_AGENT)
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
        let lower = safe_url.to_ascii_lowercase();
        let ext = if lower.ends_with(".png") {
            "png"
        } else if lower.ends_with(".webp") {
            "webp"
        } else if lower.ends_with(".gif") {
            "gif"
        } else {
            "jpg"
        };
        files.push((format!("{:03}.{ext}", idx + 1), bytes.to_vec()));
    }
    build_chapter_zip(&files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn normalizes_es_la_to_es_and_validates_image_hosts() {
        let entity = json!({
            "id": "abc",
            "type": "chapter",
            "attributes": { "translatedLanguage": "es-la", "chapter": "12.5", "title": "Cap" }
        });
        let ch = to_chapter(&entity).unwrap();
        assert_eq!(ch.language, "es");
        assert_eq!(ch.number, Some(12.5));

        assert!(is_safe_mangadex_image_url("https://uploads.mangadex.org/data/h/1.jpg").is_some());
        assert!(is_safe_mangadex_image_url("https://s1.mangadex.network/data/h/1.jpg").is_some());
        assert!(is_safe_mangadex_image_url("https://evil.example/1.jpg").is_none());
    }
}
