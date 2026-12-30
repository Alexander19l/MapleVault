use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::post,
    Json, Router,
};
use chrono::Utc;
use rusqlite::params;
use serde_json::{json, Value};

use crate::routes::common::{
    opt_i64, row_to_json, row_to_json_with_genres, save_normalized_anime_to_local, str_field,
};
use crate::validators::{validate_anime_payload, validate_payload_size, validate_user_list_input};
use crate::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/settings/export", post(export_data))
        .route("/settings/import", post(import_data))
}

async fn export_data(State(state): State<AppState>) -> Response {
    let res = state
        .db
        .run(|conn| {
            let mut a_stmt = conn.prepare(
                "SELECT a.*, GROUP_CONCAT(DISTINCT g.name) as genres_joined
                 FROM anime a
                 LEFT JOIN anime_genres ag ON a.id = ag.anime_id
                 LEFT JOIN genres g ON ag.genre_id = g.id
                 GROUP BY a.id
                 ORDER BY a.id ASC",
            )?;
            let animes: Vec<Value> = a_stmt
                .query_map([], row_to_json_with_genres)?
                .collect::<Result<Vec<_>, _>>()?;

            let mut u_stmt = conn.prepare("SELECT * FROM user_list")?;
            let user_list: Vec<Value> = u_stmt
                .query_map([], row_to_json)?
                .collect::<Result<Vec<_>, _>>()?;

            Ok(json!({
                "version": "1.0.0",
                "exportedAt": Utc::now().to_rfc3339(),
                "animes": animes,
                "userList": user_list
            }))
        })
        .await;

    match res {
        Ok(payload) => (StatusCode::OK, Json(payload)).into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn import_data(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    if !validate_payload_size(&body) {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({ "error": "El cuerpo de la petición supera el tamaño permitido." })),
        )
            .into_response();
    }

    let Some(animes) = body.get("animes").and_then(Value::as_array).cloned() else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Formato de importación inválido." })),
        )
            .into_response();
    };
    let user_list = body
        .get("userList")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let res = state
        .db
        .with_transaction(move |conn| {
            let mut imported_animes = 0usize;
            let mut imported_user_items = 0usize;

            for anime in &animes {
                let Ok(safe_anime) = validate_anime_payload(anime) else {
                    continue;
                };
                let old_id = anime.get("id");
                let mut normalized = safe_anime.clone();
                if let Some(obj) = normalized.as_object_mut() {
                    if obj.get("external_id").is_none() || obj["external_id"].is_null() {
                        if let Some(oid) = old_id {
                            obj.insert("external_id".to_string(), oid.clone());
                        }
                    }
                }
                let anime_id = save_normalized_anime_to_local(conn, &normalized, "Import")?;
                imported_animes += 1;

                let matching_item = old_id.and_then(|oid| {
                    user_list
                        .iter()
                        .find(|item| item.get("anime_id") == Some(oid))
                });
                let Some(user_item) = matching_item else {
                    continue;
                };
                let mut candidate = user_item.clone();
                if let Some(obj) = candidate.as_object_mut() {
                    obj.insert("anime_id".to_string(), json!(anime_id));
                }
                if validate_user_list_input(&candidate, true).is_err() {
                    continue;
                }
                let watch_status = str_field(user_item, "watch_status", "plan_to_watch");
                let favorite = user_item
                    .get("favorite")
                    .and_then(|v| v.as_i64().or_else(|| v.as_bool().map(i64::from)))
                    .unwrap_or(0);
                let user_score = opt_i64(user_item, "user_score").unwrap_or(0);
                let episodes_watched = opt_i64(user_item, "episodes_watched").unwrap_or(0);
                let notes = str_field(user_item, "notes", "");
                let started_at = user_item
                    .get("started_at")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let completed_at = user_item
                    .get("completed_at")
                    .and_then(Value::as_str)
                    .map(str::to_string);

                conn.execute(
                    "INSERT INTO user_list (anime_id, watch_status, favorite, user_score, episodes_watched, notes, started_at, completed_at)
                     VALUES (?1,?2,?3,?4,?5,?6,?7,?8)
                     ON CONFLICT(anime_id) DO UPDATE SET
                       watch_status=excluded.watch_status,
                       favorite=excluded.favorite,
                       user_score=excluded.user_score,
                       episodes_watched=excluded.episodes_watched,
                       notes=excluded.notes,
                       started_at=excluded.started_at,
                       completed_at=excluded.completed_at,
                       updated_at=CURRENT_TIMESTAMP",
                    params![
                        anime_id,
                        watch_status,
                        favorite,
                        user_score,
                        episodes_watched,
                        notes,
                        started_at,
                        completed_at
                    ],
                )?;
                imported_user_items += 1;
            }

            Ok((imported_animes, imported_user_items))
        })
        .await;

    match res {
        Ok((imported_animes, imported_user_items)) => {
            state.invalidate_caches();
            (
                StatusCode::OK,
                Json(json!({
                    "message": format!(
                        "Importación completada. Se importaron {imported_animes} animes y {imported_user_items} elementos de lista."
                    )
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
