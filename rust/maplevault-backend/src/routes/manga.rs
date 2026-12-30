use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
    Json, Router,
};
use rusqlite::{params, params_from_iter, types::Value as SqlValue, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::manga::{
    get_manga_provider, get_manga_provider_descriptors, is_valid_chapter_id,
    is_valid_external_manga_id, is_valid_manga_id, mangadex, sanitize_download_name, shademanga,
    zonatmo, MangaProviderDescriptor, MangaSearchFilters,
};
use crate::manga_proxy::{
    create_manga_page_proxy_path, extract_original_url_from_proxy, verify_manga_page_proxy,
    MAX_PROXY_IMAGE_BYTES,
};
use crate::routes::common::parse_positive_id;
use crate::routes::system::manga_source_candidates_json;
use crate::translation::{get_effective_translation_settings, translate_text_for_anime};
use crate::AppState;

const MANGA_READ_STATUSES: &[&str] = &["reading", "plan_to_read", "completed", "on_hold", "dropped"];

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/manga/online/providers", get(list_online_providers))
        .route("/manga/online/search", get(online_search))
        .route("/manga/online/recent", get(online_recent))
        .route("/manga/online/tags", get(online_tags))
        .route("/manga/online/page-proxy", get(manga_page_proxy))
        .route("/manga/online/:mangaId/details", get(online_details))
        .route("/manga/online/:mangaId/chapters", get(online_chapters))
        .route("/manga/online/chapters/:chapterId/pages", get(online_pages))
        .route("/manga/online/chapters/:chapterId/download", get(online_download))
        .route("/manga/library", post(save_manga_library))
        .route("/manga/sources", get(manga_sources))
        .route("/manga", get(list_local_manga))
        .route("/manga/:id", get(get_local_manga))
        .route("/manga/:id/user-list", put(update_manga_user_list))
        .route("/manga/:id/chapters", get(get_local_manga_chapters))
        .route("/manga/:id/similar-sources", get(get_similar_sources))
        .route("/manga/:id/link-source", post(link_source))
        .route("/manga/:id/primary-source", put(set_primary_source))
        .route("/manga/:id/link-source/:source", delete(unlink_source))
        .route("/manga/:id/sync-chapters", post(sync_manga_chapters))
}

fn request_host(headers: &HeaderMap) -> &str {
    headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty())
        .unwrap_or("127.0.0.1:5000")
}

fn proxy_cover_url(state: &AppState, host: &str, source: &str, raw_url: &str) -> Option<String> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.contains("/manga/online/page-proxy") {
        return Some(trimmed.to_string());
    }
    create_manga_page_proxy_path(source, trimmed, &state.proxy_secret)
        .map(|path| format!("http://{host}{path}"))
}

fn rewrite_value_cover(state: &AppState, host: &str, item: &mut Value, fallback_source: &str, field: &str) {
    let source = item
        .get("source")
        .and_then(Value::as_str)
        .unwrap_or(fallback_source)
        .to_string();
    let original = item.get(field).and_then(Value::as_str).map(str::to_string);
    if let Some(orig) = original {
        if let Some(proxied) = proxy_cover_url(state, host, &source, &orig) {
            if let Some(obj) = item.as_object_mut() {
                obj.insert(field.to_string(), Value::String(proxied));
            }
        }
    }
}

fn provider_response(p: &MangaProviderDescriptor) -> Value {
    json!({
        "id": p.id,
        "label": p.label,
        "language": p.languages.join("/"),
        "baseUrl": p.base_url
    })
}

fn require_provider(source: Option<&str>) -> Result<MangaProviderDescriptor, Response> {
    let Some(p) = get_manga_provider(source) else {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Proveedor de manga inválido.", "code": "MANGA_PROVIDER_INVALID" })),
        )
            .into_response());
    };
    if !p.enabled {
        return Err((
            StatusCode::CONFLICT,
            Json(json!({
                "error": format!("{} está deshabilitado y no puede consultarse.", p.label),
                "code": "MANGA_PROVIDER_DISABLED",
                "provider": p
            })),
        )
            .into_response());
    }
    Ok(p)
}

async fn with_spanish_synopsis(state: &AppState, mut manga: Value, entity_key: &str) -> Value {
    let settings = get_effective_translation_settings(&state.db.db_dir);
    let original = manga
        .get("synopsis")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let tr = translate_text_for_anime(
        &state.db,
        &state.no_redirect_http_client,
        &settings,
        None,
        entity_key,
        "synopsis",
        Some(&original),
    )
    .await;
    if let Some(obj) = manga.as_object_mut() {
        if !original.is_empty() {
            obj.insert("synopsis_original".to_string(), Value::String(original.clone()));
        }
        let final_syn = if tr.text.is_empty() { original } else { tr.text };
        if !final_syn.is_empty() {
            obj.insert("synopsis".to_string(), Value::String(final_syn));
        }
        obj.insert(
            "translation".to_string(),
            json!({
                "translated": tr.translated,
                "cached": tr.cached,
                "status": tr.status
            }),
        );
    }
    manga
}

async fn list_online_providers() -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "providers": get_manga_provider_descriptors(),
            "defaultProvider": "mangadex"
        })),
    )
        .into_response()
}

#[derive(Debug, Deserialize, Default)]
struct MangaOnlineSearchQuery {
    source: Option<String>,
    q: Option<String>,
    genres: Option<String>,
    tags: Option<String>,
    status: Option<String>,
    page: Option<usize>,
    limit: Option<usize>,
}

async fn online_search(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<MangaOnlineSearchQuery>,
) -> Response {
    let provider = match require_provider(query.source.as_deref()) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let filters = MangaSearchFilters {
        genres: query
            .genres
            .as_deref()
            .map(|s| s.split(',').filter(|x| !x.is_empty()).take(4).map(str::to_string).collect())
            .unwrap_or_default(),
        tags: query
            .tags
            .as_deref()
            .map(|s| s.split(',').filter(|x| !x.is_empty()).take(4).map(str::to_string).collect())
            .unwrap_or_default(),
        status: query.status.filter(|s| !s.is_empty()).map(|s| s.chars().take(32).collect()),
        page: query.page.unwrap_or(0).min(100),
        recent: false,
    };
    let q = query.q.as_deref().unwrap_or("").trim().chars().take(160).collect::<String>();
    if q.chars().count() < 2
        && filters.genres.is_empty()
        && filters.tags.is_empty()
        && filters.status.is_none()
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Escribe un título o selecciona al menos un género o tema." })),
        )
            .into_response();
    }
    let limit = query.limit.unwrap_or(20).clamp(1, 24);
    let result = match provider.id.as_str() {
        "mangadex" => mangadex::search(&state.http_client, &state.manga_providers.mangadex_gate, &q, limit, &filters).await,
        "zonatmo" => zonatmo::search(&state.http_client, &state.manga_providers.zonatmo, &q, limit, filters.page).await,
        "shademanga" => shademanga::search(&state.http_client, &state.manga_providers.shademanga_gate, &q, limit).await,
        _ => return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({ "error": "Proveedor no disponible." }))).into_response(),
    };

    match result {
        Ok(items) => {
            let has_more = items.len() >= limit;
            let host = request_host(&headers);
            let mut results_val = json!(items);
            if let Some(arr) = results_val.as_array_mut() {
                for item in arr {
                    rewrite_value_cover(&state, host, item, &provider.id, "coverUrl");
                }
            }
            (
                StatusCode::OK,
                Json(json!({
                    "provider": provider_response(&provider),
                    "results": results_val,
                    "page": filters.page,
                    "hasMore": has_more
                })),
            )
                .into_response()
        }
        Err(_) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({
                "error": format!("{} no está disponible en este momento. Intenta nuevamente más tarde.", provider.label),
                "code": "MANGA_PROVIDER_UNAVAILABLE"
            })),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize, Default)]
