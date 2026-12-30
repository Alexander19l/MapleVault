use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post, put},
    Json, Router,
};
use chrono::{Datelike, Utc};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};

use crate::routes::common::{parse_positive_id, row_to_json};
use crate::scraping::anilist::sync_season_from_anilist;
use crate::scraping::jobs::{
    persist_anime_batch, run_massive_year_sync, MASSIVE_SYNC_MIN_DELAY_MS, SCRAPING_SEASONS,
};
use crate::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/scraping/sync-season", post(sync_season))
        .route("/scraping/sync-years", post(sync_years))
        .route("/scraping/status", get(scraping_status))
        .route("/scraping/logs", get(scraping_logs))
        .route("/scraping/sources", get(scraping_sources))
        .route("/scraping/sources/:id", put(update_scraping_source))
}

async fn get_source_rate_limit(state: &AppState, name: &str, fallback_ms: u64) -> u64 {
    let n = name.to_string();
    state
        .db
        .run(move |conn| {
            let rl: Option<i64> = conn
                .query_row(
                    "SELECT rate_limit FROM sources WHERE name = ?1 AND enabled = 1",
                    params![n],
                    |r| r.get(0),
                )
                .optional()?;
            Ok(rl)
        })
        .await
        .ok()
        .flatten()
        .filter(|&v| v > 0)
        .map(|v| v as u64)
        .unwrap_or(fallback_ms)
}

async fn sync_season(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    let year_opt = body
        .get("year")
        .and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())));
    let season_opt = body
        .get("season")
        .and_then(Value::as_str)
        .map(|s| s.to_lowercase());
    let (Some(year), Some(season)) = (year_opt, season_opt) else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "year y season son requeridos" }))).into_response();
    };
    let current_year = Utc::now().year() as i64;
    if year < 1970 || year > current_year + 1 || !SCRAPING_SEASONS.contains(&season.as_str()) {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Año o temporada no válidos." }))).into_response();
    }
    if state.scraping_jobs.is_running() {
        return (
            StatusCode::CONFLICT,
            Json(json!({ "error": "Ya hay una sincronización en curso.", "job": state.scraping_jobs.get_status() })),
        )
            .into_response();
    }

    let delay_ms = get_source_rate_limit(&state, "AniList API", MASSIVE_SYNC_MIN_DELAY_MS)
        .await
        .max(MASSIVE_SYNC_MIN_DELAY_MS);
    if state.scraping_jobs.start_season(year, &season, delay_ms).is_err() {
        return (
            StatusCode::CONFLICT,
            Json(json!({ "error": "Ya hay una sincronización en curso.", "job": state.scraping_jobs.get_status() })),
        )
            .into_response();
    }
    state.scraping_jobs.season_started(year, &season);

    match sync_season_from_anilist(&state.db, &state.no_redirect_http_client, year, &season, delay_ms, 3).await {
        Ok(items) => match persist_anime_batch(&state.db, items).await {
            Ok(saved) => {
                state.invalidate_caches();
                state.scraping_jobs.season_completed(year, &season, saved);
                state.scraping_jobs.complete(Some(saved));
                (
                    StatusCode::OK,
                    Json(json!({
                        "message": format!("Sincronización completada. Se añadieron o actualizaron {saved} animes."),
                        "count": saved,
                        "job": state.scraping_jobs.get_status()
                    })),
                )
                    .into_response()
            }
            Err(err) => {
                state.scraping_jobs.fail(&err);
                (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": err }))).into_response()
            }
        },
        Err(err) => {
            state.scraping_jobs.fail(&err);
            (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": err }))).into_response()
        }
    }
}

async fn sync_years(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    let start_opt = body
        .get("startYear")
        .and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())));
    let Some(start_year) = start_opt else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "El año de inicio (startYear) es requerido." }))).into_response();
    };
    let current_year = Utc::now().year() as i64;
    if start_year < 1970 || start_year > current_year {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Año de inicio no válido." }))).into_response();
    }
    if state.scraping_jobs.is_running() {
        return (
            StatusCode::CONFLICT,
            Json(json!({ "error": "Ya hay una sincronización en curso.", "job": state.scraping_jobs.get_status() })),
        )
            .into_response();
    }

    let delay_ms = get_source_rate_limit(&state, "AniList API", MASSIVE_SYNC_MIN_DELAY_MS)
        .await
        .max(MASSIVE_SYNC_MIN_DELAY_MS);
    let Ok(job) = state.scraping_jobs.start_massive(start_year, current_year, delay_ms) else {
        return (
            StatusCode::CONFLICT,
            Json(json!({ "error": "Ya hay una sincronización en curso.", "job": state.scraping_jobs.get_status() })),
        )
            .into_response();
    };

    let state_bg = state.clone();
    tokio::spawn(async move {
        let cache_state = state_bg.clone();
        run_massive_year_sync(
            state_bg.db,
            state_bg.no_redirect_http_client,
            state_bg.scraping_jobs,
            move || cache_state.invalidate_caches(),
            start_year,
            current_year,
            delay_ms,
        )
        .await;
    });

    (
        StatusCode::OK,
        Json(json!({
            "message": format!("Scraping masivo iniciado desde {start_year} hasta {current_year} con un intervalo mínimo de {delay_ms} ms."),
            "job": job
        })),
    )
        .into_response()
}

async fn scraping_status(State(state): State<AppState>) -> Response {
    (StatusCode::OK, Json(json!(state.scraping_jobs.get_status()))).into_response()
}

async fn scraping_logs(State(state): State<AppState>) -> Response {
    match state
        .db
        .run(|conn| {
            let mut stmt = conn.prepare("SELECT * FROM scraping_logs ORDER BY id DESC LIMIT 50")?;
            let rows: Vec<Value> = stmt.query_map([], row_to_json)?.collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .await
    {
        Ok(rows) => (StatusCode::OK, Json(json!(rows))).into_response(),
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

async fn scraping_sources(State(state): State<AppState>) -> Response {
    match state
        .db
        .run(|conn| {
            let mut stmt = conn.prepare("SELECT * FROM sources")?;
            let rows: Vec<Value> = stmt.query_map([], row_to_json)?.collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .await
    {
        Ok(rows) => (StatusCode::OK, Json(json!(rows))).into_response(),
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

async fn update_scraping_source(
    State(state): State<AppState>,
    Path(raw_id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let Some(id) = parse_positive_id(&raw_id) else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "ID inválido." }))).into_response();
    };
    let rate_limit = body
        .get("rate_limit")
        .and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
        .unwrap_or(0);
    if !(250..=60000).contains(&rate_limit) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "rate_limit debe ser un entero entre 250 y 60000 ms." })),
        )
            .into_response();
    }
    let enabled = body
        .get("enabled")
        .and_then(|v| v.as_bool().or_else(|| v.as_i64().map(|n| n != 0)))
        .unwrap_or(false);

    match state
        .db
        .run(move |conn| {
            conn.execute(
                "UPDATE sources SET enabled = ?1, rate_limit = ?2, last_sync = CURRENT_TIMESTAMP WHERE id = ?3",
                params![if enabled { 1 } else { 0 }, rate_limit, id],
            )?;
            Ok(())
        })
        .await
    {
        Ok(()) => (StatusCode::OK, Json(json!({ "message": "Fuente actualizada con éxito" }))).into_response(),
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}
