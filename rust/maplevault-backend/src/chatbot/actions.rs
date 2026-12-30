use chrono::{Datelike, Utc};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::time::Instant;

use crate::chatbot::sanitize::{mask_sensitive_data, sanitize_plain_text};
use crate::chatbot::{is_allowed_chatbot_action, requires_chatbot_confirmation};
use crate::db::Database;
use crate::routes::common::save_normalized_anime_to_local;
use crate::scraping::anilist::search_anilist;
use crate::AppState;

const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;
const MAX_ROTATED_LOGS: usize = 3;
const VALID_WATCH_STATUSES: &[&str] = &["watching", "plan_to_watch", "completed", "dropped", "on_hold"];

fn rotate_bot_log_if_needed(log_file: &Path) {
    let Ok(meta) = fs::metadata(log_file) else {
        return;
    };
    if meta.len() < MAX_LOG_BYTES {
        return;
    }
    for idx in (1..=MAX_ROTATED_LOGS).rev() {
        let src = if idx == 1 {
            log_file.to_path_buf()
        } else {
            log_file.with_file_name(format!("bot_actions.log.{}", idx - 1))
        };
        let dst = log_file.with_file_name(format!("bot_actions.log.{idx}"));
        let _ = fs::remove_file(&dst);
        let _ = fs::rename(&src, &dst);
    }
}

pub fn log_bot_action(db_dir: &Path, action: &str, data: &Value, result: &str) {
    let log_file = db_dir.join("bot_actions.log");
    let _ = fs::create_dir_all(db_dir);
    rotate_bot_log_if_needed(&log_file);
    let entry = format!(
        "[{}] ACTION: {} | DATA: {} | RESULT: {}\n",
        Utc::now().to_rfc3339(),
        action,
        mask_sensitive_data(data),
        result
    );
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&log_file) {
        let _ = f.write_all(entry.as_bytes());
    }
}

pub async fn audit_action_execution(
    db: &Database,
    action_type: &str,
    action_data: &Value,
    execution_status: &str,
    execution_result: &str,
    latency_ms: i64,
    error_message: &str,
) {
    let prompt = format!("[execute-action:{action_type}]");
    let masked = mask_sensitive_data(action_data);
    let raw_parsed = json!({ "actionType": action_type, "actionData": masked }).to_string();
    let tool = action_type.to_string();
    let req_conf: i64 = if requires_chatbot_confirmation(action_type) { 1 } else { 0 };
    let status = execution_status.to_string();
    let result = execution_result.to_string();
    let err = error_message.to_string();

    let _ = db
        .run(move |conn| {
            conn.execute(
                "INSERT INTO assistant_prompt_runs (
                    user_prompt, model_response_raw, model_response_parsed,
                    detected_intent, nlp_engine, selected_tool, tool_params,
                    requires_confirmation, execution_status, execution_result,
                    latency_ms, error_message
                 ) VALUES (?1, '', ?2, 'ACTION_EXECUTION', 'system', ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![prompt, raw_parsed, tool, masked, req_conf, status, result, latency_ms, err],
            )?;
            Ok(())
        })
        .await;
}

