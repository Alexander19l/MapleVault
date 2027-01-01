use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};

use crate::episodes::external_providers::{
    get_cached_episodes, get_episode_servers, get_external_provider_descriptors,
    get_provider_descriptor, has_external_episode_servers, resolve_binding,
};
use crate::episodes::playback::{decorate_playback_servers, prioritize_servers};
use crate::routes::common::parse_positive_id;
use crate::scraping::anilist::get_anilist_anime_by_id;
use crate::scraping::identity::{validate_anime_av1_identity, LocalAnimeIdentity, ProviderMediaIdentity};
use crate::scraping::providers::{
    get_animeav1_embeds, get_animeav1_media, get_animeav1_slug, get_animeflv_episodes,
    get_animeflv_servers, get_animeflv_slug, get_jkanime_episodes, get_jkanime_servers,
    get_jkanime_slug, get_tioanime_episodes, get_tioanime_servers, get_tioanime_slug,
    AnimeAV1MediaData,
};
use crate::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/anime/:id/episodes", get(animeav1_episodes))
        .route("/anime/:id/episodes/:number", get(animeav1_episode_servers))
        .route("/anime/:id/watched-episodes", get(watched_episodes))
        .route("/anime/:id/episodes/:number/watch", post(toggle_watched))
        .route("/tioanime/:id/episodes", get(tioanime_episodes))
        .route("/tioanime/:id/episodes/:number/servers", get(tioanime_servers))
        .route("/jkanime/:id/episodes", get(jkanime_episodes))
        .route("/jkanime/:id/episodes/:number/servers", get(jkanime_servers))
        .route("/animeflv/:id/episodes", get(animeflv_episodes))
        .route("/animeflv/:id/episodes/:number/servers", get(animeflv_servers))
        .route("/episode-sources", get(list_episode_sources))
        .route("/episode-sources/:providerId/anime/:id/episodes", get(external_episodes))
        .route("/episode-sources/:providerId/anime/:id/episodes/:number/servers", get(external_servers))
}

#[derive(Debug, Clone)]
struct AnimeSlugRow {
    id: i64,
    external_id: Option<i64>,
    mal_id: Option<i64>,
    source: Option<String>,
    title: String,
    title_romaji: Option<String>,
    title_english: Option<String>,
    year: Option<i64>,
    anime_type: Option<String>,
    slug: Option<String>,
}

async fn get_anime_for_slug(state: &AppState, anime_id: i64, col: &'static str) -> Option<AnimeSlugRow> {
    if !matches!(col, "animeav1_slug" | "tioanime_slug" | "jkanime_slug" | "animeflv_slug") {
        return None;
    }
    state
        .db
        .run(move |conn| {
            let sql = format!(
                "SELECT id, external_id, mal_id, source, title, title_romaji, title_english, year, type, {col}
                 FROM anime WHERE id = ?1"
            );
            conn.query_row(&sql, params![anime_id], |r| {
                Ok(AnimeSlugRow {
                    id: r.get(0)?,
                    external_id: r.get(1)?,
                    mal_id: r.get(2)?,
                    source: r.get(3)?,
                    title: r.get(4)?,
                    title_romaji: r.get(5)?,
                    title_english: r.get(6)?,
                    year: r.get(7)?,
                    anime_type: r.get(8)?,
                    slug: r.get(9)?,
                })
            })
            .optional()
            .map_err(Into::into)
        })
        .await
        .ok()
        .flatten()
}

async fn save_slug(state: &AppState, anime_id: i64, col: &'static str, slug: Option<String>) {
    if !matches!(col, "animeav1_slug" | "tioanime_slug" | "jkanime_slug" | "animeflv_slug") {
        return;
    }
    let _ = state
        .db
        .run(move |conn| {
            let sql = format!("UPDATE anime SET {col} = ?1 WHERE id = ?2");
            conn.execute(&sql, params![slug, anime_id])?;
            Ok(())
        })
        .await;
}

