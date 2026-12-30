pub mod mangadex;
pub mod shademanga;
pub mod zonatmo;

use regex::Regex;
use serde::{Deserialize, Serialize};
use std::io::{Cursor, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

pub const MAX_SEARCH_LIMIT: usize = 24;
pub const MAX_PAGE_COUNT: usize = 500;
pub const MAX_DOWNLOAD_BYTES: usize = 256 * 1024 * 1024;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MangaProviderDescriptor {
    pub id: String,
    pub label: String,
    pub base_url: String,
    pub languages: Vec<String>,
    pub status: String,
    pub enabled: bool,
    pub notes: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MangaSearchItem {
    pub id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_english: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_romaji: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub synopsis: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub year: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_rating: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cover_url: Option<String>,
    pub source_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MangaChapter {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub language: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub published_at: Option<String>,
    pub source_url: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MangaChapterPages {
    pub chapter_id: String,
    pub quality: String,
    pub pages: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MangaTagOption {
    pub id: String,
    pub name: String,
    pub group: String,
}

#[derive(Debug, Clone, Default)]
pub struct MangaSearchFilters {
    pub genres: Vec<String>,
    pub tags: Vec<String>,
    pub status: Option<String>,
    pub page: usize,
    pub recent: bool,
}

#[derive(Clone)]
pub struct RequestGate {
    next_at: Arc<Mutex<Instant>>,
    interval: Duration,
}

impl RequestGate {
    pub fn new(interval_ms: u64) -> Self {
        Self {
            next_at: Arc::new(Mutex::new(Instant::now())),
            interval: Duration::from_millis(interval_ms),
        }
    }

    pub async fn acquire(&self) {
        let sleep_for = {
            let mut next = self.next_at.lock().await;
            let now = Instant::now();
            let wait = if *next > now {
                *next - now
            } else {
                Duration::ZERO
            };
            *next = now + wait + self.interval;
            wait
        };
        if !sleep_for.is_zero() {
            tokio::time::sleep(sleep_for).await;
        }
    }
}

#[derive(Clone)]
pub struct MangaProviderState {
    pub mangadex_gate: RequestGate,
    pub zonatmo: zonatmo::ZonaTmoState,
    pub shademanga_gate: RequestGate,
}

impl Default for MangaProviderState {
    fn default() -> Self {
        Self {
            mangadex_gate: RequestGate::new(250),
            zonatmo: zonatmo::ZonaTmoState::default(),
            shademanga_gate: RequestGate::new(600),
        }
    }
}

pub fn get_manga_provider_descriptors() -> Vec<MangaProviderDescriptor> {
    vec![
        MangaProviderDescriptor {
            id: "mangadex".to_string(),
            label: "MangaDex".to_string(),
            base_url: "https://api.mangadex.org".to_string(),
            languages: vec!["es".to_string(), "en".to_string()],
            status: "active".to_string(),
            enabled: true,
            notes: "Proveedor principal mediante API pública; capítulos bajo demanda.".to_string(),
        },
        MangaProviderDescriptor {
            id: "zonatmo".to_string(),
            label: "ZonaTMO".to_string(),
            base_url: "https://zonatmo.org".to_string(),
            languages: vec!["es".to_string()],
            status: "active".to_string(),
            enabled: true,
            notes: "Catálogo público en español con extracción limitada y ordenamiento local de capítulos.".to_string(),
        },
        MangaProviderDescriptor {
            id: "shademanga".to_string(),
            label: "ShadeManga".to_string(),
            base_url: "https://shademanga.com/api".to_string(),
            languages: vec!["es".to_string()],
            status: "active".to_string(),
            enabled: true,
            notes: "Catálogo en español mediante los endpoints JSON públicos usados por su aplicación web.".to_string(),
        },
    ]
}

pub fn get_manga_provider(id: Option<&str>) -> Option<MangaProviderDescriptor> {
    let target = id.filter(|s| !s.is_empty()).unwrap_or("mangadex");
    get_manga_provider_descriptors()
        .into_iter()
        .find(|p| p.id == target)
}

pub fn is_valid_manga_id(provider_id: &str, value: &str) -> bool {
    match provider_id {
        "mangadex" => Regex::new(r"(?i)^[0-9a-f-]{36}$").unwrap().is_match(value),
        "zonatmo" => Regex::new(r"^[A-Za-z0-9_-]{16,512}$").unwrap().is_match(value),
        "shademanga" => Regex::new(r"^[A-Za-z0-9]{4,32}$").unwrap().is_match(value),
        _ => false,
    }
}

pub fn is_valid_chapter_id(provider_id: &str, value: &str) -> bool {
    match provider_id {
        "mangadex" => Regex::new(r"(?i)^[0-9a-f-]{36}$").unwrap().is_match(value),
        "zonatmo" => Regex::new(r"^\d{1,12}$").unwrap().is_match(value),
        "shademanga" => Regex::new(r"^[A-Za-z0-9]{4,32}$").unwrap().is_match(value),
        _ => false,
    }
}

pub fn is_valid_external_manga_id(value: &str) -> bool {
    Regex::new(r"^[A-Za-z0-9_-]{4,512}$").unwrap().is_match(value)
}

pub fn sanitize_download_name(value: &str, fallback: &str) -> String {
    let invalid = Regex::new(r#"[<>:"/\\|?*\x00-\x1f]"#).unwrap();
    let spaces = Regex::new(r"\s+").unwrap();
    let base = if value.is_empty() { fallback } else { value };
    let cleaned = invalid.replace_all(base, " ");
    let collapsed = spaces.replace_all(&cleaned, " ");
    let trimmed = collapsed.trim().trim_end_matches(['.', ' ']);
    let res = if trimmed.is_empty() { fallback } else { trimmed };
    res.chars().take(120).collect()
}

pub fn build_chapter_zip(files: &[(String, Vec<u8>)]) -> Result<Vec<u8>, String> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (name, data) in files {
            writer
                .start_file(name, opts)
                .map_err(|e| e.to_string())?;
            writer.write_all(data).map_err(|e| e.to_string())?;
        }
        writer.finish().map_err(|e| e.to_string())?;
    }
    Ok(cursor.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use zip::ZipArchive;

    #[test]
    fn zip_roundtrip_and_id_validation() {
        let archive_bytes = build_chapter_zip(&[
            ("001.jpg".to_string(), b"page1".to_vec()),
            ("002.jpg".to_string(), b"page2".to_vec()),
        ])
        .unwrap();
        let mut zip = ZipArchive::new(Cursor::new(archive_bytes)).unwrap();
        assert_eq!(zip.len(), 2);
        assert_eq!(zip.by_index(0).unwrap().name(), "001.jpg");

        assert!(is_valid_manga_id("mangadex", "123e4567-e89b-12d3-a456-426614174000"));
        assert!(!is_valid_manga_id("mangadex", "not-a-uuid"));
        assert!(is_valid_chapter_id("zonatmo", "123456"));
        assert!(!is_valid_chapter_id("zonatmo", "abc"));
        assert!(is_valid_manga_id("shademanga", "AbCd1234"));
    }
}
