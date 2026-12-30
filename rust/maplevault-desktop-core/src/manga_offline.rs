use maplevault_backend::manga_offline::{
    download_and_save_manga_chapter, get_manga_download_root, list_offline_manga_chapters,
    read_offline_manga_chapter, save_manga_archive, OfflineChapter, ReadOfflineChapterResult,
    SaveArchiveResult,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadChapterOfflineRequest {
    pub chapter_id: String,
    pub source: String,
    pub quality: Option<String>,
    pub series: String,
    pub chapter: String,
}

pub async fn handle_download_chapter_offline(
    req: &DownloadChapterOfflineRequest,
    base_url: &str,
    api_token: &str,
    downloads_dir: &Path,
) -> SaveArchiveResult {
    download_and_save_manga_chapter(
        base_url,
        api_token,
        &req.chapter_id,
        &req.source,
        req.quality.as_deref().unwrap_or("data"),
        &req.series,
        &req.chapter,
        downloads_dir,
    )
    .await
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveArchiveRequest {
    pub series: String,
    pub file_name: String,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ListChaptersRequest {
    pub series: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ListChaptersResponse {
    pub chapters: Vec<OfflineChapter>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReadChapterRequest {
    pub series: String,
    pub chapter: String,
    pub offset: Option<usize>,
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OpenFolderResponse {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub fn manga_download_root(downloads_dir: &Path) -> PathBuf {
    get_manga_download_root(downloads_dir)
}

pub fn handle_save_archive(req: &SaveArchiveRequest, downloads_dir: &Path) -> SaveArchiveResult {
    save_manga_archive(&req.series, &req.file_name, &req.data, downloads_dir)
}

pub fn handle_list_chapters(
    req: &ListChaptersRequest,
    downloads_dir: &Path,
) -> ListChaptersResponse {
    let root = get_manga_download_root(downloads_dir);
    ListChaptersResponse {
        chapters: list_offline_manga_chapters(&root, &req.series),
    }
}

pub fn handle_read_chapter(
    req: &ReadChapterRequest,
    downloads_dir: &Path,
) -> ReadOfflineChapterResult {
    let root = get_manga_download_root(downloads_dir);
    read_offline_manga_chapter(
        &root,
        &req.series,
        &req.chapter,
        req.offset.unwrap_or(0),
        req.limit.unwrap_or(6),
    )
}