async fn hydrate_mal_id(state: &AppState, anime: &mut AnimeSlugRow) {
    if anime.mal_id.filter(|&m| m > 0).is_some() {
        return;
    }
    if anime.source.as_deref().map(|s| s.to_lowercase()).as_deref() != Some("anilist") {
        return;
    }
    let Some(ext_id) = anime.external_id.filter(|&e| e > 0) else {
        return;
    };
    if let Some(refreshed) = get_anilist_anime_by_id(&state.http_client, ext_id).await {
        if let Some(mal_id) = refreshed.get("mal_id").and_then(Value::as_i64).filter(|&m| m > 0) {
            anime.mal_id = Some(mal_id);
            let aid = anime.id;
            let _ = state
                .db
                .run(move |conn| {
                    conn.execute("UPDATE anime SET mal_id = ?1 WHERE id = ?2", params![mal_id, aid])?;
                    Ok(())
                })
                .await;
        }
    }
}

async fn is_verified_animeav1(state: &AppState, anime: &mut AnimeSlugRow, media: &AnimeAV1MediaData) -> bool {
    hydrate_mal_id(state, anime).await;
    let local = LocalAnimeIdentity {
        external_id: anime.external_id,
        source: anime.source.clone(),
        mal_id: anime.mal_id,
        title: Some(anime.title.clone()),
        title_romaji: anime.title_romaji.clone(),
        title_english: anime.title_english.clone(),
        year: anime.year,
        anime_type: anime.anime_type.clone(),
    };
    let prov = ProviderMediaIdentity {
        title: media.title.clone(),
        alt_titles: media.alt_titles.clone(),
        mal_id: media.mal_id,
        start_date: media.start_date.clone(),
        category_name: media.category.as_ref().map(|c| c.name.clone()),
        category_slug: media.category.as_ref().map(|c| c.slug.clone()),
    };
    validate_anime_av1_identity(&local, &prov).matches
}

async fn animeav1_episodes(State(state): State<AppState>, Path(raw_id): Path<String>) -> Response {
    let Some(id) = parse_positive_id(&raw_id) else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "ID invalido." }))).into_response();
    };
    let cache_key = format!("ep:animeav1:{id}");
    if let Some(cached) = state.get_cached(&cache_key) {
        return (StatusCode::OK, Json(cached)).into_response();
    }
    let Some(mut anime) = get_anime_for_slug(&state, id, "animeav1_slug").await else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "Anime no encontrado" }))).into_response();
    };

    let mut slug = anime.slug.clone();
    let mut media: Option<AnimeAV1MediaData> = None;
    let mut rejected: Vec<String> = Vec::new();

    if let Some(ref existing_slug) = slug {
        if let Ok(m) = get_animeav1_media(&state.http_client, existing_slug).await {
            if is_verified_animeav1(&state, &mut anime, &m).await {
                media = Some(m);
            }
        }
        if media.is_none() {
            rejected.push(existing_slug.clone());
            save_slug(&state, id, "animeav1_slug", None).await;
            slug = None;
        }
    }

    if slug.is_none() {
        for _ in 0..5 {
            let Some(cand) = get_animeav1_slug(
                &state.db,
                &state.http_client,
                &anime.title,
                anime.title_romaji.as_deref(),
                anime.title_english.as_deref(),
                &rejected,
            )
            .await
            else {
                break;
            };
            if rejected.contains(&cand) {
                break;
            }
            match get_animeav1_media(&state.http_client, &cand).await {
                Ok(cm) if is_verified_animeav1(&state, &mut anime, &cm).await => {
                    save_slug(&state, id, "animeav1_slug", Some(cand.clone())).await;
                    slug = Some(cand);
                    media = Some(cm);
                    break;
                }
                _ => rejected.push(cand),
            }
        }
    }

    match (slug, media) {
        (Some(s), Some(m)) => {
            let payload = json!({
                "slug": s,
                "episodes": m.episodes,
                "availability": if m.episodes.is_empty() { "not_published" } else { "available" },
                "sourceTitle": m.title,
                "extractionSource": m.extraction_source
            });
            state.set_cached(&cache_key, payload.clone(), std::time::Duration::from_secs(300));
            (StatusCode::OK, Json(payload)).into_response()
        }
        _ => (
            StatusCode::NOT_FOUND,
            Json(json!({
                "error": "No se encontro una coincidencia verificada para este anime en AnimeAV1",
                "code": "ANIMEAV1_IDENTITY_NOT_VERIFIED"
            })),
        )
            .into_response(),
    }
}

