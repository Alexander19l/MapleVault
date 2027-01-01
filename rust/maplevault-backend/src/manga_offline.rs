use base64::{engine::general_purpose::STANDARD as BASE64_STD, Engine as _};
use regex::Regex;
use serde::Serialize;
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Component, Path, PathBuf};
use zip::ZipArchive;

pub const MAX_PAGES: usize = 500;
pub const MAX_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Debug, Clone, Serialize)]
pub struct SaveArchiveResult {
    pub saved: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", rename = "extractedPages")]
    pub extracted_pages: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OfflineChapter {
    pub key: String,
    pub label: String,
    pub pages: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReadOfflineChapterResult {
    pub pages: Vec<String>,
    pub total: usize,
    pub offset: usize,
    #[serde(rename = "hasMore")]
    pub has_more: bool,
}

/// Downloads a manga chapter ZIP directly from the embedded local backend (bypassing
/// giant JSON `Array.from(uint8Array)` IPC payloads) and extracts it safely to disk.
pub async fn download_and_save_manga_chapter(
    base_url: &str,
    api_token: &str,
    chapter_id: &str,
    source: &str,
    quality: &str,
    series: &str,
    chapter_label: &str,
    downloads_dir: &Path,
) -> SaveArchiveResult {
    let mut parsed_url = match url::Url::parse(base_url.trim_end_matches('/')) {
        Ok(u) => u,
        Err(e) => {
            return SaveArchiveResult {
                saved: false,
                path: None,
                extracted_pages: None,
                error: Some(format!("URL local inválida: {e}")),
            }
        }
    };
    {
        let Ok(mut segs) = parsed_url.path_segments_mut() else {
            return SaveArchiveResult {
                saved: false,
                path: None,
                extracted_pages: None,
                error: Some("URL local inválida para descarga.".to_string()),
            };
        };
        segs.extend(["manga", "online", "chapters", chapter_id, "download"]);
    }
    let url = parsed_url.to_string();
    let client = match reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(120))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            return SaveArchiveResult {
                saved: false,
                path: None,
                extracted_pages: None,
                error: Some(format!("No se pudo iniciar el cliente HTTP local: {e}")),
            }
        }
    };

    let res = match client
        .get(&url)
        .header("X-MapleVault-Token", api_token)
        .query(&[
            ("source", source),
            ("quality", quality),
            ("series", series),
            ("chapter", chapter_label),
        ])
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            return SaveArchiveResult {
                saved: false,
                path: None,
                extracted_pages: None,
                error: Some(format!("Error descargando capítulo: {e}")),
            }
        }
    };

    if !res.status().is_success() {
        return SaveArchiveResult {
            saved: false,
            path: None,
            extracted_pages: None,
            error: Some(format!("El backend respondió HTTP {}", res.status().as_u16())),
        };
    }

    let bytes = match res.bytes().await {
        Ok(b) => b,
        Err(e) => {
            return SaveArchiveResult {
                saved: false,
                path: None,
                extracted_pages: None,
                error: Some(format!("Error leyendo archivo descargado: {e}")),
            }
        }
    };

    let file_name = format!("{series} - Capitulo {chapter_label}.zip");
    let series_owned = series.to_string();
    let dl_dir = downloads_dir.to_path_buf();
    let data = bytes.to_vec();
    tokio::task::spawn_blocking(move || save_manga_archive(&series_owned, &file_name, &data, &dl_dir))
        .await
        .unwrap_or_else(|e| SaveArchiveResult {
            saved: false,
            path: None,
            extracted_pages: None,
            error: Some(format!("Error guardando capítulo offline: {e}")),
        })
}

fn is_image_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".webp")
        || lower.ends_with(".gif")
}

fn get_mime_type(file_name: &str) -> &'static str {
    let lower = file_name.to_ascii_lowercase();
    if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".webp") {
        "image/webp"
    } else if lower.ends_with(".gif") {
        "image/gif"
    } else {
        "image/jpeg"
    }
}

pub fn sanitize_manga_path_part(value: &str, fallback: &str) -> String {
    let invalid = Regex::new(r#"[<>:"/\\|?*\x00-\x1f]"#).unwrap();
    let spaces = Regex::new(r"\s+").unwrap();
    let base = if value.is_empty() { fallback } else { value };
    let cleaned = invalid.replace_all(base, " ");
    let collapsed = spaces.replace_all(&cleaned, " ");
    let trimmed = collapsed.trim().trim_end_matches(['.', ' ']);
    let result = if trimmed.is_empty() { fallback } else { trimmed };
    result.chars().take(120).collect()
}

pub fn get_manga_download_root(downloads_path: &Path) -> PathBuf {
    downloads_path.join("MapleVault").join("Mangas")
}

fn has_traversal_component(relative: &str) -> bool {
    let normalized = relative.replace('\\', "/");
    Path::new(&normalized)
        .components()
        .any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_)))
}

fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let mut ai = a.chars().peekable();
    let mut bi = b.chars().peekable();
    loop {
        match (ai.peek(), bi.peek()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (Some(ac), Some(bc)) if ac.is_ascii_digit() && bc.is_ascii_digit() => {
                let mut an = String::new();
                while let Some(&c) = ai.peek() {
                    if c.is_ascii_digit() {
                        an.push(c);
                        ai.next();
                    } else {
                        break;
                    }
                }
                let mut bn = String::new();
                while let Some(&c) = bi.peek() {
                    if c.is_ascii_digit() {
                        bn.push(c);
                        bi.next();
                    } else {
                        break;
                    }
                }
                let av: u64 = an.parse().unwrap_or(0);
                let bv: u64 = bn.parse().unwrap_or(0);
                match av.cmp(&bv) {
                    std::cmp::Ordering::Equal => continue,
                    ord => return ord,
                }
            }
            (Some(ac), Some(bc)) => {
                let al = ac.to_ascii_lowercase();
                let bl = bc.to_ascii_lowercase();
                match al.cmp(&bl) {
                    std::cmp::Ordering::Equal => {
                        ai.next();
                        bi.next();
                    }
                    ord => return ord,
                }
            }
        }
    }
}

/// Ports `saveMangaArchive` from `app/desktop/electron/mangaOfflineStorage.ts`.
pub fn save_manga_archive(
    series: &str,
    file_name: &str,
    data: &[u8],
    downloads_path: &Path,
) -> SaveArchiveResult {
    if data.is_empty() || (data.len() as u64) > MAX_BYTES {
        return SaveArchiveResult {
            saved: false,
            path: None,
            extracted_pages: None,
            error: Some("El archivo de manga supera el tamaño permitido.".to_string()),
        };
    }

    let mut archive = match ZipArchive::new(Cursor::new(data)) {
        Ok(a) => a,
        Err(_) => {
            return SaveArchiveResult {
                saved: false,
                path: None,
                extracted_pages: None,
                error: Some("El archivo de manga no es un ZIP válido.".to_string()),
            };
        }
    };

    let safe_series = sanitize_manga_path_part(series, "Manga");
    let raw_name = sanitize_manga_path_part(file_name, "capitulo.zip");
    let base_name = raw_name
        .strip_suffix(".zip")
        .or_else(|| raw_name.strip_suffix(".ZIP"))
        .unwrap_or(&raw_name);
    let safe_zip_name = format!("{base_name}.zip");

    let target_dir = get_manga_download_root(downloads_path).join(&safe_series);
    let target_zip = target_dir.join(&safe_zip_name);
    let chapter_dir = target_dir.join(base_name);

    if fs::create_dir_all(&target_dir).is_err() || fs::write(&target_zip, data).is_err() {
        return SaveArchiveResult {
            saved: false,
            path: None,
            extracted_pages: None,
            error: Some("No se pudo guardar el archivo de manga.".to_string()),
        };
    }

    let mut extracted_pages = 0usize;
    let mut extracted_bytes = 0u64;

    for i in 0..archive.len() {
        if extracted_pages >= MAX_PAGES {
            break;
        }
        let Ok(mut entry) = archive.by_index(i) else {
            continue;
        };
        if entry.is_dir() {
            continue;
        }
        let raw_entry_name = entry.name().replace('\\', "/");
        let relative = raw_entry_name.trim_start_matches('/');
        if !is_image_file(relative) || has_traversal_component(relative) {
            continue;
        }
        let dest = chapter_dir.join(relative);
        if let Some(parent) = dest.parent() {
            if fs::create_dir_all(parent).is_err() {
                continue;
            }
        }
        let mut buf = Vec::new();
        let remaining = MAX_BYTES.saturating_sub(extracted_bytes);
        if entry.by_ref().take(remaining + 1).read_to_end(&mut buf).is_err() {
            continue;
        }
        extracted_bytes += buf.len() as u64;
        if extracted_bytes > MAX_BYTES {
            break;
        }
        if fs::write(&dest, &buf).is_ok() {
            extracted_pages += 1;
        }
    }

    SaveArchiveResult {
        saved: true,
        path: Some(target_zip.to_string_lossy().to_string()),
        extracted_pages: Some(extracted_pages),
        error: None,
    }
}

fn collect_images(dir: &Path, prefix: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let rel = prefix.join(entry.file_name());
        if path.is_dir() {
            collect_images(&path, &rel, out);
        } else if path.is_file() && is_image_file(&entry.file_name().to_string_lossy()) {
            out.push(rel);
        }
    }
}

