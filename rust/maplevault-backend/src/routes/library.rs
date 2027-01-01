use axum::{
    extract::{Path, Query, State},
    http::{HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post, put},
    Json, Router,
};
use chrono::Utc;
use rusqlite::{params, params_from_iter, types::Value as SqlValue, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::time::Duration;

use crate::recommender::get_local_recommendations;
use crate::routes::common::{
    opt_f64, opt_i64, parse_positive_id, replace_anime_genres, row_to_json,
    row_to_json_with_genres, save_normalized_anime_to_local, str_field, NON_ADULT_CONDITION,
    VALID_WATCH_STATUSES,
};
use crate::scraping::anilist::{get_anilist_anime_by_id, search_anilist};
use crate::translation::{
    decorate_anime_cached_only, decorate_anime_list_with_spanish_translation,
    decorate_anime_with_spanish_translation, get_effective_translation_settings,
};
use crate::validators::{validate_anime_payload, validate_payload_size, validate_user_list_input};
use crate::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/anime", get(list_anime).post(create_anime))
        .route("/anime/clear", post(clear_catalog))
        .route("/anime/import", post(import_anime))
        .route(
            "/anime/external/anilist/:externalId",
            get(get_external_anilist),
        )
        .route(
            "/anime/:id",
            get(get_anime).put(update_anime).delete(delete_anime),
        )
        .route("/anime/:id/relations", get(get_anime_relations))
        .route("/dashboard/summary", get(dashboard_summary))
        .route("/seasons/summary", get(seasons_summary))
        .route("/user-list", get(list_user_list).post(upsert_user_list))
        .route(
            "/user-list/:id",
            put(update_user_list).delete(delete_user_list),
        )
        .route("/recommendations", get(recommendations))
        .route("/search", get(external_search))
        .route("/genres", get(list_genres))
        .route("/maintenance/duplicates", get(list_duplicates))
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct AnimeListQuery {
    q: Option<String>,
    year: Option<String>,
    season: Option<String>,
    genre: Option<String>,
    status: Option<String>,
    #[serde(rename = "type")]
    anime_type: Option<String>,
    score: Option<String>,
    adult: Option<String>,
    sort: Option<String>,
    limit: Option<String>,
    offset: Option<String>,
    with_total: Option<String>,
    include_synopsis: Option<String>,
    translate_synopsis: Option<String>,
}

fn is_truthy(val: Option<&str>) -> bool {
    matches!(val, Some("true") | Some("1"))
}

fn build_order_clause(sort: Option<&str>) -> &'static str {
    match sort {
        Some("title") => " ORDER BY a.title ASC ",
        Some("year_desc") => " ORDER BY a.year DESC, a.start_date DESC ",
        Some("year_asc") => " ORDER BY a.year ASC, a.start_date ASC ",
        Some("score") => " ORDER BY a.score DESC ",
        Some("popularity") => " ORDER BY a.popularity DESC ",
        _ => " ORDER BY a.id DESC ",
    }
}