async fn animeav1_episode_servers(
    State(state): State<AppState>,
    Path((raw_id, raw_num)): Path<(String, String)>,
) -> Response {
    let (Some(id), Ok(number)) = (parse_positive_id(&raw_id), raw_num.parse::<i64>()) else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Parametros invalidos." }))).into_response();
    };
    let embeds_cache_key = format!("ep:embeds:animeav1:{id}:{number}");
    if let Some(cached) = state.get_cached(&embeds_cache_key) {
        return (StatusCode::OK, Json(cached)).into_response();
    }
    let Some(mut anime) = get_anime_for_slug(&state, id, "animeav1_slug").await else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "Anime no encontrado" }))).into_response();
    };
    let Some(slug) = anime.slug.clone() else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "Anime no tiene un slug de AnimeAV1 asociado" }))).into_response();
    };

    // Fast path: if episode list for this verified slug is already cached, skip redundant media + AniList hydration round-trip.
    let ep_cache_key = format!("ep:animeav1:{id}");
    let cached_has_ep = state.get_cached(&ep_cache_key).and_then(|cached| {
        let same_slug = cached.get("slug").and_then(Value::as_str) == Some(slug.as_str());
        if !same_slug {
            return None;
        }
        cached
            .get("episodes")
            .and_then(Value::as_array)
            .map(|eps| eps.iter().any(|e| e.get("number").and_then(Value::as_i64) == Some(number)))
    });

    match cached_has_ep {
        Some(true) => {}
        Some(false) => {
            return (StatusCode::NOT_FOUND, Json(json!({ "error": "El capitulo solicitado no esta publicado para esta serie" }))).into_response();
        }
        None => {
            let media = match get_animeav1_media(&state.http_client, &slug).await {
                Ok(m) => m,
                Err(err) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": err }))).into_response(),
            };
            if !is_verified_animeav1(&state, &mut anime, &media).await {
                save_slug(&state, id, "animeav1_slug", None).await;
                return (
                    StatusCode::NOT_FOUND,
                    Json(json!({
                        "error": "La fuente guardada no corresponde a esta serie o temporada",
                        "code": "ANIMEAV1_IDENTITY_NOT_VERIFIED"
                    })),
                )
                    .into_response();
            }
            if !media.episodes.iter().any(|e| e.number == number) {
                return (StatusCode::NOT_FOUND, Json(json!({ "error": "El capitulo solicitado no esta publicado para esta serie" }))).into_response();
            }
        }
    }

    match get_animeav1_embeds(&state.http_client, &slug, number).await {
        Ok(embeds) => {
            let ep_url = format!("https://animeav1.com/media/{slug}/{number}");
            let decorated = decorate_playback_servers(&embeds, "animeav1", "es", &ep_url, false, true);
            let prioritized = prioritize_servers(&decorated);
            state.set_cached(&embeds_cache_key, prioritized.clone(), std::time::Duration::from_secs(300));
            (StatusCode::OK, Json(prioritized)).into_response()
        }
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": err }))).into_response(),
    }
}