fn sanitize_anime_for_insert(data: &Value) -> Value {
    let title = data
        .get("title")
        .and_then(Value::as_str)
        .map(sanitize_plain_text)
        .unwrap_or_default();
    let season_raw = data.get("season").and_then(Value::as_str).unwrap_or("unknown");
    let season = if matches!(season_raw, "winter" | "spring" | "summer" | "fall") {
        season_raw
    } else {
        "unknown"
    };
    let genres: Vec<Value> = data
        .get("genres")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .take(20)
                .map(|g| Value::String(sanitize_plain_text(g).chars().take(100).collect()))
                .filter(|v| v.as_str().map(|s| !s.is_empty()).unwrap_or(false))
                .collect()
        })
        .unwrap_or_else(|| vec![Value::String("Action".to_string())]);

    json!({
        "external_id": data.get("external_id").cloned().unwrap_or(Value::Null),
        "source": data.get("source").and_then(Value::as_str).unwrap_or("Chatbot"),
        "title": title.chars().take(500).collect::<String>(),
        "title_romaji": sanitize_plain_text(data.get("title_romaji").and_then(Value::as_str).unwrap_or(&title)),
        "title_english": sanitize_plain_text(data.get("title_english").and_then(Value::as_str).unwrap_or(&title)),
        "title_japanese": sanitize_plain_text(data.get("title_japanese").and_then(Value::as_str).unwrap_or("")),
        "synopsis": data.get("synopsis_original").or_else(|| data.get("synopsis")).and_then(Value::as_str).unwrap_or("Importado a través del asistente Maple.").chars().take(5000).collect::<String>(),
        "year": data.get("year").and_then(Value::as_i64).unwrap_or_else(|| Utc::now().year() as i64),
        "season": season,
        "status": data.get("status").and_then(Value::as_str).unwrap_or("unknown").chars().take(50).collect::<String>(),
        "type": data.get("type").and_then(Value::as_str).unwrap_or("tv").chars().take(50).collect::<String>(),
        "episodes": data.get("episodes").and_then(Value::as_i64).unwrap_or(12).clamp(0, 10000),
        "duration": data.get("duration").and_then(Value::as_i64).unwrap_or(24).clamp(0, 300),
        "score": data.get("score").and_then(Value::as_f64).unwrap_or(0.0).clamp(0.0, 10.0),
        "popularity": data.get("popularity").and_then(Value::as_i64).unwrap_or(1000),
        "cover_image": data.get("cover_image").and_then(Value::as_str).unwrap_or("").chars().take(1000).collect::<String>(),
        "banner_image": data.get("banner_image").and_then(Value::as_str).unwrap_or("").chars().take(1000).collect::<String>(),
        "studio": sanitize_plain_text(data.get("studio").and_then(Value::as_str).unwrap_or("Desconocido")).chars().take(200).collect::<String>(),
        "source_material": sanitize_plain_text(data.get("source_material").and_then(Value::as_str).unwrap_or("manga")).chars().take(100).collect::<String>(),
        "genres": genres
    })
}