struct SourceLimitQuery {
    source: Option<String>,
    limit: Option<usize>,
}

async fn online_recent(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<SourceLimitQuery>,
) -> Response {
    let provider = match require_provider(query.source.as_deref()) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let limit = query.limit.unwrap_or(8).clamp(1, 24);
    let host = request_host(&headers);
    let cache_key = format!("manga:recent:{}:{limit}", provider.id);
    if let Some(mut cached) = state.get_cached(&cache_key) {
        if let Some(arr) = cached.as_array_mut() {
            for item in arr {
                rewrite_value_cover(&state, host, item, &provider.id, "coverUrl");
            }
        }
        return (StatusCode::OK, Json(json!({ "provider": provider_response(&provider), "results": cached, "supported": true }))).into_response();
    }
    let res = match provider.id.as_str() {
        "mangadex" => {
            let filters = MangaSearchFilters { recent: true, ..Default::default() };
            mangadex::search(&state.http_client, &state.manga_providers.mangadex_gate, "", limit, &filters).await
        }
        "zonatmo" => zonatmo::get_recent(&state.http_client, &state.manga_providers.zonatmo, limit).await,
        "shademanga" => shademanga::get_recent(&state.http_client, &state.manga_providers.shademanga_gate, limit).await,
        _ => Ok(Vec::new()),
    };
    match res {
        Ok(results) => {
            let raw_val = json!(results);
            state.set_cached(&cache_key, raw_val.clone(), std::time::Duration::from_secs(300));
            let mut proxied = raw_val;
            if let Some(arr) = proxied.as_array_mut() {
                for item in arr {
                    rewrite_value_cover(&state, host, item, &provider.id, "coverUrl");
                }
            }
            (StatusCode::OK, Json(json!({ "provider": provider_response(&provider), "results": proxied, "supported": true }))).into_response()
        }
        Err(_) => (StatusCode::OK, Json(json!({ "provider": provider_response(&provider), "results": [], "supported": false }))).into_response(),
    }
}

#[derive(Debug, Deserialize, Default)]
struct SourceOnlyQuery {
    source: Option<String>,
}

async fn online_tags(
    State(state): State<AppState>,
    Query(query): Query<SourceOnlyQuery>,
) -> Response {
    let provider = match require_provider(query.source.as_deref()) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if provider.id != "mangadex" {
        return (StatusCode::OK, Json(json!({ "provider": provider_response(&provider), "tags": [], "supported": false }))).into_response();
    }
    let cache_key = format!("manga:tags:{}", provider.id);
    if let Some(cached) = state.get_cached(&cache_key) {
        return (StatusCode::OK, Json(json!({ "provider": provider_response(&provider), "tags": cached, "supported": true }))).into_response();
    }
    match mangadex::get_tags(&state.http_client, &state.manga_providers.mangadex_gate).await {
        Ok(tags) => {
            let tags_val = json!(tags);
            state.set_cached(&cache_key, tags_val.clone(), std::time::Duration::from_secs(300));
            (StatusCode::OK, Json(json!({ "provider": provider_response(&provider), "tags": tags_val, "supported": true }))).into_response()
        }
        Err(_) => (StatusCode::OK, Json(json!({ "provider": provider_response(&provider), "tags": [], "supported": false }))).into_response(),
    }
}

async fn online_details(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(manga_id): Path<String>,
    Query(query): Query<SourceOnlyQuery>,
) -> Response {
    let provider = match require_provider(query.source.as_deref()) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if !is_valid_manga_id(&provider.id, &manga_id) {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Identificador de manga inválido." }))).into_response();
    }
    let res = match provider.id.as_str() {
        "mangadex" => mangadex::get_details(&state.http_client, &state.manga_providers.mangadex_gate, &manga_id).await,
        "zonatmo" => zonatmo::get_details(&state.http_client, &state.manga_providers.zonatmo, &manga_id).await,
        "shademanga" => shademanga::get_details(&state.http_client, &state.manga_providers.shademanga_gate, &manga_id).await,
        _ => Err("unavailable".to_string()),
    };
    match res {
        Ok(item) => {
            let entity_key = format!("manga:{}:{}", provider.id, item.id);
            let mut decorated = with_spanish_synopsis(&state, json!(item), &entity_key).await;
            rewrite_value_cover(&state, request_host(&headers), &mut decorated, &provider.id, "coverUrl");
            (StatusCode::OK, Json(json!({ "provider": provider_response(&provider), "manga": decorated }))).into_response()
        }
        Err(_) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({
                "error": format!("No se pudo cargar la ficha desde {}.", provider.label),
                "code": "MANGA_PROVIDER_DETAILS_UNAVAILABLE"
            })),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize, Default)]
struct ChaptersQuery {
    source: Option<String>,
    languages: Option<String>,
}

async fn online_chapters(
    State(state): State<AppState>,
    Path(manga_id): Path<String>,
    Query(query): Query<ChaptersQuery>,
) -> Response {
    let provider = match require_provider(query.source.as_deref()) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if !is_valid_manga_id(&provider.id, &manga_id) {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Identificador de manga inválido." }))).into_response();
    }
    let langs: Vec<String> = query
        .languages
        .as_deref()
        .unwrap_or("es,en")
        .split(',')
        .filter(|l| *l == "es" || *l == "en")
        .map(str::to_string)
        .collect();
    let res = match provider.id.as_str() {
        "mangadex" => mangadex::get_chapters(&state.http_client, &state.manga_providers.mangadex_gate, &manga_id, &langs).await,
        "zonatmo" => zonatmo::get_chapters(&state.http_client, &state.manga_providers.zonatmo, &manga_id).await,
        "shademanga" => shademanga::get_chapters(&state.http_client, &state.manga_providers.shademanga_gate, &manga_id).await,
        _ => Err("unavailable".to_string()),
    };
    match res {
        Ok(chapters) => (StatusCode::OK, Json(json!({ "provider": provider_response(&provider), "mangaId": manga_id, "chapters": chapters }))).into_response(),
        Err(_) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({
                "error": format!("No se pudieron cargar los capítulos desde {}.", provider.label),
                "code": "MANGA_PROVIDER_CHAPTERS_UNAVAILABLE"
            })),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize, Default)]