async fn watched_episodes(State(state): State<AppState>, Path(raw_id): Path<String>) -> Response {
    let Some(id) = parse_positive_id(&raw_id) else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "ID invalido." }))).into_response();
    };
    match state
        .db
        .run(move |conn| {
            let mut stmt = conn.prepare("SELECT episode_number FROM watched_episodes WHERE anime_id = ?1")?;
            let nums: Vec<i64> = stmt.query_map(params![id], |r| r.get(0))?.collect::<Result<Vec<_>, _>>()?;
            Ok(nums)
        })
        .await
    {
        Ok(nums) => (StatusCode::OK, Json(json!(nums))).into_response(),
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

async fn toggle_watched(
    State(state): State<AppState>,
    Path((raw_id, raw_num)): Path<(String, String)>,
    Json(body): Json<Value>,
) -> Response {
    let (Some(id), Ok(ep_num)) = (parse_positive_id(&raw_id), raw_num.parse::<i64>()) else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Parametros invalidos." }))).into_response();
    };
    let watched = body.get("watched").and_then(Value::as_bool).unwrap_or(false);
    match state
        .db
        .with_transaction(move |conn| {
            if watched {
                conn.execute(
                    "INSERT OR IGNORE INTO watched_episodes (anime_id, episode_number) VALUES (?1, ?2)",
                    params![id, ep_num],
                )?;
            } else {
                conn.execute(
                    "DELETE FROM watched_episodes WHERE anime_id = ?1 AND episode_number = ?2",
                    params![id, ep_num],
                )?;
            }
            let cnt: i64 = conn.query_row(
                "SELECT COUNT(*) FROM watched_episodes WHERE anime_id = ?1",
                params![id],
                |r| r.get(0),
            )?;
            conn.execute(
                "UPDATE user_list SET episodes_watched = ?1, updated_at = CURRENT_TIMESTAMP WHERE anime_id = ?2",
                params![cnt, id],
            )?;
            Ok(cnt)
        })
        .await
    {
        Ok(cnt) => (StatusCode::OK, Json(json!({ "success": true, "watched": watched, "watchedCount": cnt }))).into_response(),
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

async fn tioanime_episodes(State(state): State<AppState>, Path(raw_id): Path<String>) -> Response {
    provider_episodes_handler(state, raw_id, "tioanime_slug", "TioAnime", "tioanime").await
}
async fn jkanime_episodes(State(state): State<AppState>, Path(raw_id): Path<String>) -> Response {
    provider_episodes_handler(state, raw_id, "jkanime_slug", "JKAnime", "jkanime").await
}
async fn animeflv_episodes(State(state): State<AppState>, Path(raw_id): Path<String>) -> Response {
    provider_episodes_handler(state, raw_id, "animeflv_slug", "AnimeFLV", "animeflv").await
}

async fn provider_episodes_handler(
    state: AppState,
    raw_id: String,
    col: &'static str,
    label: &'static str,
    kind: &'static str,
) -> Response {
    let Some(id) = parse_positive_id(&raw_id) else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "ID invalido." }))).into_response();
    };
    let cache_key = format!("ep:{kind}:{id}");
    if let Some(cached) = state.get_cached(&cache_key) {
        return (StatusCode::OK, Json(cached)).into_response();
    }
    let Some(anime) = get_anime_for_slug(&state, id, col).await else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "Anime no encontrado" }))).into_response();
    };
    let mut slug = anime.slug.clone();
    if slug.is_none() {
        slug = match kind {
            "tioanime" => get_tioanime_slug(&state.http_client, &anime.title, anime.title_romaji.as_deref(), anime.title_english.as_deref()).await,
            "jkanime" => get_jkanime_slug(&state.http_client, &anime.title, anime.title_romaji.as_deref(), anime.title_english.as_deref()).await,
            "animeflv" => get_animeflv_slug(&state.http_client, &anime.title, anime.title_romaji.as_deref(), anime.title_english.as_deref()).await,
            _ => None,
        };
        if let Some(ref s) = slug {
            save_slug(&state, id, col, Some(s.clone())).await;
        }
    }
    let Some(s) = slug else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": format!("No se encontro este anime en {label}") }))).into_response();
    };
    let eps = match kind {
        "tioanime" => get_tioanime_episodes(&state.http_client, &s).await,
        "jkanime" => get_jkanime_episodes(&state.http_client, &s).await,
        "animeflv" => get_animeflv_episodes(&state.http_client, &s).await,
        _ => Ok(Vec::new()),
    };
    match eps {
        Ok(list) => {
            let payload = json!({ "slug": s, "episodes": list });
            state.set_cached(&cache_key, payload.clone(), std::time::Duration::from_secs(300));
            (StatusCode::OK, Json(payload)).into_response()
        }
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": err }))).into_response(),
    }
}