pub async fn execute_chatbot_action(
    state: &AppState,
    action_type: &str,
    caller_data: Value,
    confirm_token: Option<&str>,
) -> String {
    let started = Instant::now();
    let complete = |status: &'static str, msg: String, audited: Value, err: String| async move {
        let elapsed = started.elapsed().as_millis() as i64;
        audit_action_execution(&state.db, action_type, &audited, status, &msg, elapsed, &err).await;
        msg
    };

    if !is_allowed_chatbot_action(action_type) {
        log_bot_action(&state.db.db_dir, action_type, &json!({}), "REJECTED: Unknown action type");
        return complete("REJECTED", "Acción no reconocida.".to_string(), json!({}), String::new()).await;
    }

    let action_data = if requires_chatbot_confirmation(action_type) {
        let Some(token) = confirm_token.map(str::trim).filter(|s| !s.is_empty()) else {
            log_bot_action(&state.db.db_dir, action_type, &caller_data, "REJECTED: No token provided");
            return complete(
                "REJECTED",
                "Esta acción requiere una confirmación válida del sistema. Por favor, inicia la acción nuevamente desde el chat.".to_string(),
                caller_data,
                String::new(),
            )
            .await;
        };
        match state.confirmations.consume(token, action_type) {
            Ok(pending) => pending.data,
            Err(reason) => {
                let is_mismatch = reason.contains("no coincide");
                log_bot_action(
                    &state.db.db_dir,
                    action_type,
                    &caller_data,
                    if is_mismatch {
                        "REJECTED: Action type mismatch"
                    } else {
                        "REJECTED: Token expired or invalid"
                    },
                );
                let msg = if is_mismatch {
                    "La acción solicitada no coincide con la confirmación pendiente. Acción cancelada."
                } else {
                    "El token de confirmación ha expirado o no es válido. La acción fue cancelada por seguridad. Puedes iniciar la solicitud nuevamente."
                };
                return complete("REJECTED", msg.to_string(), caller_data, String::new()).await;
            }
        }
    } else {
        caller_data
    };

    let outcome: Result<(&'static str, String, Value), String> = match action_type {
        "add_anime" => {
            let title_opt = action_data.get("title").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
            if title_opt.is_none() {
                Ok(("REJECTED", "No se pudo importar el anime: datos incompletos.".to_string(), action_data.clone()))
            } else {
                let sanitized = sanitize_anime_for_insert(&action_data);
                let title = sanitized["title"].as_str().unwrap_or("").to_string();
                let requested_status = match action_data.get("watch_status").and_then(Value::as_str) {
                    Some(s @ ("watching" | "plan_to_watch" | "completed" | "dropped")) => s.to_string(),
                    _ => "plan_to_watch".to_string(),
                };
                let status_clone = requested_status.clone();
                state
                    .db
                    .with_transaction(move |conn| {
                        let source = sanitized.get("source").and_then(Value::as_str).unwrap_or("Chatbot");
                        let local_id = save_normalized_anime_to_local(conn, &sanitized, source)?;
                        conn.execute(
                            "INSERT OR IGNORE INTO user_list (anime_id, watch_status, favorite, user_score, episodes_watched) VALUES (?1, ?2, 0, 0, 0)",
                            params![local_id, status_clone],
                        )?;
                        Ok(())
                    })
                    .await
                    .map_err(|e| e.to_string())
                    .map(|_| {
                        let audited = json!({ "title": title, "watch_status": requested_status });
                        log_bot_action(&state.db.db_dir, "add_anime", &json!({ "title": title }), "SUCCESS");
                        ("SUCCESS", format!("Listo. **{title}** fue agregado a tu biblioteca como \"{requested_status}\"."), audited)
                    })
            }
        }
        "resolve_duplicates" => {
            let title = action_data.get("title").and_then(Value::as_str).unwrap_or("").chars().take(500).collect::<String>();
            if title.is_empty() {
                Ok(("REJECTED", "No se especificó el título para resolver duplicados.".to_string(), action_data.clone()))
            } else {
                let t_clone = title.clone();
                state
                    .db
                    .with_transaction(move |conn| {
                        let mut stmt = conn.prepare("SELECT id FROM anime WHERE title = ?1 ORDER BY id ASC")?;
                        let ids: Vec<i64> = stmt.query_map(params![t_clone], |r| r.get(0))?.collect::<Result<Vec<_>, _>>()?;
                        let mut deleted = 0usize;
                        for id in ids.into_iter().skip(1) {
                            conn.execute("DELETE FROM anime WHERE id = ?1", params![id])?;
                            conn.execute("DELETE FROM user_list WHERE anime_id = ?1", params![id])?;
                            conn.execute("DELETE FROM watched_episodes WHERE anime_id = ?1", params![id])?;
                            deleted += 1;
                        }
                        Ok(deleted)
                    })
                    .await
                    .map_err(|e| e.to_string())
                    .map(|deleted| {
                        if deleted > 0 {
                            let audited = json!({ "title": title, "deletedCount": deleted });
                            log_bot_action(&state.db.db_dir, "resolve_duplicates", &audited, "SUCCESS");
                            ("SUCCESS", format!("Duplicados resueltos para **{title}**. Se eliminaron {deleted} registro(s) redundante(s)."), audited)
                        } else {
                            ("SUCCESS", format!("No se encontraron duplicados para **{title}**."), json!({ "title": title }))
                        }
                    })
            }
        }
        "delete_anime" => {
            let anime_id = action_data.get("animeId").and_then(Value::as_i64).unwrap_or(0);
            if anime_id <= 0 {
                Ok(("REJECTED", "ID de anime no válido para eliminar.".to_string(), action_data.clone()))
            } else {
                state
                    .db
                    .with_transaction(move |conn| {
                        let title: Option<String> = conn
                            .query_row("SELECT title FROM anime WHERE id = ?1", params![anime_id], |r| r.get(0))
                            .optional()?;
                        let Some(t) = title else { return Ok(None) };
                        conn.execute("DELETE FROM anime WHERE id = ?1", params![anime_id])?;
                        conn.execute("DELETE FROM user_list WHERE anime_id = ?1", params![anime_id])?;
                        conn.execute("DELETE FROM watched_episodes WHERE anime_id = ?1", params![anime_id])?;
                        Ok(Some(t))
                    })
                    .await
                    .map_err(|e| e.to_string())
                    .map(|res| match res {
                        Some(title) => {
                            log_bot_action(&state.db.db_dir, "delete_anime", &json!({ "title": title }), "SUCCESS");
                            ("SUCCESS", format!("El anime **{title}** ha sido eliminado permanentemente de tu biblioteca local."), json!({ "animeId": anime_id, "title": title }))
                        }
                        None => ("REJECTED", "El anime especificado no existe.".to_string(), action_data.clone()),
                    })
            }
        }
        "mark_watched" => {
            let anime_id = action_data.get("animeId").and_then(Value::as_i64).unwrap_or(0);
            let ep_num = action_data.get("episodeNumber").and_then(Value::as_i64).unwrap_or(0);
            let watched = action_data.get("watched").and_then(Value::as_bool).unwrap_or(false);
            if anime_id <= 0 || ep_num <= 0 {
                Ok(("REJECTED", "No se pudo actualizar el episodio: ID de anime o número de capítulo inválido.".to_string(), action_data.clone()))
            } else {
                state
                    .db
                    .with_transaction(move |conn| {
                        let title: Option<String> = conn
                            .query_row("SELECT title FROM anime WHERE id = ?1", params![anime_id], |r| r.get(0))
                            .optional()?;
                        let Some(t) = title else { return Ok(None) };
                        if watched {
                            conn.execute("INSERT OR IGNORE INTO watched_episodes (anime_id, episode_number) VALUES (?1, ?2)", params![anime_id, ep_num])?;
                        } else {
                            conn.execute("DELETE FROM watched_episodes WHERE anime_id = ?1 AND episode_number = ?2", params![anime_id, ep_num])?;
                        }
                        let cnt: i64 = conn.query_row("SELECT COUNT(*) FROM watched_episodes WHERE anime_id = ?1", params![anime_id], |r| r.get(0))?;
                        conn.execute("UPDATE user_list SET episodes_watched = ?1, updated_at = CURRENT_TIMESTAMP WHERE anime_id = ?2", params![cnt, anime_id])?;
                        Ok(Some(t))
                    })
                    .await
                    .map_err(|e| e.to_string())
                    .map(|res| match res {
                        Some(title) => {
                            let audited = json!({ "title": title, "episodeNumber": ep_num, "watched": watched });
                            log_bot_action(&state.db.db_dir, "mark_watched", &audited, "SUCCESS");
                            let lbl = if watched { "visto" } else { "no visto" };
                            ("SUCCESS", format!("Listo. He marcado el **Capítulo {ep_num}** de **{title}** como {lbl}."), audited)
                        }
                        None => ("REJECTED", "El anime especificado no existe.".to_string(), action_data.clone()),
                    })
            }
        }
        "mark_all_watched" => {
            let today = Utc::now().format("%Y-%m-%d").to_string();
            state
                .db
                .with_transaction(move |conn| {
                    let mut stmt = conn.prepare(
                        "SELECT ul.anime_id, COALESCE(a.episodes, 0) FROM user_list ul JOIN anime a ON ul.anime_id = a.id WHERE ul.watch_status IN ('watching', 'plan_to_watch')",
                    )?;
                    let rows: Vec<(i64, i64)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<Vec<_>, _>>()?;
                    let affected = rows.len();
                    for (anime_id, eps) in rows {
                        let safe_eps = eps.clamp(0, 10000);
                        for ep in 1..=safe_eps {
                            conn.execute("INSERT OR IGNORE INTO watched_episodes (anime_id, episode_number) VALUES (?1, ?2)", params![anime_id, ep])?;
                        }
                        conn.execute(
                            "UPDATE user_list SET watch_status = 'completed', episodes_watched = CASE WHEN ?1 > 0 THEN ?1 ELSE episodes_watched END, completed_at = COALESCE(completed_at, ?2), updated_at = CURRENT_TIMESTAMP WHERE anime_id = ?3",
                            params![safe_eps, today, anime_id],
                        )?;
                    }
                    Ok(affected)
                })
                .await
                .map_err(|e| e.to_string())
                .map(|affected| {
                    let audited = json!({ "affected": affected });
                    log_bot_action(&state.db.db_dir, "mark_all_watched", &audited, "SUCCESS");
                    ("SUCCESS", format!("Listo. Marqué como completadas {affected} series en progreso o pendientes."), audited)
                })
        }
        "batch_update_status" => {
            let mut seen = HashSet::new();
            let anime_ids: Vec<i64> = action_data
                .get("animeIds")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_i64)
                        .filter(|&id| id > 0 && seen.insert(id))
                        .collect()
                })
                .unwrap_or_default();
            let watch_status = action_data.get("status").and_then(Value::as_str).unwrap_or("completed").to_string();
            let mark_eps = action_data.get("markEpisodesWatched").and_then(Value::as_bool).unwrap_or(false);
            if anime_ids.is_empty() {
                Ok(("REJECTED", "No hay series válidas para actualizar por lote.".to_string(), action_data.clone()))
            } else if !VALID_WATCH_STATUSES.contains(&watch_status.as_str()) {
                Ok(("REJECTED", "Estado de reproducción no válido para actualización por lote.".to_string(), action_data.clone()))
            } else {
                let completed_at = if watch_status == "completed" {
                    Some(Utc::now().format("%Y-%m-%d").to_string())
                } else {
                    None
                };
                let ws = watch_status.clone();
                state
                    .db
                    .with_transaction(move |conn| {
                        let mut updated = 0usize;
                        for anime_id in anime_ids {
                            let eps: Option<i64> = conn
                                .query_row("SELECT COALESCE(episodes, 0) FROM anime WHERE id = ?1", params![anime_id], |r| r.get(0))
                                .optional()?;
                            let Some(raw_eps) = eps else {
                                return Err(crate::db::DbError(format!("Anime inexistente: {anime_id}")));
                            };
                            let safe_eps = raw_eps.clamp(0, 10000);
                            if mark_eps && safe_eps > 0 {
                                for ep in 1..=safe_eps {
                                    conn.execute("INSERT OR IGNORE INTO watched_episodes (anime_id, episode_number) VALUES (?1, ?2)", params![anime_id, ep])?;
                                }
                            }
                            conn.execute(
                                "INSERT INTO user_list (anime_id, watch_status, favorite, user_score, episodes_watched, completed_at, updated_at)
                                 VALUES (?1, ?2, 0, 0, ?3, ?4, CURRENT_TIMESTAMP)
                                 ON CONFLICT(anime_id) DO UPDATE SET
                                   watch_status = excluded.watch_status,
                                   episodes_watched = CASE WHEN ?3 > 0 THEN ?3 ELSE user_list.episodes_watched END,
                                   completed_at = CASE WHEN ?4 IS NOT NULL THEN ?4 ELSE user_list.completed_at END,
                                   updated_at = CURRENT_TIMESTAMP",
                                params![anime_id, ws, safe_eps, completed_at],
                            )?;
                            updated += 1;
                        }
                        Ok(updated)
                    })
                    .await
                    .map_err(|e| e.to_string())
                    .map(|updated| {
                        let audited = json!({ "updated": updated, "watchStatus": watch_status });
                        log_bot_action(&state.db.db_dir, "batch_update_status", &audited, "SUCCESS");
                        ("SUCCESS", format!("Listo. Actualicé {updated} serie(s) a estado \"{watch_status}\" en una operación atómica."), audited)
                    })
            }
        }
        "update_status" => {
            let anime_id = action_data.get("animeId").and_then(Value::as_i64).unwrap_or(0);
            let watch_status = action_data.get("watchStatus").and_then(Value::as_str).unwrap_or("").to_string();
            if anime_id <= 0 || watch_status.is_empty() {
                Ok(("REJECTED", "Falta el ID del anime o el estado para actualizar.".to_string(), action_data.clone()))
            } else if !VALID_WATCH_STATUSES.contains(&watch_status.as_str()) {
                Ok(("REJECTED", "Estado de reproducción no válido.".to_string(), action_data.clone()))
            } else {
                let ws = watch_status.clone();
                state
                    .db
                    .run(move |conn| {
                        let title: Option<String> = conn
                            .query_row("SELECT title FROM anime WHERE id = ?1", params![anime_id], |r| r.get(0))
                            .optional()?;
                        let Some(t) = title else { return Ok(None) };
                        conn.execute(
                            "INSERT INTO user_list (anime_id, watch_status, updated_at)
                             VALUES (?1, ?2, CURRENT_TIMESTAMP)
                             ON CONFLICT(anime_id) DO UPDATE SET
                               watch_status = excluded.watch_status,
                               updated_at = CURRENT_TIMESTAMP",
                            params![anime_id, ws],
                        )?;
                        Ok(Some(t))
                    })
                    .await
                    .map_err(|e| e.to_string())
                    .map(|res| match res {
                        Some(title) => {
                            let label = match watch_status.as_str() {
                                "watching" => "Viendo",
                                "plan_to_watch" => "Pendiente",
                                "completed" => "Completado",
                                "dropped" => "Abandonado",
                                _ => "Pausado",
                            };
                            log_bot_action(&state.db.db_dir, "update_status", &json!({ "title": title, "watchStatus": watch_status }), "SUCCESS");
                            ("SUCCESS", format!("He actualizado el estado de **{title}** a **{label}**."), json!({ "animeId": anime_id, "title": title, "watchStatus": watch_status }))
                        }
                        None => ("REJECTED", "El anime especificado no existe.".to_string(), action_data.clone()),
                    })
            }
        }
        "update_score" => {
            let anime_id = action_data.get("animeId").and_then(Value::as_i64).unwrap_or(0);
            let user_score = action_data.get("userScore").and_then(Value::as_f64).unwrap_or(-1.0);
            if anime_id <= 0 || !user_score.is_finite() || !(0.0..=10.0).contains(&user_score) {
                Ok(("REJECTED", "El anime o la calificación no son válidos.".to_string(), action_data.clone()))
            } else {
                state
                    .db
                    .run(move |conn| {
                        let title: Option<String> = conn
                            .query_row("SELECT title FROM anime WHERE id = ?1", params![anime_id], |r| r.get(0))
                            .optional()?;
                        let Some(t) = title else { return Ok(None) };
                        conn.execute(
                            "INSERT INTO user_list (anime_id, watch_status, user_score, updated_at)
                             VALUES (?1, 'plan_to_watch', ?2, CURRENT_TIMESTAMP)
                             ON CONFLICT(anime_id) DO UPDATE SET
                               user_score = excluded.user_score,
                               updated_at = CURRENT_TIMESTAMP",
                            params![anime_id, user_score],
                        )?;
                        Ok(Some(t))
                    })
                    .await
                    .map_err(|e| e.to_string())
                    .map(|res| match res {
                        Some(title) => {
                            let score_disp = if (user_score.fract()).abs() < f64::EPSILON {
                                format!("{}", user_score as i64)
                            } else {
                                format!("{user_score}")
                            };
                            log_bot_action(&state.db.db_dir, "update_score", &json!({ "title": title, "userScore": user_score }), "SUCCESS");
                            ("SUCCESS", format!("Califiqué **{title}** con **{score_disp}/10**."), json!({ "animeId": anime_id, "title": title, "userScore": user_score }))
                        }
                        None => ("REJECTED", "El anime especificado no existe.".to_string(), action_data.clone()),
                    })
            }
        }
        "remove_from_list" => {
            let anime_id = action_data.get("animeId").and_then(Value::as_i64).unwrap_or(0);
            if anime_id <= 0 {
                Ok(("REJECTED", "El anime indicado no es válido.".to_string(), action_data.clone()))
            } else {
                state
                    .db
                    .run(move |conn| {
                        let row: Option<(String, Option<i64>)> = conn
                            .query_row(
                                "SELECT a.title, ul.id FROM anime a LEFT JOIN user_list ul ON ul.anime_id = a.id WHERE a.id = ?1",
                                params![anime_id],
                                |r| Ok((r.get(0)?, r.get(1)?)),
                            )
                            .optional()?;
                        let Some((title, ul_id)) = row else { return Ok(None) };
                        if ul_id.is_some() {
                            conn.execute("DELETE FROM user_list WHERE anime_id = ?1", params![anime_id])?;
                        }
                        Ok(Some((title, ul_id.is_some())))
                    })
                    .await
                    .map_err(|e| e.to_string())
                    .map(|res| match res {
                        Some((title, true)) => {
                            log_bot_action(&state.db.db_dir, "remove_from_list", &json!({ "title": title }), "SUCCESS");
                            ("SUCCESS", format!("Quité **{title}** de tu lista personal. Se conserva en el catálogo local."), json!({ "animeId": anime_id, "title": title }))
                        }
                        Some((title, false)) => {
                            ("SUCCESS", format!("**{title}** no estaba en tu lista personal."), json!({ "animeId": anime_id, "title": title }))
                        }
                        None => ("REJECTED", "El anime especificado no existe.".to_string(), action_data.clone()),
                    })
            }
        }
        "clear_user_list" => {
            state
                .db
                .run(|conn| {
                    let count: i64 = conn.query_row("SELECT COUNT(*) FROM user_list", [], |r| r.get(0))?;
                    conn.execute("DELETE FROM user_list", [])?;
                    Ok(count)
                })
                .await
                .map_err(|e| e.to_string())
                .map(|count| {
                    let audited = json!({ "removed": count });
                    log_bot_action(&state.db.db_dir, "clear_user_list", &audited, "SUCCESS");
                    ("SUCCESS", format!("Limpié tu lista personal ({count} registro(s)). El catálogo local no fue eliminado."), audited)
                })
        }
        "sync_all" => {
            let rows: Vec<String> = state
                .db
                .run(|conn| {
                    let mut stmt = conn.prepare("SELECT title FROM anime ORDER BY updated_at ASC LIMIT 100")?;
                    let rows: Vec<String> = stmt.query_map([], |r| r.get(0))?.collect::<Result<Vec<_>, _>>()?;
                    Ok(rows)
                })
                .await
                .unwrap_or_default();
            match state.chatbot_sync.start(rows.len()) {
                Err(snap) => Ok((
                    "REJECTED",
                    format!("Ya hay una sincronización activa ({}/{} procesados).", snap.processed, snap.total),
                    action_data.clone(),
                )),
                Ok(snap) => {
                    let job_id = snap.id.clone().unwrap_or_default();
                    let requested = rows.len();
                    let bg_state = state.clone();
                    let bg_job_id = job_id.clone();
                    tokio::spawn(async move {
                        for title in rows {
                            if bg_state.chatbot_sync.is_cancellation_requested() {
                                break;
                            }
                            bg_state.chatbot_sync.begin_item(&bg_job_id, &title);
                            let results = search_anilist(&bg_state.db, &bg_state.http_client, &title, 1, 1).await;
                            if let Some(first) = results.into_iter().next() {
                                let sanitized = sanitize_anime_for_insert(&first);
                                let saved = bg_state
                                    .db
                                    .with_transaction(move |conn| save_normalized_anime_to_local(conn, &sanitized, "AniList"))
                                    .await;
                                match saved {
                                    Ok(_) => bg_state.chatbot_sync.record_item(&bg_job_id, &title, "updated"),
                                    Err(e) => {
                                        bg_state.chatbot_sync.record_item(&bg_job_id, &title, "error");
                                        log_bot_action(&bg_state.db.db_dir, "sync_all:item", &json!({ "title": title }), &format!("ERROR: {e}"));
                                    }
                                }
                            } else {
                                bg_state.chatbot_sync.record_item(&bg_job_id, &title, "skipped");
                            }
                        }
                        bg_state.invalidate_caches();
                        bg_state.chatbot_sync.finish(&bg_job_id);
                        let final_snap = bg_state.chatbot_sync.get_snapshot();
                        log_bot_action(
                            &bg_state.db.db_dir,
                            "sync_all:background",
                            &json!({
                                "requested": requested,
                                "processed": final_snap.processed,
                                "updated": final_snap.updated,
                                "errors": final_snap.errors
                            }),
                            if bg_state.chatbot_sync.is_cancellation_requested() { "CANCELLED" } else { "SUCCESS" },
                        );
                    });
                    log_bot_action(&state.db.db_dir, "sync_all", &json!({ "jobId": job_id, "requested": requested }), "STARTED");
                    Ok((
                        "SUCCESS",
                        "La sincronización de metadatos comenzó en segundo plano. Revisaré hasta 100 animes locales usando AniList.".to_string(),
                        action_data.clone(),
                    ))
                }
            }
        }
        _ => Ok(("REJECTED", "Acción no reconocida.".to_string(), action_data.clone())),
    };

    match outcome {
        Ok((status, msg, audited)) => {
            if status == "SUCCESS" {
                state.invalidate_caches();
            }
            complete(status, msg, audited, String::new()).await
        }
        Err(err) => {
            log_bot_action(&state.db.db_dir, action_type, &json!({}), &format!("ERROR: {err}"));
            complete(
                "ERROR",
                "Ocurrió un error al realizar la acción. Por favor, intenta de nuevo.".to_string(),
                action_data,
                err,
            )
            .await
        }
    }
}