async fn list_anime(
    State(state): State<AppState>,
    Query(query): Query<AnimeListQuery>,
) -> Response {
    let q_trimmed = query
        .q
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let adult_mode = query.adult.as_deref().map(str::to_string);
    let year_num = query.year.as_deref().and_then(|s| s.parse::<i64>().ok());
    let season = query
        .season
        .as_deref()
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty());
    let genre = query
        .genre
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let status = query
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let anime_type = query
        .anime_type
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let score_min = query.score.as_deref().and_then(|s| s.parse::<f64>().ok());
    let sort = query.sort.clone();
    let limit = query
        .limit
        .as_deref()
        .and_then(|s| s.parse::<i64>().ok())
        .filter(|&n| n > 0)
        .map(|n| n.min(500));
    let offset = query
        .offset
        .as_deref()
        .and_then(|s| s.parse::<i64>().ok())
        .filter(|&n| n >= 0)
        .unwrap_or(0);
    let with_total = is_truthy(query.with_total.as_deref());
    let translate_synopsis = is_truthy(query.translate_synopsis.as_deref());
    let include_synopsis = is_truthy(query.include_synopsis.as_deref()) || translate_synopsis;

    let count_cache_key = format!(
        "anime_total:{}:{}:{}:{}:{}:{}:{}:{}",
        adult_mode.as_deref().unwrap_or(""),
        q_trimmed.as_deref().unwrap_or(""),
        year_num.map(|v| v.to_string()).unwrap_or_default(),
        season.as_deref().unwrap_or(""),
        genre.as_deref().unwrap_or(""),
        status.as_deref().unwrap_or(""),
        anime_type.as_deref().unwrap_or(""),
        score_min.map(|v| v.to_string()).unwrap_or_default(),
    );
    let cached_total = if with_total {
        state
            .get_cached(&count_cache_key)
            .and_then(|v| v.as_i64())
    } else {
        None
    };

    let res = state
        .db
        .run(move |conn| {
            let mut where_sql = String::from(" WHERE 1=1 ");
            let mut filter_params: Vec<SqlValue> = Vec::new();

            if adult_mode.as_deref() == Some("only") {
                where_sql.push_str(" AND (a.is_adult = 1 OR a.id IN (SELECT anime_id FROM anime_genres ag2 JOIN genres g2 ON ag2.genre_id = g2.id WHERE g2.name = 'Hentai') OR a.age_rating LIKE '%Rx%' OR a.age_rating LIKE '%Hentai%') ");
            } else if q_trimmed.is_some() {
                // Explicit search may include adult matches
            } else {
                where_sql.push_str(" AND a.is_adult = 0 AND a.id NOT IN (SELECT anime_id FROM anime_genres ag2 JOIN genres g2 ON ag2.genre_id = g2.id WHERE g2.name = 'Hentai') AND (a.age_rating IS NULL OR (a.age_rating NOT LIKE '%Rx%' AND a.age_rating NOT LIKE '%Hentai%')) ");
            }

            if let Some(q) = q_trimmed {
                where_sql.push_str(" AND (a.title LIKE ? OR a.title_romaji LIKE ? OR a.title_english LIKE ?) ");
                let pat = format!("%{q}%");
                filter_params.push(SqlValue::Text(pat.clone()));
                filter_params.push(SqlValue::Text(pat.clone()));
                filter_params.push(SqlValue::Text(pat));
            }
            if let Some(y) = year_num {
                where_sql.push_str(" AND a.year = ? ");
                filter_params.push(SqlValue::Integer(y));
            }
            if let Some(s) = season {
                where_sql.push_str(" AND a.season = ? ");
                filter_params.push(SqlValue::Text(s));
            }
            if let Some(g) = genre {
                where_sql.push_str(
                    " AND EXISTS (SELECT 1 FROM anime_genres agf JOIN genres gf ON agf.genre_id = gf.id WHERE agf.anime_id = a.id AND gf.name = ?) ",
                );
                filter_params.push(SqlValue::Text(g));
            }
            if let Some(st) = status {
                where_sql.push_str(" AND a.status = ? ");
                filter_params.push(SqlValue::Text(st));
            }
            if let Some(t) = anime_type {
                where_sql.push_str(" AND a.type = ? ");
                filter_params.push(SqlValue::Text(t));
            }
            if let Some(sc) = score_min {
                where_sql.push_str(" AND a.score >= ? ");
                filter_params.push(SqlValue::Real(sc));
            }

            let anime_select = if include_synopsis {
                "a.*"
            } else {
                "a.id, a.external_id, a.source, a.title, a.title_romaji, a.title_english, a.title_japanese,
                 a.year, a.season, a.status, a.type, a.episodes, a.duration, a.score, a.popularity,
                 a.cover_image, a.banner_image, a.studio, a.source_material, a.age_rating,
                 a.start_date, a.end_date, a.created_at, a.updated_at, a.is_adult"
            };

            let order_clause = build_order_clause(sort.as_deref());
            let mut list_params = filter_params.clone();
            let list_sql = if let Some(lim) = limit {
                list_params.push(SqlValue::Integer(lim));
                list_params.push(SqlValue::Integer(offset));
                format!(
                    "WITH page_ids AS (
                        SELECT a.id FROM anime a {where_sql} {order_clause} LIMIT ? OFFSET ?
                     )
                     SELECT {anime_select}, ul.watch_status, ul.favorite, ul.user_score, ul.episodes_watched, ul.notes,
                            GROUP_CONCAT(DISTINCT g.name) as genres_joined
                     FROM page_ids p
                     JOIN anime a ON a.id = p.id
                     LEFT JOIN user_list ul ON a.id = ul.anime_id
                     LEFT JOIN anime_genres ag ON a.id = ag.anime_id
                     LEFT JOIN genres g ON ag.genre_id = g.id
                     GROUP BY a.id
                     {order_clause}"
                )
            } else {
                format!(
                    "SELECT {anime_select}, ul.watch_status, ul.favorite, ul.user_score, ul.episodes_watched, ul.notes,
                            GROUP_CONCAT(DISTINCT g.name) as genres_joined
                     FROM anime a
                     LEFT JOIN user_list ul ON a.id = ul.anime_id
                     LEFT JOIN anime_genres ag ON a.id = ag.anime_id
                     LEFT JOIN genres g ON ag.genre_id = g.id
                     {where_sql}
                     GROUP BY a.id
                     {order_clause}"
                )
            };

            let mut stmt = conn.prepare(&list_sql)?;
            let items: Vec<Value> = stmt
                .query_map(params_from_iter(list_params), row_to_json_with_genres)?
                .collect::<Result<Vec<_>, _>>()?;

            if !with_total {
                return Ok((items, None, 0i64, false));
            }

            let (total, computed) = if let Some(ct) = cached_total {
                (ct, false)
            } else {
                let count_sql = format!("SELECT COUNT(*) as total FROM anime a {where_sql}");
                let t: i64 = conn.query_row(&count_sql, params_from_iter(filter_params), |r| r.get(0))?;
                (t, true)
            };
            let effective_limit = limit.unwrap_or(items.len() as i64);

            Ok((items, Some(total), effective_limit, computed))
        })
        .await;

    match res {
        Ok((items, total_opt, effective_limit, computed_total)) => {
            if computed_total {
                if let Some(total) = total_opt {
                    state.set_cached(&count_cache_key, json!(total), Duration::from_secs(20));
                }
            }
            let max_rows = if translate_synopsis {
                items.len().min(24)
            } else {
                0
            };
            let decorated = decorate_anime_list_with_spanish_translation(
                &state.db,
                &state.no_redirect_http_client,
                &state.db.db_dir,
                items,
                max_rows,
            )
            .await;
            let payload = match total_opt {
                Some(total) => json!({
                    "items": decorated,
                    "total": total,
                    "limit": effective_limit,
                    "offset": offset
                }),
                None => Value::Array(decorated),
            };
            (StatusCode::OK, Json(payload)).into_response()
        }
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct AnimeDetailQuery {
    defer_translation: Option<String>,
}

async fn get_anime(
    State(state): State<AppState>,
    Path(raw_id): Path<String>,
    Query(query): Query<AnimeDetailQuery>,
) -> Response {
    let Some(id) = parse_positive_id(&raw_id) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Identificador invalido." })),
        )
            .into_response();
    };
    let defer_translation = is_truthy(query.defer_translation.as_deref());

    let res = state
        .db
        .run(move |conn| {
            let row = conn
                .query_row(
                    "SELECT a.*, ul.watch_status, ul.favorite, ul.user_score, ul.episodes_watched,
                            ul.notes, ul.started_at, ul.completed_at,
                            GROUP_CONCAT(DISTINCT g.name) as genres_joined
                     FROM anime a
                     LEFT JOIN user_list ul ON a.id = ul.anime_id
                     LEFT JOIN anime_genres ag ON a.id = ag.anime_id
                     LEFT JOIN genres g ON ag.genre_id = g.id
                     WHERE a.id = ?1
                     GROUP BY a.id",
                    params![id],
                    row_to_json_with_genres,
                )
                .optional()?;
            Ok(row)
        })
        .await;

    match res {
        Ok(Some(anime)) => {
            let settings = get_effective_translation_settings(&state.db.db_dir);
            let decorated = if defer_translation {
                decorate_anime_cached_only(&state.db, &settings, anime).await
            } else {
                decorate_anime_with_spanish_translation(
                    &state.db,
                    &state.no_redirect_http_client,
                    &settings,
                    anime,
                )
                .await
            };
            (StatusCode::OK, Json(decorated)).into_response()
        }
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "Anime no encontrado" })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn create_anime(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    if !validate_payload_size(&body) {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({ "error": "El cuerpo de la petición supera el tamaño permitido." })),
        )
            .into_response();
    }
    let validated = match validate_anime_payload(&body) {
        Ok(v) => v,
        Err(errors) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "Datos de anime invalidos.", "details": errors })),
            )
                .into_response();
        }
    };

    let res = state
        .db
        .with_transaction(move |conn| {
            conn.execute(
                "INSERT INTO anime (
                    title, title_romaji, title_english, title_japanese, synopsis, year, season,
                    status, type, episodes, duration, score, popularity, cover_image, banner_image,
                    studio, source_material, age_rating, start_date, end_date, official_url
                 ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21)",
                params![
                    str_field(&validated, "title", ""),
                    str_field(&validated, "title_romaji", ""),
                    str_field(&validated, "title_english", ""),
                    str_field(&validated, "title_japanese", ""),
                    str_field(&validated, "synopsis", ""),
                    opt_i64(&validated, "year"),
                    str_field(&validated, "season", ""),
                    str_field(&validated, "status", "unknown"),
                    str_field(&validated, "type", "tv"),
                    opt_i64(&validated, "episodes"),
                    opt_i64(&validated, "duration"),
                    opt_f64(&validated, "score"),
                    opt_i64(&validated, "popularity").unwrap_or(0),
                    str_field(&validated, "cover_image", ""),
                    str_field(&validated, "banner_image", ""),
                    str_field(&validated, "studio", ""),
                    str_field(&validated, "source_material", ""),
                    str_field(&validated, "age_rating", ""),
                    str_field(&validated, "start_date", ""),
                    str_field(&validated, "end_date", ""),
                    str_field(&validated, "official_url", ""),
                ],
            )?;
            let new_id = conn.last_insert_rowid();
            replace_anime_genres(conn, new_id, validated.get("genres"), false)?;
            Ok(new_id)
        })
        .await;

    match res {
        Ok(id) => {
            state.invalidate_caches();
            (
                StatusCode::CREATED,
                Json(json!({ "id": id, "message": "Anime creado con exito" })),
            )
                .into_response()
        }
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn update_anime(
    State(state): State<AppState>,
    Path(raw_id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let Some(id) = parse_positive_id(&raw_id) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Identificador invalido." })),
        )
            .into_response();
    };
    if !validate_payload_size(&body) {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({ "error": "El cuerpo de la petición supera el tamaño permitido." })),
        )
            .into_response();
    }
    let validated = match validate_anime_payload(&body) {
        Ok(v) => v,
        Err(errors) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "Datos de anime invalidos.", "details": errors })),
            )
                .into_response();
        }
    };

    let res = state
        .db
        .with_transaction(move |conn| {
            let exists: Option<i64> = conn
                .query_row("SELECT id FROM anime WHERE id = ?1", params![id], |r| r.get(0))
                .optional()?;
            if exists.is_none() {
                return Ok(false);
            }
            conn.execute(
                "UPDATE anime
                 SET title=?1, title_romaji=?2, title_english=?3, title_japanese=?4,
                     synopsis=?5, year=?6, season=?7, status=?8, type=?9, episodes=?10,
                     duration=?11, score=?12, popularity=?13, cover_image=?14, banner_image=?15,
                     studio=?16, source_material=?17, age_rating=?18, start_date=?19, end_date=?20,
                     official_url=?21, updated_at=CURRENT_TIMESTAMP
                 WHERE id=?22",
                params![
                    str_field(&validated, "title", ""),
                    str_field(&validated, "title_romaji", ""),
                    str_field(&validated, "title_english", ""),
                    str_field(&validated, "title_japanese", ""),
                    str_field(&validated, "synopsis", ""),
                    opt_i64(&validated, "year"),
                    str_field(&validated, "season", ""),
                    str_field(&validated, "status", "unknown"),
                    str_field(&validated, "type", "tv"),
                    opt_i64(&validated, "episodes"),
                    opt_i64(&validated, "duration"),
                    opt_f64(&validated, "score"),
                    opt_i64(&validated, "popularity").unwrap_or(0),
                    str_field(&validated, "cover_image", ""),
                    str_field(&validated, "banner_image", ""),
                    str_field(&validated, "studio", ""),
                    str_field(&validated, "source_material", ""),
                    str_field(&validated, "age_rating", ""),
                    str_field(&validated, "start_date", ""),
                    str_field(&validated, "end_date", ""),
                    str_field(&validated, "official_url", ""),
                    id
                ],
            )?;
            replace_anime_genres(conn, id, validated.get("genres"), true)?;
            Ok(true)
        })
        .await;

    match res {
        Ok(true) => {
            state.invalidate_caches();
            (
                StatusCode::OK,
                Json(json!({ "message": "Anime actualizado con exito" })),
            )
                .into_response()
        }
        Ok(false) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "Anime no encontrado" })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn delete_anime(State(state): State<AppState>, Path(raw_id): Path<String>) -> Response {
    let Some(id) = parse_positive_id(&raw_id) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Identificador invalido." })),
        )
            .into_response();
    };
    match state
        .db
        .run(move |conn| {
            conn.execute("DELETE FROM anime WHERE id = ?1", params![id])?;
            Ok(())
        })
        .await
    {
        Ok(()) => {
            state.invalidate_caches();
            (
                StatusCode::OK,
                Json(json!({ "message": "Anime eliminado del catalogo local" })),
            )
                .into_response()
        }
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn clear_catalog(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    let keep_user_list = body.get("keepUserList").and_then(Value::as_bool) != Some(false);

    let res = state
        .db
        .with_transaction(move |conn| {
            if !keep_user_list {
                conn.execute("DELETE FROM anime", [])?;
                conn.execute("DELETE FROM user_list", [])?;
                conn.execute("DELETE FROM watched_episodes", [])?;
                conn.execute("DELETE FROM anime_genres", [])?;
                conn.execute("DELETE FROM anime_relations", [])?;
                conn.execute("DELETE FROM genres", [])?;
                return Ok((true, 0usize));
            }
            let deleted = conn.execute(
                "DELETE FROM anime WHERE id NOT IN (SELECT anime_id FROM user_list)",
                [],
            )?;
            conn.execute(
                "DELETE FROM genres WHERE id NOT IN (SELECT genre_id FROM anime_genres)",
                [],
            )?;
            conn.execute(
                "DELETE FROM anime_relations WHERE anime_id NOT IN (SELECT id FROM anime)",
                [],
            )?;
            Ok((false, deleted))
        })
        .await;

    match res {
        Ok((true, _)) => {
            state.invalidate_caches();
            (
                StatusCode::OK,
                Json(json!({
                    "message": "Se ha eliminado por completo todo el catalogo y tus listas personales."
                })),
            )
                .into_response()
        }
        Ok((false, deleted_count)) => {
            state.invalidate_caches();
            (
                StatusCode::OK,
                Json(json!({
                    "message": format!(
                        "Catalogo sincronizado limpiado. Se eliminaron {deleted_count} animes que no estaban en tu lista personal."
                    ),
                    "deletedCount": deleted_count
                })),
            )
                .into_response()
        }
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn import_anime(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    if !validate_payload_size(&body) {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({ "error": "El cuerpo de la petición supera el tamaño permitido." })),
        )
            .into_response();
    }
    let validated = match validate_anime_payload(&body) {
        Ok(v) => v,
        Err(errors) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "Datos de anime invalidos.", "details": errors })),
            )
                .into_response();
        }
    };

    match state
        .db
        .with_transaction(move |conn| save_normalized_anime_to_local(conn, &validated, "AniList"))
        .await
    {
        Ok(local_id) => {
            state.invalidate_caches();
            (
                StatusCode::OK,
                Json(json!({ "id": local_id, "message": "Anime importado con exito" })),
            )
                .into_response()
        }
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn get_anime_relations(
    State(state): State<AppState>,
    Path(raw_id): Path<String>,
) -> Response {
    let Some(id) = parse_positive_id(&raw_id) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Identificador invalido." })),
        )
            .into_response();
    };

    let res = state
        .db
        .run(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT r.*, a.id as local_anime_id
                 FROM anime_relations r
                 LEFT JOIN anime a ON r.related_external_id = a.external_id AND a.source = 'AniList'
                 WHERE r.anime_id = ?1
                   AND UPPER(COALESCE(r.relation_type, '')) IN ('PREQUEL', 'SEQUEL')
                   AND UPPER(COALESCE(r.type, '')) = 'ANIME'
                 ORDER BY CASE UPPER(r.relation_type) WHEN 'PREQUEL' THEN 0 ELSE 1 END, r.title",
            )?;
            let rows: Vec<Value> = stmt
                .query_map(params![id], row_to_json)?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Value::Array(rows))
        })
        .await;

    match res {
        Ok(rows) => (StatusCode::OK, Json(rows)).into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn recommendations(State(state): State<AppState>) -> Response {
    const CACHE_KEY: &str = "recommendations";
    if let Some(cached) = state.get_cached(CACHE_KEY) {
        let mut res = (StatusCode::OK, Json(cached)).into_response();
        res.headers_mut()
            .insert("x-maplevault-cache", HeaderValue::from_static("hit"));
        return res;
    }

    match get_local_recommendations(&state.db).await {
        Ok(items) => {
            let item_values: Vec<Value> = items
                .into_iter()
                .filter_map(|item| serde_json::to_value(item).ok())
                .collect();
            let decorated = decorate_anime_list_with_spanish_translation(
                &state.db,
                &state.no_redirect_http_client,
                &state.db.db_dir,
                item_values,
                0,
            )
            .await;
            let payload = json!(decorated);
            state.set_cached(CACHE_KEY, payload.clone(), Duration::from_secs(60));
            let mut res = (StatusCode::OK, Json(payload)).into_response();
            res.headers_mut()
                .insert("x-maplevault-cache", HeaderValue::from_static("miss"));
            res
        }
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn list_duplicates(State(state): State<AppState>) -> Response {
    let res = state
        .db
        .run(|conn| {
            let mut stmt = conn.prepare(
                "SELECT LOWER(title) as normalized_title,
                        COALESCE(year, 0) as year,
                        COUNT(*) as count,
                        GROUP_CONCAT(id) as ids,
                        GROUP_CONCAT(source) as sources
                 FROM anime
                 GROUP BY normalized_title, year
                 HAVING COUNT(*) > 1
                 ORDER BY count DESC, normalized_title ASC",
            )?;
            let groups: Vec<Value> = stmt
                .query_map([], |r| {
                    let normalized_title: String = r.get(0)?;
                    let year: i64 = r.get(1)?;
                    let count: i64 = r.get(2)?;
                    let ids_str: String = r.get::<_, Option<String>>(3)?.unwrap_or_default();
                    let sources_str: String = r.get::<_, Option<String>>(4)?.unwrap_or_default();
                    let ids: Vec<i64> = ids_str
                        .split(',')
                        .filter_map(|s| s.parse::<i64>().ok())
                        .collect();
                    let sources: Vec<String> = sources_str
                        .split(',')
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect();
                    Ok(json!({
                        "normalized_title": normalized_title,
                        "year": year,
                        "count": count,
                        "ids": ids,
                        "sources": sources
                    }))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Value::Array(groups))
        })
        .await;

    match res {
        Ok(groups) => (StatusCode::OK, Json(groups)).into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn dashboard_summary(State(state): State<AppState>) -> Response {
    const CACHE_KEY: &str = "dashboard_summary";
    if let Some(cached) = state.get_cached(CACHE_KEY) {
        let mut res = (StatusCode::OK, Json(cached)).into_response();
        res.headers_mut()
            .insert("x-maplevault-cache", HeaderValue::from_static("hit"));
        return res;
    }

    let res = state
        .db
        .run(|conn| {
            let total: i64 = conn.query_row(
                &format!("SELECT COUNT(*) FROM anime a WHERE {NON_ADULT_CONDITION}"),
                [],
                |r| r.get(0),
            )?;
            let mut stmt = conn.prepare(
                "SELECT watch_status, COUNT(*) as count FROM user_list GROUP BY watch_status",
            )?;
            let mut by_status: HashMap<String, i64> = HashMap::new();
            for item in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))? {
                let (k, v) = item?;
                by_status.insert(k, v);
            }
            let favorites: i64 = conn.query_row(
                "SELECT COUNT(*) FROM user_list WHERE favorite = 1",
                [],
                |r| r.get(0),
            )?;

            let recent_sql = format!(
                "SELECT a.id, a.title, a.title_romaji, a.title_english, a.title_japanese,
                        a.year, a.season, a.status, a.type, a.episodes, a.score, a.popularity,
                        a.cover_image, a.studio, a.is_adult,
                        ul.watch_status, ul.favorite, ul.user_score, ul.episodes_watched,
                        GROUP_CONCAT(DISTINCT g.name) as genres_joined
                 FROM anime a
                 LEFT JOIN user_list ul ON a.id = ul.anime_id
                 LEFT JOIN anime_genres ag ON a.id = ag.anime_id
                 LEFT JOIN genres g ON ag.genre_id = g.id
                 WHERE {NON_ADULT_CONDITION}
                 GROUP BY a.id
                 ORDER BY a.id DESC
                 LIMIT 4"
            );
            let mut recent_stmt = conn.prepare(&recent_sql)?;
            let recent_added: Vec<Value> = recent_stmt
                .query_map([], row_to_json_with_genres)?
                .collect::<Result<Vec<_>, _>>()?;

            let airing_sql = format!(
                "SELECT a.id, a.title, a.title_romaji, a.title_english, a.title_japanese,
                        a.year, a.season, a.status, a.type, a.episodes, a.score, a.popularity,
                        a.cover_image, a.studio, a.is_adult,
                        ul.watch_status, ul.favorite, ul.user_score, ul.episodes_watched,
                        GROUP_CONCAT(DISTINCT g.name) as genres_joined
                 FROM anime a
                 LEFT JOIN user_list ul ON a.id = ul.anime_id
                 LEFT JOIN anime_genres ag ON a.id = ag.anime_id
                 LEFT JOIN genres g ON ag.genre_id = g.id
                 WHERE {NON_ADULT_CONDITION} AND a.status = 'airing'
                 GROUP BY a.id
                 ORDER BY a.popularity DESC, a.score DESC, a.id DESC
                 LIMIT 6"
            );
            let mut airing_stmt = conn.prepare(&airing_sql)?;
            let airing_list: Vec<Value> = airing_stmt
                .query_map([], row_to_json_with_genres)?
                .collect::<Result<Vec<_>, _>>()?;

            Ok((
                json!({
                    "total": total,
                    "watching": by_status.get("watching").copied().unwrap_or(0),
                    "pending": by_status.get("plan_to_watch").copied().unwrap_or(0),
                    "completed": by_status.get("completed").copied().unwrap_or(0),
                    "favorites": favorites
                }),
                recent_added,
                airing_list,
            ))
        })
        .await;

    match res {
        Ok((stats, recent_raw, airing_raw)) => {
            let recent_added = decorate_anime_list_with_spanish_translation(
                &state.db,
                &state.no_redirect_http_client,
                &state.db.db_dir,
                recent_raw,
                0,
            )
            .await;
            let airing_list = decorate_anime_list_with_spanish_translation(
                &state.db,
                &state.no_redirect_http_client,
                &state.db.db_dir,
                airing_raw,
                0,
            )
            .await;
            let payload = json!({
                "stats": stats,
                "recentAdded": recent_added,
                "airingList": airing_list
            });
            state.set_cached(CACHE_KEY, payload.clone(), Duration::from_secs(30));
            let mut response = (StatusCode::OK, Json(payload)).into_response();
            response
                .headers_mut()
                .insert("x-maplevault-cache", HeaderValue::from_static("miss"));
            response
        }
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn seasons_summary(State(state): State<AppState>) -> Response {
    const CACHE_KEY: &str = "seasons_summary";
    if let Some(cached) = state.get_cached(CACHE_KEY) {
        let mut res = (StatusCode::OK, Json(cached)).into_response();
        res.headers_mut()
            .insert("x-maplevault-cache", HeaderValue::from_static("hit"));
        return res;
    }

    let res = state
        .db
        .run(|conn| {
            let mut year_stmt = conn.prepare(&format!(
                "SELECT DISTINCT a.year FROM anime a WHERE {NON_ADULT_CONDITION} AND a.year IS NOT NULL ORDER BY a.year DESC"
            ))?;
            let years: Vec<i64> = year_stmt
                .query_map([], |r| r.get(0))?
                .collect::<Result<Vec<_>, _>>()?;

            let mut season_stmt = conn.prepare(&format!(
                "SELECT a.year, a.season, COUNT(*) as count,
                        AVG(CASE WHEN a.score > 0 THEN a.score END) as avg_score
                 FROM anime a
                 WHERE {NON_ADULT_CONDITION} AND a.year IS NOT NULL AND a.season IS NOT NULL AND a.season != ''
                 GROUP BY a.year, a.season
                 ORDER BY a.year DESC"
            ))?;
            let mut counts_by_season = Map::new();
            let mut best_count_season = "S/D".to_string();
            let mut best_count = 0i64;
            let mut best_score_season = "S/D".to_string();
            let mut best_score = 0.0f64;

            for sr in season_stmt.query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, Option<f64>>(3)?,
                ))
            })? {
                let (year, season_raw, count, avg_opt) = sr?;
                let season = season_raw.to_lowercase();
                let key = format!("{year}:{season}");
                counts_by_season.insert(key, json!(count));
                let mut chars = season.chars();
                let label = match chars.next() {
                    Some(first) => format!("{}{} {year}", first.to_uppercase(), chars.as_str()),
                    None => format!("{year}"),
                };
                if count > best_count {
                    best_count = count;
                    best_count_season = format!("{label} ({count} series)");
                }
                let avg = avg_opt.unwrap_or(0.0);
                if avg > best_score {
                    best_score = avg;
                    best_score_season = format!("{label} (Nota: {avg:.1})");
                }
            }

            let mut genre_stmt = conn.prepare(&format!(
                "SELECT g.name, COUNT(*) as count
                 FROM anime a
                 JOIN anime_genres ag ON a.id = ag.anime_id
                 JOIN genres g ON ag.genre_id = g.id
                 WHERE {NON_ADULT_CONDITION}
                 GROUP BY g.id, g.name
                 ORDER BY count DESC, g.name ASC
                 LIMIT 3"
            ))?;
            let top_genres: Vec<String> = genre_stmt
                .query_map([], |r| r.get(0))?
                .collect::<Result<Vec<_>, _>>()?;

            let studio_opt: Option<(String, i64)> = conn
                .query_row(
                    &format!(
                        "SELECT a.studio, COUNT(*) as count
                         FROM anime a
                         WHERE {NON_ADULT_CONDITION} AND a.studio IS NOT NULL AND TRIM(a.studio) != ''
                         GROUP BY a.studio
                         ORDER BY count DESC, a.studio ASC
                         LIMIT 1"
                    ),
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let (top_studio, studio_count) = studio_opt.unwrap_or_else(|| ("S/D".to_string(), 0));

            Ok(json!({
                "years": years,
                "countsBySeason": counts_by_season,
                "comparisons": {
                    "bestCountSeason": best_count_season,
                    "bestScoreSeason": best_score_season,
                    "topGenres": top_genres,
                    "topStudio": top_studio,
                    "studioCount": studio_count
                }
            }))
        })
        .await;

    match res {
        Ok(payload) => {
            state.set_cached(CACHE_KEY, payload.clone(), Duration::from_secs(30));
            let mut response = (StatusCode::OK, Json(payload)).into_response();
            response
                .headers_mut()
                .insert("x-maplevault-cache", HeaderValue::from_static("miss"));
            response
        }
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize, Default)]
struct UserListQuery {
    status: Option<String>,
    favorite: Option<String>,
}

async fn list_user_list(
    State(state): State<AppState>,
    Query(query): Query<UserListQuery>,
) -> Response {
    let status = query.status.filter(|s| !s.trim().is_empty());
    let favorite = query.favorite.and_then(|s| s.parse::<i64>().ok());

    let res = state
        .db
        .run(move |conn| {
            let mut sql = String::from(
                "SELECT ul.*, a.title, a.title_romaji, a.title_english, a.title_japanese,
                        a.synopsis, a.status, a.type, a.duration, a.cover_image, a.banner_image,
                        a.studio, a.year, a.season, a.episodes, a.score as mal_score,
                        GROUP_CONCAT(DISTINCT g.name) as genres_joined
                 FROM user_list ul
                 JOIN anime a ON ul.anime_id = a.id
                 LEFT JOIN anime_genres ag ON a.id = ag.anime_id
                 LEFT JOIN genres g ON ag.genre_id = g.id
                 WHERE 1=1 ",
            );
            let mut params: Vec<SqlValue> = Vec::new();
            if let Some(st) = status {
                sql.push_str(" AND ul.watch_status = ? ");
                params.push(SqlValue::Text(st));
            }
            if let Some(fav) = favorite {
                sql.push_str(" AND ul.favorite = ? ");
                params.push(SqlValue::Integer(fav));
            }
            sql.push_str(" GROUP BY ul.id ORDER BY ul.updated_at DESC ");

            let mut stmt = conn.prepare(&sql)?;
            let rows: Vec<Value> = stmt
                .query_map(params_from_iter(params), row_to_json_with_genres)?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .await;

    match res {
        Ok(rows) => {
            let decorated = decorate_anime_list_with_spanish_translation(
                &state.db,
                &state.no_redirect_http_client,
                &state.db.db_dir,
                rows,
                0,
            )
            .await;
            (StatusCode::OK, Json(Value::Array(decorated))).into_response()
        }
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn upsert_user_list(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    if !validate_payload_size(&body) {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({ "error": "El cuerpo de la petición supera el tamaño permitido." })),
        )
            .into_response();
    }
    if let Err(errors) = validate_user_list_input(&body, true) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Datos de lista invalidos.", "details": errors })),
        )
            .into_response();
    }
    let anime_id = opt_i64(&body, "anime_id").unwrap_or(0);
    let watch_status = str_field(&body, "watch_status", "");
    let favorite = body
        .get("favorite")
        .and_then(|v| v.as_i64().or_else(|| v.as_bool().map(i64::from)))
        .unwrap_or(0);
    let user_score = opt_i64(&body, "user_score").unwrap_or(0).clamp(0, 10);
    let episodes_watched = opt_i64(&body, "episodes_watched").unwrap_or(0).max(0);
    let notes = str_field(&body, "notes", "");
    let started_at = if watch_status == "watching" {
        Some(Utc::now().format("%Y-%m-%d").to_string())
    } else {
        None
    };

    match state
        .db
        .run(move |conn| {
            conn.execute(
                "INSERT INTO user_list (anime_id, watch_status, favorite, user_score, episodes_watched, notes, started_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(anime_id) DO UPDATE SET
                   watch_status = excluded.watch_status,
                   favorite = excluded.favorite,
                   user_score = excluded.user_score,
                   episodes_watched = excluded.episodes_watched,
                   notes = excluded.notes,
                   updated_at = CURRENT_TIMESTAMP",
                params![anime_id, watch_status, favorite, user_score, episodes_watched, notes, started_at],
            )?;
            Ok(())
        })
        .await
    {
        Ok(()) => {
            state.invalidate_caches();
            (
                StatusCode::CREATED,
                Json(json!({ "message": "Anime agregado/actualizado en la lista personal" })),
            )
                .into_response()
        }
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn update_user_list(
    State(state): State<AppState>,
    Path(raw_id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let Some(id) = parse_positive_id(&raw_id) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Identificador invalido." })),
        )
            .into_response();
    };
    if !validate_payload_size(&body) {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({ "error": "El cuerpo de la petición supera el tamaño permitido." })),
        )
            .into_response();
    }
    let watch_status = str_field(&body, "watch_status", "");
    if !VALID_WATCH_STATUSES.contains(&watch_status.as_str()) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Datos de lista invalidos." })),
        )
            .into_response();
    }
    if let Err(errors) = validate_user_list_input(&body, false) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Datos de lista invalidos.", "details": errors })),
        )
            .into_response();
    }
    let favorite = body
        .get("favorite")
        .and_then(|v| v.as_i64().or_else(|| v.as_bool().map(i64::from)))
        .unwrap_or(0);
    let user_score = opt_i64(&body, "user_score").unwrap_or(0).clamp(0, 10);
    let episodes_watched = opt_i64(&body, "episodes_watched").unwrap_or(0).max(0);
    let notes = str_field(&body, "notes", "");
    let provided_completed_at = body
        .get("completed_at")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let res = state
        .db
        .run(move |conn| {
            let existing: Option<String> = conn
                .query_row(
                    "SELECT watch_status FROM user_list WHERE id = ?1",
                    params![id],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(prev_status) = existing else {
                return Ok(false);
            };
            let end_date = if watch_status == "completed"
                && prev_status != "completed"
                && provided_completed_at.is_none()
            {
                Some(Utc::now().format("%Y-%m-%d").to_string())
            } else {
                provided_completed_at
            };

            conn.execute(
                "UPDATE user_list
                 SET watch_status = ?1, favorite = ?2, user_score = ?3, episodes_watched = ?4,
                     notes = ?5, completed_at = ?6, updated_at = CURRENT_TIMESTAMP
                 WHERE id = ?7",
                params![watch_status, favorite, user_score, episodes_watched, notes, end_date, id],
            )?;
            Ok(true)
        })
        .await;

    match res {
        Ok(true) => {
            state.invalidate_caches();
            (
                StatusCode::OK,
                Json(json!({ "message": "Lista personal actualizada con exito" })),
            )
                .into_response()
        }
        Ok(false) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "Registro no encontrado en tu lista" })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn delete_user_list(State(state): State<AppState>, Path(raw_id): Path<String>) -> Response {
    let Some(id) = parse_positive_id(&raw_id) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Identificador invalido." })),
        )
            .into_response();
    };
    match state
        .db
        .run(move |conn| {
            conn.execute("DELETE FROM user_list WHERE id = ?1", params![id])?;
            Ok(())
        })
        .await
    {
        Ok(()) => {
            state.invalidate_caches();
            (
                StatusCode::OK,
                Json(json!({ "message": "Anime quitado de la lista personal" })),
            )
                .into_response()
        }
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn list_genres(State(state): State<AppState>) -> Response {
    match state
        .db
        .run(|conn| {
            let mut stmt = conn.prepare("SELECT name FROM genres ORDER BY name ASC")?;
            let names: Vec<String> = stmt
                .query_map([], |r| r.get(0))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(names)
        })
        .await
    {
        Ok(names) => (StatusCode::OK, Json(json!(names))).into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize, Default)]
struct SearchQuery {
    q: Option<String>,
}

async fn external_search(
    State(state): State<AppState>,
    Query(query): Query<SearchQuery>,
) -> Response {
    let trimmed = query.q.as_deref().map(str::trim).unwrap_or("");
    if trimmed.is_empty() {
        return (StatusCode::OK, Json(json!([]))).into_response();
    }
    let externals = search_anilist(&state.db, &state.http_client, trimmed, 1, 10).await;
    let decorated = decorate_anime_list_with_spanish_translation(
        &state.db,
        &state.no_redirect_http_client,
        &state.db.db_dir,
        externals,
        0,
    )
    .await;
    (StatusCode::OK, Json(Value::Array(decorated))).into_response()
}

async fn get_external_anilist(
    State(state): State<AppState>,
    Path(raw_id): Path<String>,
) -> Response {
    let Some(external_id) = parse_positive_id(&raw_id) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Identificador invalido." })),
        )
            .into_response();
    };

    let Some(mut anime) = get_anilist_anime_by_id(&state.http_client, external_id).await else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "No se encontro la ficha solicitada en AniList." })),
        )
            .into_response();
    };

    let related_ids: Vec<i64> = anime
        .get("relations")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|rel| rel.get("related_external_id").and_then(Value::as_i64))
                .collect()
        })
        .unwrap_or_default();

    let local_map: HashMap<i64, i64> = if related_ids.is_empty() {
        HashMap::new()
    } else {
        match state
            .db
            .run(move |conn| {
                let placeholders = vec!["?"; related_ids.len()].join(", ");
                let sql = format!(
                    "SELECT id, external_id FROM anime WHERE source = 'AniList' AND external_id IN ({placeholders})"
                );
                let mut stmt = conn.prepare(&sql)?;
                let params: Vec<SqlValue> = related_ids.into_iter().map(SqlValue::Integer).collect();
                let mut map = HashMap::new();
                for row in stmt.query_map(params_from_iter(params), |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, Option<i64>>(1)?))
                })? {
                    let (local_id, ext_opt) = row?;
                    if let Some(ext) = ext_opt {
                        map.insert(ext, local_id);
                    }
                }
                Ok(map)
            })
            .await
        {
            Ok(m) => m,
            Err(err) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "error": "No se pudo consultar la ficha vinculada.", "details": err.to_string() })),
                )
                    .into_response();
            }
        }
    };

    if let Some(relations) = anime.get_mut("relations").and_then(Value::as_array_mut) {
        for rel in relations.iter_mut() {
            let local_id = rel
                .get("related_external_id")
                .and_then(Value::as_i64)
                .and_then(|ext| local_map.get(&ext).copied());
            if let Some(obj) = rel.as_object_mut() {
                obj.insert(
                    "local_anime_id".to_string(),
                    local_id.map(Value::from).unwrap_or(Value::Null),
                );
            }
        }
    }

    let settings = get_effective_translation_settings(&state.db.db_dir);
    let decorated = decorate_anime_with_spanish_translation(
        &state.db,
        &state.no_redirect_http_client,
        &settings,
        anime,
    )
    .await;
    (StatusCode::OK, Json(decorated)).into_response()
}