async fn tioanime_servers(State(state): State<AppState>, Path((id, num)): Path<(String, String)>) -> Response {
    provider_servers_handler(state, id, num, "tioanime_slug", "TioAnime", "tioanime").await
}
async fn jkanime_servers(State(state): State<AppState>, Path((id, num)): Path<(String, String)>) -> Response {
    provider_servers_handler(state, id, num, "jkanime_slug", "JKAnime", "jkanime").await
}
async fn animeflv_servers(State(state): State<AppState>, Path((id, num)): Path<(String, String)>) -> Response {
    provider_servers_handler(state, id, num, "animeflv_slug", "AnimeFLV", "animeflv").await
}

async fn provider_servers_handler(
    state: AppState,
    raw_id: String,
    raw_num: String,
    col: &'static str,
    label: &'static str,
    kind: &'static str,
) -> Response {
    let (Some(id), Ok(num)) = (parse_positive_id(&raw_id), raw_num.parse::<i64>()) else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Parametros invalidos." }))).into_response();
    };
    let embeds_cache_key = format!("ep:embeds:{kind}:{id}:{num}");
    if let Some(cached) = state.get_cached(&embeds_cache_key) {
        return (StatusCode::OK, Json(cached)).into_response();
    }
    let Some(anime) = get_anime_for_slug(&state, id, col).await else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": format!("No se encontro el slug de {label} para este anime.") }))).into_response();
    };
    let Some(slug) = anime.slug else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": format!("No se encontro el slug de {label} para este anime. Primero llama a GET /{kind}/:id/episodes.") }))).into_response();
    };
    let (ep_url, res) = match kind {
        "tioanime" => {
            let u = format!("https://tioanime.com/ver/{slug}-{num}");
            (u.clone(), get_tioanime_servers(&state.http_client, &u).await)
        }
        "jkanime" => {
            let u = format!("https://jkanime.net/{slug}/{num}/");
            (u.clone(), get_jkanime_servers(&state.http_client, &u).await)
        }
        "animeflv" => {
            let u = format!("https://www3.animeflv.net/ver/{slug}-{num}");
            (u.clone(), get_animeflv_servers(&state.http_client, &u).await)
        }
        _ => (String::new(), Ok(Vec::new())),
    };
    match res {
        Ok(servers) => {
            let val = Value::Array(servers);
            let decorated = decorate_playback_servers(&val, kind, "es", &ep_url, false, false);
            let prioritized = prioritize_servers(&decorated);
            state.set_cached(&embeds_cache_key, prioritized.clone(), std::time::Duration::from_secs(300));
            (StatusCode::OK, Json(prioritized)).into_response()
        }
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": err }))).into_response(),
    }
}

async fn list_episode_sources() -> Response {
    (StatusCode::OK, Json(json!(get_external_provider_descriptors()))).into_response()
}

fn parse_episode_number(raw: &str) -> Option<f64> {
    let n = raw.parse::<f64>().ok()?;
    (n.is_finite() && n > 0.0 && n <= 100_000.0).then_some(n)
}

async fn external_episodes(
    State(state): State<AppState>,
    Path((provider_id, raw_id)): Path<(String, String)>,
) -> Response {
    let Some(desc) = get_provider_descriptor(&provider_id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "Fuente de episodios no disponible." }))).into_response();
    };
    let Some(anime_id) = parse_positive_id(&raw_id) else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "ID de anime inválido." }))).into_response();
    };
    let binding = match resolve_binding(&state.db, &state.http_client, &state.external_episodes, &provider_id, anime_id).await {
        Ok(Some(b)) => b,
        Ok(None) => return (StatusCode::NOT_FOUND, Json(json!({ "error": format!("No se encontró una coincidencia verificada en {}.", desc.label), "code": "EXTERNAL_SOURCE_IDENTITY_NOT_VERIFIED" }))).into_response(),
        Err(e) if e == "NOT_FOUND" => return (StatusCode::NOT_FOUND, Json(json!({ "error": "Anime no encontrado." }))).into_response(),
        Err(_) => return (StatusCode::BAD_GATEWAY, Json(json!({ "error": format!("{} no respondió correctamente. Prueba otra fuente.", desc.label), "code": "EXTERNAL_EPISODE_SOURCE_UNAVAILABLE" }))).into_response(),
    };
    match get_cached_episodes(&state.http_client, &state.external_episodes, &provider_id, &binding).await {
        Ok(episodes) => (
            StatusCode::OK,
            Json(json!({
                "provider": desc,
                "sourceTitle": binding.source_title,
                "sourceUrl": binding.source_url,
                "availability": if episodes.is_empty() { "not_published" } else { "available" },
                "episodes": episodes
            })),
        )
            .into_response(),
        Err(_) => (StatusCode::BAD_GATEWAY, Json(json!({ "error": format!("{} no respondió correctamente. Prueba otra fuente.", desc.label), "code": "EXTERNAL_EPISODE_SOURCE_UNAVAILABLE" }))).into_response(),
    }
}