struct PagesQuery {
    source: Option<String>,
    quality: Option<String>,
}

async fn online_pages(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(chapter_id): Path<String>,
    Query(query): Query<PagesQuery>,
) -> Response {
    let provider = match require_provider(query.source.as_deref()) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if !is_valid_chapter_id(&provider.id, &chapter_id) {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Identificador de capítulo inválido." }))).into_response();
    }
    let quality = if query.quality.as_deref() == Some("data-saver") { "data-saver" } else { "data" };
    let res = match provider.id.as_str() {
        "mangadex" => mangadex::get_pages(&state.http_client, &state.manga_providers.mangadex_gate, &chapter_id, quality).await,
        "zonatmo" => zonatmo::get_pages(&state.http_client, &state.manga_providers.zonatmo, &chapter_id).await,
        "shademanga" => shademanga::get_pages(&state.http_client, &state.manga_providers.shademanga_gate, &chapter_id).await,
        _ => Err("unavailable".to_string()),
    };
    match res {
        Ok(p) => {
            let host = headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("127.0.0.1:5000");
            let proxied: Vec<String> = p
                .pages
                .iter()
                .filter_map(|page| create_manga_page_proxy_path(&provider.id, page, &state.proxy_secret))
                .map(|path| format!("http://{host}{path}"))
                .collect();
            if proxied.is_empty() {
                return (
                    StatusCode::BAD_GATEWAY,
                    Json(json!({ "error": "No se pudieron proteger las páginas del capítulo.", "code": "MANGA_PROVIDER_PAGES_UNAVAILABLE" })),
                )
                    .into_response();
            }
            (
                StatusCode::OK,
                Json(json!({
                    "provider": provider_response(&provider),
                    "chapterId": p.chapter_id,
                    "quality": p.quality,
                    "pages": proxied
                })),
            )
                .into_response()
        }
        Err(_) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({
                "error": format!("No se pudieron cargar las páginas del capítulo desde {}.", provider.label),
                "code": "MANGA_PROVIDER_PAGES_UNAVAILABLE"
            })),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize, Default)]
struct DownloadQuery {
    source: Option<String>,
    quality: Option<String>,
    series: Option<String>,
    chapter: Option<String>,
}

async fn online_download(
    State(state): State<AppState>,
    Path(chapter_id): Path<String>,
    Query(query): Query<DownloadQuery>,
) -> Response {
    let provider = match require_provider(query.source.as_deref()) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if !is_valid_chapter_id(&provider.id, &chapter_id) {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Identificador de capítulo inválido." }))).into_response();
    }
    let quality = if query.quality.as_deref() == Some("data-saver") { "data-saver" } else { "data" };
    let series_title = sanitize_download_name(query.series.as_deref().unwrap_or(""), "Manga");
    let ch_fallback: String = chapter_id.chars().take(8).collect();
    let ch_label = sanitize_download_name(query.chapter.as_deref().unwrap_or(""), &ch_fallback);

    let archive = match provider.id.as_str() {
        "mangadex" => match mangadex::get_pages(&state.http_client, &state.manga_providers.mangadex_gate, &chapter_id, quality).await {
            Ok(p) => mangadex::download_pages(&state.http_client, &state.manga_providers.mangadex_gate, &p.pages).await,
            Err(e) => Err(e),
        },
        "zonatmo" => match zonatmo::get_pages(&state.http_client, &state.manga_providers.zonatmo, &chapter_id).await {
            Ok(p) => zonatmo::download_pages(&state.http_client, &state.manga_providers.zonatmo, &p.pages).await,
            Err(e) => Err(e),
        },
        "shademanga" => match shademanga::get_pages(&state.http_client, &state.manga_providers.shademanga_gate, &chapter_id).await {
            Ok(p) => shademanga::download_pages(&state.http_client, &state.manga_providers.shademanga_gate, &p.pages).await,
            Err(e) => Err(e),
        },
        _ => Err("unavailable".to_string()),
    };

    match archive {
        Ok(bytes) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/zip")
            .header(header::CONTENT_LENGTH, bytes.len())
            .header(
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{series_title} - Capitulo {ch_label}.zip\""),
            )
            .body(Body::from(bytes))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response()),
        Err(_) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({
                "error": "No se pudo preparar la descarga del capítulo.",
                "code": "MANGA_PROVIDER_DOWNLOAD_UNAVAILABLE"
            })),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize)]
struct PageProxyQuery {
    provider: Option<String>,
    url: Option<String>,
    exp: Option<String>,
    sig: Option<String>,
    #[serde(rename = "verifyOnly")]
    verify_only: Option<String>,
}

async fn manga_page_proxy(
    State(state): State<AppState>,
    Query(query): Query<PageProxyQuery>,
) -> Response {
    let provider = query.provider.unwrap_or_default();
    let encoded_url = query.url.unwrap_or_default();
    let exp = query.exp.unwrap_or_default();
    let sig = query.sig.unwrap_or_default();

    let Some(provider_desc) = get_manga_provider(Some(&provider)) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let Some(target_url) =
        verify_manga_page_proxy(&provider, &encoded_url, &exp, &sig, &state.proxy_secret)
    else {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "URL de pagina de manga invalida o expirada." })),
        )
            .into_response();
    };
    if query.verify_only.as_deref() == Some("true") {
        return (StatusCode::OK, Json(json!({ "verified": true, "targetUrl": target_url }))).into_response();
    }

    let upstream = match state
        .http_client
        .get(&target_url)
        .header(header::REFERER, &provider_desc.base_url)
        .header(header::USER_AGENT, "MapleVault/1.0")
        .send()
        .await
    {
        Ok(r) if r.status().is_success() => r,
        _ => return StatusCode::BAD_GATEWAY.into_response(),
    };

    let content_type = upstream
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if !content_type.starts_with("image/") {
        return StatusCode::BAD_GATEWAY.into_response();
    }
    if upstream.content_length().map(|l| l as usize > MAX_PROXY_IMAGE_BYTES).unwrap_or(false) {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    }
    match upstream.bytes().await {
        Ok(bytes) if bytes.len() <= MAX_PROXY_IMAGE_BYTES => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, content_type)
            .header(header::CACHE_CONTROL, "private, max-age=3600")
            .body(Body::from(bytes))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response()),
        _ => StatusCode::BAD_GATEWAY.into_response(),
    }
}

fn bounded_text(val: Option<&Value>, max_len: usize) -> Option<String> {
    let s = val?.as_str()?;
    let norm = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if norm.is_empty() {
        None
    } else {
        Some(norm.chars().take(max_len).collect())
    }
}