pub fn list_offline_manga_chapters(download_root: &Path, series: &str) -> Vec<OfflineChapter> {
    let dir = download_root.join(sanitize_manga_path_part(series, "Manga"));
    if !dir.exists() {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut chapters = Vec::new();
    for entry in entries.flatten() {
        if !entry.path().is_dir() {
            continue;
        }
        let mut images = Vec::new();
        collect_images(&entry.path(), Path::new(""), &mut images);
        if !images.is_empty() {
            let label = entry.file_name().to_string_lossy().to_string();
            chapters.push(OfflineChapter {
                key: label.clone(),
                label,
                pages: images.len(),
            });
        }
    }
    chapters.sort_by(|a, b| natural_cmp(&a.label, &b.label));
    chapters
}

pub fn read_offline_manga_chapter(
    download_root: &Path,
    series: &str,
    chapter: &str,
    offset: usize,
    limit: usize,
) -> ReadOfflineChapterResult {
    let dir = download_root.join(sanitize_manga_path_part(series, "Manga"));
    let chapter_clean = sanitize_manga_path_part(chapter, "");
    let clamped_offset = offset.min(MAX_PAGES);
    let clamped_limit = limit.clamp(1, 12);

    if chapter_clean.is_empty() || !dir.exists() {
        return ReadOfflineChapterResult {
            pages: Vec::new(),
            total: 0,
            offset: clamped_offset,
            has_more: false,
        };
    }

    let chapter_lower = chapter_clean.to_ascii_lowercase();
    let entries: Vec<_> = fs::read_dir(&dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .collect();

    let selected = entries
        .iter()
        .find(|e| e.file_name().to_string_lossy().to_ascii_lowercase() == chapter_lower)
        .or_else(|| {
            entries.iter().find(|e| {
                e.file_name()
                    .to_string_lossy()
                    .to_ascii_lowercase()
                    .contains(&format!("capitulo {chapter_lower}"))
            })
        });

    let Some(selected_entry) = selected else {
        return ReadOfflineChapterResult {
            pages: Vec::new(),
            total: 0,
            offset: clamped_offset,
            has_more: false,
        };
    };

    let chapter_dir = selected_entry.path();
    let mut files = Vec::new();
    collect_images(&chapter_dir, Path::new(""), &mut files);
    files.sort_by(|a, b| natural_cmp(&a.to_string_lossy(), &b.to_string_lossy()));
    files.truncate(MAX_PAGES);

    let total = files.len();
    let pages: Vec<String> = files
        .iter()
        .skip(clamped_offset)
        .take(clamped_limit)
        .filter_map(|rel| {
            let bytes = fs::read(chapter_dir.join(rel)).ok()?;
            let mime = get_mime_type(&rel.to_string_lossy());
            Some(format!("data:{mime};base64,{}", BASE64_STD.encode(bytes)))
        })
        .collect();
    let has_more = clamped_offset + pages.len() < total;

    ReadOfflineChapterResult {
        pages,
        total,
        offset: clamped_offset,
        has_more,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::tempdir;
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    fn build_test_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut zw = ZipWriter::new(&mut cursor);
            let opts = SimpleFileOptions::default();
            for (name, data) in entries {
                zw.start_file(*name, opts).unwrap();
                zw.write_all(data).unwrap();
            }
            zw.finish().unwrap();
        }
        cursor.into_inner()
    }

    #[test]
    fn saves_valid_zip_blocks_traversal_and_paginates_naturally() {
        let dir = tempdir().unwrap();
        let data = build_test_zip(&[
            ("page10.png", b"p10"),
            ("page2.png", b"p2"),
            ("page1.jpg", b"p1"),
            ("../escape.png", b"evil"),
            ("script.exe", b"malware"),
        ]);

        let saved = save_manga_archive("Berserk: Golden Age", "Capitulo 1", &data, dir.path());
        assert!(saved.saved);
        assert_eq!(saved.extracted_pages, Some(3));

        let root = get_manga_download_root(dir.path());
        let chapters = list_offline_manga_chapters(&root, "Berserk: Golden Age");
        assert_eq!(chapters.len(), 1);
        assert_eq!(chapters[0].pages, 3);

        let page_read = read_offline_manga_chapter(&root, "Berserk: Golden Age", "Capitulo 1", 0, 2);
        assert_eq!(page_read.total, 3);
        assert_eq!(page_read.pages.len(), 2);
        assert!(page_read.has_more);
        assert!(page_read.pages[0].starts_with("data:image/jpeg;base64,"));
        assert!(page_read.pages[1].starts_with("data:image/png;base64,"));
    }

    #[test]
    fn rejects_invalid_zip_without_creating_directory() {
        let dir = tempdir().unwrap();
        let res = save_manga_archive("Test", "Cap 1", b"not a zip", dir.path());
        assert!(!res.saved);
        assert!(!get_manga_download_root(dir.path()).exists());
    }
}