async fn external_servers(
    State(state): State<AppState>,
    Path((provider_id, raw_id, raw_num)): Path<(String, String, String)>,
) -> Response {
    let Some(desc) = get_provider_descriptor(&provider_id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "Fuente de episodios no disponible." }))).into_response();
    };
    let (Some(anime_id), Some(ep_num)) = (parse_positive_id(&raw_id), parse_episode_number(&raw_num)) else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Parámetros de episodio inválidos." }))).into_response();
    };
    let embeds_cache_key = format!("ep:embeds:{provider_id}:{anime_id}:{ep_num}");
    if let Some(cached) = state.get_cached(&embeds_cache_key) {
        return (StatusCode::OK, Json(cached)).into_response();
    }
    let binding = match resolve_binding(&state.db, &state.http_client, &state.external_episodes, &provider_id, anime_id).await {
        Ok(Some(b)) => b,
        Ok(None) => return (StatusCode::NOT_FOUND, Json(json!({ "error": format!("No se encontró una coincidencia verificada en {}.", desc.label), "code": "EXTERNAL_SOURCE_IDENTITY_NOT_VERIFIED" }))).into_response(),
        Err(e) if e == "NOT_FOUND" => return (StatusCode::NOT_FOUND, Json(json!({ "error": "Anime no encontrado." }))).into_response(),
        Err(_) => return (StatusCode::BAD_GATEWAY, Json(json!({ "error": format!("{} no respondió correctamente.", desc.label), "code": "EXTERNAL_EPISODE_SERVERS_UNAVAILABLE" }))).into_response(),
    };
    let episodes = match get_cached_episodes(&state.http_client, &state.external_episodes, &provider_id, &binding).await {
        Ok(list) => list,
        Err(_) => return (StatusCode::BAD_GATEWAY, Json(json!({ "error": format!("{} no respondió correctamente.", desc.label), "code": "EXTERNAL_EPISODE_SERVERS_UNAVAILABLE" }))).into_response(),
    };
    let Some(ep) = episodes.into_iter().find(|e| (e.number - ep_num).abs() < 0.0001) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "El episodio no está publicado en esta fuente." }))).into_response();
    };
    match get_episode_servers(&state.http_client, &provider_id, &binding, &ep).await {
        Ok((referer, variants)) => {
            if !has_external_episode_servers(&variants) {
                return (StatusCode::NOT_FOUND, Json(json!({ "error": format!("{} no publicó servidores utilizables para este episodio.", desc.label) }))).into_response();
            }
            let force_window_all = desc.id != "latanime";
            let decorated = decorate_playback_servers(&variants, &desc.id, &desc.language, &referer, force_window_all, false);
            let prioritized = prioritize_servers(&decorated);
            state.set_cached(&embeds_cache_key, prioritized.clone(), std::time::Duration::from_secs(300));
            (StatusCode::OK, Json(prioritized)).into_response()
        }
        Err(_) => (StatusCode::BAD_GATEWAY, Json(json!({ "error": format!("{} no respondió correctamente.", desc.label), "code": "EXTERNAL_EPISODE_SERVERS_UNAVAILABLE" }))).into_response(),
    }
}