async fn save_manga_library(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    let source = bounded_text(body.get("source"), 32);
    let external_id = body.get("externalId").and_then(Value::as_str).map(str::to_string);
    let title = bounded_text(body.get("title"), 240);
    let (Some(source), Some(external_id), Some(title)) = (source, external_id, title) else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "La ficha de manga local no es válida." }))).into_response();
    };
    if !is_valid_external_manga_id(&external_id) {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "La ficha de manga local no es válida." }))).into_response();
    }

    let res = state
        .db
        .with_transaction(move |conn| {
            let existing: Option<i64> = conn
                .query_row(
                    "SELECT id FROM manga WHERE source = ?1 AND CAST(external_id AS TEXT) = ?2 LIMIT 1",
                    params![source, external_id],
                    |r| r.get(0),
                )
                .optional()?;
            let title_romaji = bounded_text(body.get("titleRomaji"), 240);
            let title_english = bounded_text(body.get("titleEnglish"), 240);
            let synopsis = bounded_text(body.get("synopsis"), 20_000);
            let year = body.get("year").and_then(Value::as_i64);
            let status = bounded_text(body.get("status"), 40).unwrap_or_else(|| "unknown".to_string());
            let cover = bounded_text(body.get("coverUrl"), 4096)
                .map(|raw| extract_original_url_from_proxy(&raw));
            let source_url = bounded_text(body.get("sourceUrl"), 4096);
            let chapters_arr = body.get("chapters").and_then(Value::as_array).cloned().unwrap_or_default();
            let ch_count = chapters_arr.len() as i64;

            let manga_id = if let Some(id) = existing {
                conn.execute(
                    "UPDATE manga SET title=?1, title_romaji=?2, title_english=?3, synopsis=?4,
                     year=?5, status=?6, cover_image=?7, official_url=?8, chapters=?9, updated_at=CURRENT_TIMESTAMP
                     WHERE id=?10",
                    params![title, title_romaji, title_english, synopsis, year, status, cover, source_url, ch_count, id],
                )?;
                id
            } else {
                conn.execute(
                    "INSERT INTO manga (external_id, source, title, title_romaji, title_english, synopsis, year, status, format, cover_image, official_url, chapters)
                     VALUES (?1,?2,?3,?4,?5,?6,?7,?8,'manga',?9,?10,?11)",
                    params![external_id, source, title, title_romaji, title_english, synopsis, year, status, cover, source_url, ch_count],
                )?;
                let id = conn.last_insert_rowid();
                conn.execute(
                    "INSERT OR IGNORE INTO manga_user_list (manga_id, read_status) VALUES (?1, 'plan_to_read')",
                    params![id],
                )?;
                id
            };

            conn.execute("DELETE FROM manga_genres WHERE manga_id = ?1", params![manga_id])?;
            if let Some(genres) = body.get("genres").and_then(Value::as_array) {
                for g in genres.iter().filter_map(Value::as_str).take(20) {
                    let g_clean: String = g.trim().chars().take(80).collect();
                    if g_clean.is_empty() {
                        continue;
                    }
                    conn.execute("INSERT OR IGNORE INTO genres (name) VALUES (?1)", params![g_clean])?;
                    if let Some(gid) = conn
                        .query_row("SELECT id FROM genres WHERE name = ?1 LIMIT 1", params![g_clean], |r| r.get::<_, i64>(0))
                        .optional()?
                    {
                        conn.execute(
                            "INSERT OR IGNORE INTO manga_genres (manga_id, genre_id) VALUES (?1, ?2)",
                            params![manga_id, gid],
                        )?;
                    }
                }
            }

            conn.execute("DELETE FROM manga_chapters WHERE manga_id = ?1 AND source = ?2", params![manga_id, source])?;
            for ch in chapters_arr.iter().take(10_000) {
                let Some(ch_id) = ch.get("id").and_then(Value::as_str).filter(|s| is_valid_external_manga_id(s)) else {
                    continue;
                };
                let num = ch.get("number").and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse().ok())));
                let ch_title = bounded_text(ch.get("title"), 240);
                let ch_url = bounded_text(ch.get("sourceUrl"), 4096);
                let lang = if ch.get("language").and_then(Value::as_str) == Some("en") { "en" } else { "es" };
                let group = bounded_text(ch.get("group"), 120);
                let pub_at = bounded_text(ch.get("publishedAt"), 80);
                conn.execute(
                    "INSERT OR IGNORE INTO manga_chapters (manga_id, source, source_chapter_id, chapter_number, title, url, language, scanlator, published_at)
                     VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                    params![manga_id, source, ch_id, num, ch_title, ch_url, lang, group, pub_at],
                )?;
            }

            conn.execute(
                "INSERT INTO manga_source_links (manga_id, source, external_id, title, source_url, is_primary, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, 1, CURRENT_TIMESTAMP)
                 ON CONFLICT(manga_id, source) DO UPDATE SET
                   external_id=excluded.external_id,
                   title=excluded.title,
                   source_url=excluded.source_url,
                   updated_at=CURRENT_TIMESTAMP",
                params![manga_id, source, external_id, title, source_url],
            )?;

            Ok(manga_id)
        })
        .await;

    match res {
        Ok(manga_id) => (StatusCode::CREATED, Json(json!({ "saved": true, "mangaId": manga_id }))).into_response(),
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

fn manga_row_to_json(row: &rusqlite::Row<'_>) -> Result<Value, rusqlite::Error> {
    let mut obj = Map::new();
    let mut genre_names: Option<String> = None;
    for i in 0..row.as_ref().column_count() {
        let name = row.as_ref().column_name(i)?;
        let val = row.get_ref(i)?;
        let jv = match val {
            rusqlite::types::ValueRef::Null => Value::Null,
            rusqlite::types::ValueRef::Integer(n) => json!(n),
            rusqlite::types::ValueRef::Real(f) => json!(f),
            rusqlite::types::ValueRef::Text(b) => {
                let s = String::from_utf8_lossy(b).to_string();
                if name == "genre_names" {
                    genre_names = Some(s.clone());
                }
                Value::String(s)
            }
            rusqlite::types::ValueRef::Blob(_) => Value::Null,
        };
        if name != "genre_names" {
            obj.insert(name.to_string(), jv);
        }
    }
    let genres: Vec<Value> = genre_names
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| Value::String(s.to_string()))
        .collect();
    obj.insert("genres".to_string(), Value::Array(genres));
    Ok(Value::Object(obj))
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct LocalMangaQuery {
    q: Option<String>,
    status: Option<String>,
    format: Option<String>,
    source: Option<String>,
    sort: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
    with_total: Option<String>,
    read_status: Option<String>,
    favorite: Option<String>,
}

async fn list_local_manga(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<LocalMangaQuery>,
) -> Response {
    let limit = query.limit.filter(|&n| n > 0).map(|n| n.min(100)).unwrap_or(24);
    let offset = query.offset.filter(|&n| n >= 0).unwrap_or(0);
    let with_total = query.with_total.as_deref() == Some("true");
    let sort_sql = match query.sort.as_deref() {
        Some("title_asc") => "m.title COLLATE NOCASE ASC",
        Some("score_desc") => "m.score DESC, m.popularity DESC, m.id DESC",
        Some("year_desc") => "m.year DESC, m.popularity DESC, m.id DESC",
        Some("updated_desc") => "m.updated_at DESC, m.id DESC",
        _ => "m.popularity DESC, m.score DESC, m.id DESC",
    };

    let res = state
        .db
        .run(move |conn| {
            let mut clauses = vec!["COALESCE(m.is_adult, 0) = 0".to_string()];
            let mut fparams: Vec<SqlValue> = Vec::new();
            if let Some(q) = query.q.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                let pat = format!("%{q}%");
                clauses.push("(m.title LIKE ? OR m.title_romaji LIKE ? OR m.title_english LIKE ? OR m.title_japanese LIKE ?)".to_string());
                for _ in 0..4 {
                    fparams.push(SqlValue::Text(pat.clone()));
                }
            }
            if let Some(st) = query.status.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                clauses.push("m.status = ?".to_string());
                fparams.push(SqlValue::Text(st.to_string()));
            }
            if let Some(fmt) = query.format.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                clauses.push("m.format = ?".to_string());
                fparams.push(SqlValue::Text(fmt.to_string()));
            }
            if let Some(src) = query.source.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                clauses.push("(m.source = ? OR EXISTS (SELECT 1 FROM manga_source_links msl WHERE msl.manga_id = m.id AND msl.source = ?))".to_string());
                fparams.push(SqlValue::Text(src.to_string()));
                fparams.push(SqlValue::Text(src.to_string()));
            }
            if let Some(rs) = query.read_status.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                clauses.push("mul.read_status = ?".to_string());
                fparams.push(SqlValue::Text(rs.to_string()));
            }
            if query.favorite.as_deref() == Some("true") {
                clauses.push("mul.favorite = 1".to_string());
            }
            let where_sql = format!("WHERE {}", clauses.join(" AND "));
            let sql = format!(
                "SELECT m.*, mul.read_status, mul.favorite, mul.user_score, mul.chapters_read, mul.volumes_read, mul.notes,
                        GROUP_CONCAT(DISTINCT g.name) as genre_names,
                        (SELECT COUNT(*) FROM manga_source_links msl WHERE msl.manga_id = m.id) as linked_sources_count
                 FROM manga m
                 LEFT JOIN manga_user_list mul ON mul.manga_id = m.id
                 LEFT JOIN manga_genres mg ON mg.manga_id = m.id
                 LEFT JOIN genres g ON g.id = mg.genre_id
                 {where_sql}
                 GROUP BY m.id
                 ORDER BY {sort_sql}
                 LIMIT ? OFFSET ?"
            );
            let mut lparams = fparams.clone();
            lparams.push(SqlValue::Integer(limit));
            lparams.push(SqlValue::Integer(offset));
            let mut stmt = conn.prepare(&sql)?;
            let rows: Vec<Value> = stmt
                .query_map(params_from_iter(lparams), manga_row_to_json)?
                .collect::<Result<Vec<_>, _>>()?;

            if !with_total {
                return Ok(Value::Array(rows));
            }
            let total_sql = format!("SELECT COUNT(*) FROM manga m LEFT JOIN manga_user_list mul ON mul.manga_id = m.id {where_sql}");
            let total: i64 = conn.query_row(&total_sql, params_from_iter(fparams), |r| r.get(0))?;
            Ok(json!({ "rows": rows, "total": total, "limit": limit, "offset": offset }))
        })
        .await;

    match res {
        Ok(mut payload) => {
            let host = request_host(&headers);
            if let Some(arr) = payload.as_array_mut() {
                for item in arr {
                    rewrite_value_cover(&state, host, item, "mangadex", "cover_image");
                }
            } else if let Some(arr) = payload.get_mut("rows").and_then(Value::as_array_mut) {
                for item in arr {
                    rewrite_value_cover(&state, host, item, "mangadex", "cover_image");
                }
            }
            (StatusCode::OK, Json(payload)).into_response()
        }
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

async fn manga_sources(State(state): State<AppState>) -> Response {
    let configured = state
        .db
        .run(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, name, base_url, language, type, enabled, risk_level, rate_limit, last_sync
                 FROM manga_sources ORDER BY enabled DESC, name COLLATE NOCASE ASC",
            )?;
            let rows: Vec<Value> = stmt
                .query_map([], crate::routes::common::row_to_json)?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .await;

    match configured {
        Ok(rows) => (
            StatusCode::OK,
            Json(json!({
                "policy": "MangaDex, ZonaTMO y ShadeManga cuentan con adaptadores operativos y aislados por proveedor.",
                "providers": get_manga_provider_descriptors(),
                "configured": rows,
                "candidates": manga_source_candidates_json()
            })),
        )
            .into_response(),
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

async fn get_local_manga(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(raw_id): Path<String>,
) -> Response {
    let Some(id) = parse_positive_id(&raw_id) else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Identificador invalido." }))).into_response();
    };
    let res = state
        .db
        .run(move |conn| {
            let manga = conn
                .query_row(
                    "SELECT m.*, mul.read_status, mul.favorite, mul.user_score, mul.chapters_read, mul.volumes_read, mul.notes,
                            GROUP_CONCAT(DISTINCT g.name) as genre_names
                     FROM manga m
                     LEFT JOIN manga_user_list mul ON mul.manga_id = m.id
                     LEFT JOIN manga_genres mg ON mg.manga_id = m.id
                     LEFT JOIN genres g ON g.id = mg.genre_id
                     WHERE m.id = ?1 GROUP BY m.id",
                    params![id],
                    manga_row_to_json,
                )
                .optional()?;
            match manga {
                Some(mut m) => {
                    let linked = load_linked_sources_sync(conn, id)?;
                    if let Some(obj) = m.as_object_mut() {
                        obj.insert("linkedSources".to_string(), Value::Array(linked));
                    }
                    Ok(Some(m))
                }
                None => Ok(None),
            }
        })
        .await;

    match res {
        Ok(Some(manga)) => {
            let entity_key = match (
                manga.get("source").and_then(Value::as_str),
                manga.get("external_id").filter(|v| !v.is_null()),
            ) {
                (Some(src), Some(ext)) => {
                    let ext_str = ext.as_str().map(str::to_string).unwrap_or_else(|| ext.to_string());
                    format!("manga:{src}:{ext_str}")
                }
                _ => format!("manga:local:{id}"),
            };
            let mut decorated = with_spanish_synopsis(&state, manga, &entity_key).await;
            rewrite_value_cover(&state, request_host(&headers), &mut decorated, "mangadex", "cover_image");
            (StatusCode::OK, Json(decorated)).into_response()
        }
        Ok(None) => (StatusCode::NOT_FOUND, Json(json!({ "error": "Manga no encontrado." }))).into_response(),
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

async fn update_manga_user_list(
    State(state): State<AppState>,
    Path(raw_id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let Some(id) = parse_positive_id(&raw_id) else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Identificador invalido." }))).into_response();
    };
    let read_status = body.get("read_status").and_then(Value::as_str).map(str::to_string);
    if let Some(ref rs) = read_status {
        if !MANGA_READ_STATUSES.contains(&rs.as_str()) {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "error": format!("Estado de lectura invalido. Usa uno de: {}.", MANGA_READ_STATUSES.join(", "))
                })),
            )
                .into_response();
        }
    }
    let favorite = body.get("favorite").and_then(|v| v.as_bool().or_else(|| v.as_i64().map(|n| n != 0)));
    if read_status.is_none() && favorite.is_none() {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "No se recibió ningún campo para actualizar." }))).into_response();
    }

    let res = state
        .db
        .run(move |conn| {
            let mut sets = Vec::new();
            let mut params: Vec<SqlValue> = Vec::new();
            if let Some(rs) = read_status {
                sets.push("read_status = ?");
                params.push(SqlValue::Text(rs));
            }
            if let Some(fav) = favorite {
                sets.push("favorite = ?");
                params.push(SqlValue::Integer(if fav { 1 } else { 0 }));
            }
            sets.push("updated_at = CURRENT_TIMESTAMP");
            params.push(SqlValue::Integer(id));
            let sql = format!("UPDATE manga_user_list SET {} WHERE manga_id = ?", sets.join(", "));
            let changed = conn.execute(&sql, params_from_iter(params))?;
            Ok(changed)
        })
        .await;

    match res {
        Ok(0) => (StatusCode::NOT_FOUND, Json(json!({ "error": "Esta serie no está en tu biblioteca local." }))).into_response(),
        Ok(_) => (StatusCode::OK, Json(json!({ "message": "Biblioteca local actualizada." }))).into_response(),
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

fn provider_label_for(source: &str) -> String {
    get_manga_provider(Some(source))
        .map(|p| p.label)
        .unwrap_or_else(|| source.to_string())
}

fn load_linked_sources_sync(conn: &rusqlite::Connection, manga_id: i64) -> Result<Vec<Value>, crate::db::DbError> {
    let mut stmt = conn.prepare(
        "SELECT source, external_id, title, source_url, is_primary
         FROM manga_source_links
         WHERE manga_id = ?1
         ORDER BY is_primary DESC, source ASC",
    )?;
    let mut links: Vec<(String, String, String, Option<String>, bool)> = stmt
        .query_map(params![manga_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, i64>(4)? != 0,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;

    if links.is_empty() {
        let base: Option<(Option<String>, Option<String>, String, Option<String>)> = conn
            .query_row(
                "SELECT source, CAST(external_id AS TEXT), title, official_url FROM manga WHERE id = ?1",
                params![manga_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        if let Some((Some(src), Some(ext), title, url)) = base {
            links.push((src, ext, title, url, true));
        }
    }

    let mut out = Vec::new();
    for (src, ext, title, url, is_primary) in links {
        let ch_count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM manga_chapters WHERE manga_id = ?1 AND source = ?2",
            params![manga_id, src],
            |r| r.get(0),
        )?;
        out.push(json!({
            "source": src,
            "label": provider_label_for(&src),
            "externalId": ext,
            "title": title,
            "sourceUrl": url,
            "isPrimary": is_primary,
            "chapterCount": ch_count
        }));
    }
    Ok(out)
}

async fn get_local_manga_chapters(
    State(state): State<AppState>,
    Path(raw_id): Path<String>,
) -> Response {
    let Some(id) = parse_positive_id(&raw_id) else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Identificador invalido." }))).into_response();
    };
    let res = state
        .db
        .run(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT id, source, source_chapter_id, chapter_number, title, url, language, scanlator, published_at
                 FROM manga_chapters WHERE manga_id = ?1
                 ORDER BY chapter_number IS NULL ASC, chapter_number ASC, language ASC, id ASC",
            )?;
            let chapters: Vec<Value> = stmt
                .query_map(params![id], |r| {
                    let row_id: i64 = r.get(0)?;
                    let source: String = r.get(1)?;
                    let src_id: Option<String> = r.get(2)?;
                    let num: Option<f64> = r.get(3)?;
                    let title: Option<String> = r.get(4)?;
                    let url: Option<String> = r.get(5)?;
                    let lang: Option<String> = r.get(6)?;
                    let scanlator: Option<String> = r.get(7)?;
                    let published_at: Option<String> = r.get(8)?;
                    Ok(json!({
                        "id": src_id.unwrap_or_else(|| row_id.to_string()),
                        "source": source,
                        "number": num,
                        "title": title,
                        "language": if lang.as_deref() == Some("en") { "en" } else { "es" },
                        "group": scanlator,
                        "publishedAt": published_at,
                        "sourceUrl": url.unwrap_or_default()
                    }))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            let linked = load_linked_sources_sync(conn, id)?;
            Ok((chapters, linked))
        })
        .await;

    match res {
        Ok((chapters, linked)) => (
            StatusCode::OK,
            Json(json!({ "chapters": chapters, "linkedSources": linked })),
        )
            .into_response(),
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

fn title_similarity(a: &str, b: &str) -> f64 {
    let norm = |s: &str| -> String {
        s.to_lowercase()
            .chars()
            .map(|c| if c.is_alphanumeric() { c } else { ' ' })
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let na = norm(a);
    let nb = norm(b);
    if na.is_empty() || nb.is_empty() {
        return 0.0;
    }
    if na == nb {
        return 1.0;
    }
    let ta: std::collections::HashSet<&str> = na.split_whitespace().collect();
    let tb: std::collections::HashSet<&str> = nb.split_whitespace().collect();
    let inter = ta.intersection(&tb).count() as f64;
    let union = ta.union(&tb).count() as f64;
    let jaccard = if union > 0.0 { inter / union } else { 0.0 };
    let substr = if na.contains(&nb) || nb.contains(&na) { 0.85 } else { 0.0 };
    jaccard.max(substr)
}

async fn get_similar_sources(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(raw_id): Path<String>,
) -> Response {
    let Some(id) = parse_positive_id(&raw_id) else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Identificador invalido." }))).into_response();
    };
    let info = state
        .db
        .run(move |conn| {
            let base: Option<(String, Option<String>, Option<String>)> = conn
                .query_row(
                    "SELECT title, title_romaji, title_english FROM manga WHERE id = ?1",
                    params![id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            let linked = load_linked_sources_sync(conn, id)?;
            Ok((base, linked))
        })
        .await;

    let ((title, romaji, english), linked) = match info {
        Ok((Some(b), l)) => (b, l),
        Ok((None, _)) => return (StatusCode::NOT_FOUND, Json(json!({ "error": "Manga no encontrado." }))).into_response(),
        Err(err) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": err.to_string() }))).into_response(),
    };

    let linked_ids: std::collections::HashSet<String> = linked
        .iter()
        .filter_map(|v| v.get("source").and_then(Value::as_str).map(str::to_string))
        .collect();
    let aliases: Vec<String> = [Some(title.as_str()), romaji.as_deref(), english.as_deref()]
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|s| s.chars().count() >= 2)
        .map(str::to_string)
        .collect();
    let query_term = aliases.first().cloned().unwrap_or(title);

    let mut matches: Vec<Value> = Vec::new();
    for prov in get_manga_provider_descriptors() {
        if !prov.enabled || linked_ids.contains(&prov.id) {
            continue;
        }
        let items = match prov.id.as_str() {
            "mangadex" => {
                let filters = MangaSearchFilters::default();
                mangadex::search(&state.http_client, &state.manga_providers.mangadex_gate, &query_term, 6, &filters).await
            }
            "zonatmo" => zonatmo::search(&state.http_client, &state.manga_providers.zonatmo, &query_term, 6, 0).await,
            "shademanga" => shademanga::search(&state.http_client, &state.manga_providers.shademanga_gate, &query_term, 6).await,
            _ => continue,
        };
        if let Ok(list) = items {
            let mut scored: Vec<(f64, _)> = list
                .into_iter()
                .map(|item| {
                    let best = aliases
                        .iter()
                        .map(|al| {
                            let s1 = title_similarity(al, &item.title);
                            let s2 = item.title_english.as_deref().map(|e| title_similarity(al, e)).unwrap_or(0.0);
                            let s3 = item.title_romaji.as_deref().map(|r| title_similarity(al, r)).unwrap_or(0.0);
                            s1.max(s2).max(s3)
                        })
                        .fold(0.0f64, f64::max);
                    (best, item)
                })
                .filter(|(score, _)| *score >= 0.35)
                .collect();
            scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
            let host = request_host(&headers);
            for (score, item) in scored.into_iter().take(3) {
                let proxied_cover = item
                    .cover_url
                    .as_deref()
                    .and_then(|u| proxy_cover_url(&state, host, &prov.id, u))
                    .or(item.cover_url);
                matches.push(json!({
                    "source": prov.id,
                    "providerLabel": prov.label,
                    "externalId": item.id,
                    "title": item.title,
                    "coverUrl": proxied_cover,
                    "year": item.year,
                    "sourceUrl": item.source_url,
                    "similarity": (score * 100.0).round() as i64
                }));
            }
        }
    }
    matches.sort_by(|a, b| {
        b.get("similarity").and_then(Value::as_i64).unwrap_or(0)
            .cmp(&a.get("similarity").and_then(Value::as_i64).unwrap_or(0))
    });
    (StatusCode::OK, Json(json!({ "matches": matches, "linkedSources": linked }))).into_response()
}

async fn fetch_provider_chapters(state: &AppState, source: &str, external_id: &str) -> Result<Vec<crate::manga::MangaChapter>, String> {
    match source {
        "mangadex" => {
            let langs = vec!["es".to_string(), "en".to_string()];
            mangadex::get_chapters(&state.http_client, &state.manga_providers.mangadex_gate, external_id, &langs).await
        }
        "zonatmo" => zonatmo::get_chapters(&state.http_client, &state.manga_providers.zonatmo, external_id).await,
        "shademanga" => shademanga::get_chapters(&state.http_client, &state.manga_providers.shademanga_gate, external_id).await,
        _ => Err("Proveedor no soportado.".to_string()),
    }
}

async fn link_source(
    State(state): State<AppState>,
    Path(raw_id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let Some(id) = parse_positive_id(&raw_id) else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Identificador invalido." }))).into_response();
    };
    let source = bounded_text(body.get("source"), 32);
    let external_id = body.get("externalId").and_then(Value::as_str).map(str::to_string);
    let title = bounded_text(body.get("title"), 240);
    let source_url = bounded_text(body.get("sourceUrl"), 4096);
    let make_primary = body.get("makePrimary").and_then(Value::as_bool).unwrap_or(false);

    let (Some(source), Some(external_id), Some(title)) = (source, external_id, title) else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Datos de fuente incompletos." }))).into_response();
    };
    if !is_valid_manga_id(&source, &external_id) {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Identificador de fuente inválido." }))).into_response();
    }

    let fetched = match fetch_provider_chapters(&state, &source, &external_id).await {
        Ok(list) => list,
        Err(err) => {
            return (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "error": format!("No se pudieron obtener capítulos de {source}: {err}") })),
            )
                .into_response();
        }
    };
    let added_count = fetched.len();
    let src_clone = source.clone();
    let ext_clone = external_id.clone();

    let res = state
        .db
        .with_transaction(move |conn| {
            let exists: Option<(Option<String>, Option<String>, String, Option<String>)> = conn
                .query_row(
                    "SELECT source, CAST(external_id AS TEXT), title, official_url FROM manga WHERE id = ?1",
                    params![id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?;
            let Some((orig_src, orig_ext, orig_title, orig_url)) = exists else {
                return Err(crate::db::DbError("NOT_FOUND".to_string()));
            };

            // Backfill legacy primary source link if absent
            if let (Some(os), Some(oe)) = (orig_src, orig_ext) {
                conn.execute(
                    "INSERT OR IGNORE INTO manga_source_links (manga_id, source, external_id, title, source_url, is_primary)
                     VALUES (?1, ?2, ?3, ?4, ?5, 1)",
                    params![id, os, oe, orig_title, orig_url],
                )?;
            }

            if make_primary {
                conn.execute("UPDATE manga_source_links SET is_primary = 0 WHERE manga_id = ?1", params![id])?;
                conn.execute(
                    "UPDATE manga SET source = ?1, external_id = ?2, official_url = ?3, updated_at = CURRENT_TIMESTAMP WHERE id = ?4",
                    params![src_clone, ext_clone, source_url, id],
                )?;
            }
            conn.execute(
                "INSERT INTO manga_source_links (manga_id, source, external_id, title, source_url, is_primary, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, CURRENT_TIMESTAMP)
                 ON CONFLICT(manga_id, source) DO UPDATE SET
                   external_id=excluded.external_id,
                   title=excluded.title,
                   source_url=excluded.source_url,
                   is_primary=CASE WHEN ?6 = 1 THEN 1 ELSE manga_source_links.is_primary END,
                   updated_at=CURRENT_TIMESTAMP",
                params![id, src_clone, ext_clone, title, source_url, if make_primary { 1 } else { 0 }],
            )?;

            conn.execute("DELETE FROM manga_chapters WHERE manga_id = ?1 AND source = ?2", params![id, src_clone])?;
            for ch in fetched.iter().take(10_000) {
                conn.execute(
                    "INSERT OR IGNORE INTO manga_chapters (manga_id, source, source_chapter_id, chapter_number, title, url, language, scanlator, published_at)
                     VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                    params![id, src_clone, ch.id, ch.number, ch.title, ch.source_url, ch.language, ch.group, ch.published_at],
                )?;
            }
            let total_ch: i64 = conn.query_row("SELECT COUNT(*) FROM manga_chapters WHERE manga_id = ?1", params![id], |r| r.get(0))?;
            conn.execute("UPDATE manga SET chapters = ?1, updated_at = CURRENT_TIMESTAMP WHERE id = ?2", params![total_ch, id])?;
            let linked = load_linked_sources_sync(conn, id)?;
            Ok(linked)
        })
        .await;

    match res {
        Ok(linked) => (
            StatusCode::OK,
            Json(json!({ "linked": true, "source": source, "addedChapters": added_count, "linkedSources": linked })),
        )
            .into_response(),
        Err(e) if e.0 == "NOT_FOUND" => (StatusCode::NOT_FOUND, Json(json!({ "error": "Manga no encontrado." }))).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

async fn set_primary_source(
    State(state): State<AppState>,
    Path(raw_id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let Some(id) = parse_positive_id(&raw_id) else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Identificador invalido." }))).into_response();
    };
    let Some(source) = bounded_text(body.get("source"), 32) else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Fuente requerida." }))).into_response();
    };

    let res = state
        .db
        .with_transaction(move |conn| {
            let link: Option<(String, Option<String>)> = conn
                .query_row(
                    "SELECT external_id, source_url FROM manga_source_links WHERE manga_id = ?1 AND source = ?2",
                    params![id, source],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let Some((ext_id, src_url)) = link else {
                return Err(crate::db::DbError("NOT_FOUND".to_string()));
            };
            conn.execute("UPDATE manga_source_links SET is_primary = 0 WHERE manga_id = ?1", params![id])?;
            conn.execute(
                "UPDATE manga_source_links SET is_primary = 1, updated_at = CURRENT_TIMESTAMP WHERE manga_id = ?1 AND source = ?2",
                params![id, source],
            )?;
            conn.execute(
                "UPDATE manga SET source = ?1, external_id = ?2, official_url = ?3, updated_at = CURRENT_TIMESTAMP WHERE id = ?4",
                params![source, ext_id, src_url, id],
            )?;
            load_linked_sources_sync(conn, id)
        })
        .await;

    match res {
        Ok(linked) => (StatusCode::OK, Json(json!({ "updated": true, "linkedSources": linked }))).into_response(),
        Err(e) if e.0 == "NOT_FOUND" => (StatusCode::NOT_FOUND, Json(json!({ "error": "Fuente no vinculada a esta obra." }))).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

async fn unlink_source(
    State(state): State<AppState>,
    Path((raw_id, source)): Path<(String, String)>,
) -> Response {
    let Some(id) = parse_positive_id(&raw_id) else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Identificador invalido." }))).into_response();
    };
    let res = state
        .db
        .with_transaction(move |conn| {
            let count: i64 = conn.query_row(
                "SELECT COUNT(*) FROM manga_source_links WHERE manga_id = ?1",
                params![id],
                |r| r.get(0),
            )?;
            if count <= 1 {
                return Err(crate::db::DbError("CANNOT_REMOVE_LAST".to_string()));
            }
            conn.execute(
                "DELETE FROM manga_source_links WHERE manga_id = ?1 AND source = ?2",
                params![id, source],
            )?;
            conn.execute(
                "DELETE FROM manga_chapters WHERE manga_id = ?1 AND source = ?2",
                params![id, source],
            )?;
            let has_primary: i64 = conn.query_row(
                "SELECT COUNT(*) FROM manga_source_links WHERE manga_id = ?1 AND is_primary = 1",
                params![id],
                |r| r.get(0),
            )?;
            if has_primary == 0 {
                if let Some((next_src, next_ext, next_url)) = conn
                    .query_row(
                        "SELECT source, external_id, source_url FROM manga_source_links WHERE manga_id = ?1 LIMIT 1",
                        params![id],
                        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?)),
                    )
                    .optional()?
                {
                    conn.execute(
                        "UPDATE manga_source_links SET is_primary = 1 WHERE manga_id = ?1 AND source = ?2",
                        params![id, next_src],
                    )?;
                    conn.execute(
                        "UPDATE manga SET source = ?1, external_id = ?2, official_url = ?3 WHERE id = ?4",
                        params![next_src, next_ext, next_url, id],
                    )?;
                }
            }
            let total_ch: i64 = conn.query_row("SELECT COUNT(*) FROM manga_chapters WHERE manga_id = ?1", params![id], |r| r.get(0))?;
            conn.execute("UPDATE manga SET chapters = ?1, updated_at = CURRENT_TIMESTAMP WHERE id = ?2", params![total_ch, id])?;
            load_linked_sources_sync(conn, id)
        })
        .await;

    match res {
        Ok(linked) => (StatusCode::OK, Json(json!({ "unlinked": true, "linkedSources": linked }))).into_response(),
        Err(e) if e.0 == "CANNOT_REMOVE_LAST" => (StatusCode::BAD_REQUEST, Json(json!({ "error": "No puedes desvincular la única fuente de la obra." }))).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

async fn sync_manga_chapters(
    State(state): State<AppState>,
    Path(raw_id): Path<String>,
) -> Response {
    let Some(id) = parse_positive_id(&raw_id) else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Identificador invalido." }))).into_response();
    };
    let links = state
        .db
        .run(move |conn| load_linked_sources_sync(conn, id))
        .await;
    let Ok(linked_list) = links else {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": "No se pudieron leer fuentes vinculadas." }))).into_response();
    };
    let mut synced = Vec::new();
    for item in linked_list {
        let (Some(src), Some(ext)) = (
            item.get("source").and_then(Value::as_str),
            item.get("externalId").and_then(Value::as_str),
        ) else {
            continue;
        };
        if let Ok(chapters) = fetch_provider_chapters(&state, src, ext).await {
            let src_s = src.to_string();
            let count = chapters.len();
            let _ = state
                .db
                .with_transaction(move |conn| {
                    conn.execute("DELETE FROM manga_chapters WHERE manga_id = ?1 AND source = ?2", params![id, src_s])?;
                    for ch in chapters.iter().take(10_000) {
                        conn.execute(
                            "INSERT OR IGNORE INTO manga_chapters (manga_id, source, source_chapter_id, chapter_number, title, url, language, scanlator, published_at)
                             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                            params![id, src_s, ch.id, ch.number, ch.title, ch.source_url, ch.language, ch.group, ch.published_at],
                        )?;
                    }
                    let total_ch: i64 = conn.query_row("SELECT COUNT(*) FROM manga_chapters WHERE manga_id = ?1", params![id], |r| r.get(0))?;
                    conn.execute("UPDATE manga SET chapters = ?1, updated_at = CURRENT_TIMESTAMP WHERE id = ?2", params![total_ch, id])?;
                    Ok(())
                })
                .await;
            synced.push(json!({ "source": src, "chapters": count }));
        }
    }
    let updated = state.db.run(move |conn| load_linked_sources_sync(conn, id)).await.unwrap_or_default();
    (StatusCode::OK, Json(json!({ "synced": synced, "linkedSources": updated }))).into_response()
}
