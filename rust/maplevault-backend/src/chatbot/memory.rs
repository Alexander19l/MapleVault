use chrono::{DateTime, Utc};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Map, Value};
use std::fs;
use std::path::PathBuf;

use crate::db::Database;

pub const LAST_SEARCH_TTL_MS: i64 = 30 * 60 * 1000;
pub const CATALOG_CURSOR_TTL_MS: i64 = 30 * 60 * 1000;
pub const PAGED_RESULTS_TTL_MS: i64 = 30 * 60 * 1000;
pub const RECENT_RECOMMENDATIONS_TTL_MS: i64 = 6 * 60 * 60 * 1000;

fn soul_path(db: &Database) -> PathBuf {
    db.db_dir.join("user_soul.json")
}

fn normalize_memory_value(value: &str) -> String {
    value
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn normalize_title_key(value: &str) -> String {
    let folded = normalize_memory_value(value);
    let mut out = String::with_capacity(folded.len());
    let mut prev_space = false;
    for ch in folded.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            prev_space = false;
        } else if !prev_space && !out.is_empty() {
            out.push(' ');
            prev_space = true;
        }
    }
    out.trim().to_string()
}

pub async fn set_assistant_memory(
    db: &Database,
    key: &str,
    value: &Value,
    category: &str,
    source: &str,
    confidence: i64,
) -> Result<(), crate::db::DbError> {
    let k = key.to_string();
    let v = serde_json::to_string(value).unwrap_or_else(|_| "null".to_string());
    let cat = category.to_string();
    let src = source.to_string();
    db.run(move |conn| {
        conn.execute(
            "INSERT INTO assistant_memory (key, value, category, source, confidence, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, CURRENT_TIMESTAMP)
             ON CONFLICT(key) DO UPDATE SET
               value = excluded.value,
               category = excluded.category,
               source = excluded.source,
               confidence = excluded.confidence,
               updated_at = CURRENT_TIMESTAMP",
            params![k, v, cat, src, confidence],
        )?;
        Ok(())
    })
    .await
}

pub async fn get_assistant_memory(db: &Database, key: &str) -> Option<Value> {
    let k = key.to_string();
    let raw: Option<String> = db
        .run(move |conn| {
            conn.query_row(
                "SELECT value FROM assistant_memory WHERE key = ?1",
                params![k],
                |r| r.get(0),
            )
            .optional()
            .map_err(Into::into)
        })
        .await
        .ok()
        .flatten();
    raw.and_then(|s| serde_json::from_str::<Value>(&s).ok())
}

pub async fn delete_assistant_memory(db: &Database, key: &str) {
    let k = key.to_string();
    let _ = db
        .run(move |conn| {
            conn.execute("DELETE FROM assistant_memory WHERE key = ?1", params![k])?;
            Ok(())
        })
        .await;
}

pub async fn clear_all_memory(db: &Database) -> Result<(), crate::db::DbError> {
    db.run(|conn| {
        conn.execute("DELETE FROM assistant_memory", [])?;
        Ok(())
    })
    .await?;
    let path = soul_path(db);
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    Ok(())
}

fn is_fresh(value: &Value, ttl_ms: i64) -> bool {
    let Some(created_at) = value.get("createdAt").and_then(Value::as_str) else {
        return false;
    };
    let Ok(dt) = DateTime::parse_from_rfc3339(created_at) else {
        return false;
    };
    let age = (Utc::now() - dt.with_timezone(&Utc)).num_milliseconds();
    (0..=ttl_ms).contains(&age)
}

pub async fn remember_intent_run(db: &Database, intent: &str, entities: &Value) {
    let entry = json!({
        "intent": intent,
        "entities": entities,
        "at": Utc::now().to_rfc3339()
    });
    let _ = set_assistant_memory(db, "last_intent", &entry, "context", "system", 80).await;
}

// =========================================================================
// Context Cursors (TTL-guarded)
// =========================================================================

pub async fn set_last_search_context(db: &Database, items: &[Value]) {
    let payload = json!({
        "createdAt": Utc::now().to_rfc3339(),
        "items": items.iter().take(32).cloned().collect::<Vec<_>>()
    });
    let _ = set_assistant_memory(db, "last_search_results", &payload, "context", "system", 90).await;
}

pub async fn get_last_search_context(db: &Database) -> Vec<Value> {
    let Some(val) = get_assistant_memory(db, "last_search_results").await else {
        return Vec::new();
    };
    if !is_fresh(&val, LAST_SEARCH_TTL_MS) {
        return Vec::new();
    }
    val.get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

pub async fn set_catalog_cursor(db: &Database, offset: usize, page_size: usize, total: usize, status: Option<&str>, genres: &[String]) {
    let payload = json!({
        "createdAt": Utc::now().to_rfc3339(),
        "offset": offset,
        "pageSize": page_size,
        "total": total,
        "filters": {
            "status": status,
            "genres": genres
        }
    });
    let _ = set_assistant_memory(db, "catalog_cursor", &payload, "context", "system", 90).await;
}

pub async fn get_catalog_cursor(db: &Database) -> Option<Value> {
    let val = get_assistant_memory(db, "catalog_cursor").await?;
    is_fresh(&val, CATALOG_CURSOR_TTL_MS).then_some(val)
}

pub async fn set_paged_results_cursor(
    db: &Database,
    mode: &str,
    label: &str,
    offset: usize,
    page_size: usize,
    items: &[Value],
    next_prompt: &str,
) {
    let payload = json!({
        "createdAt": Utc::now().to_rfc3339(),
        "mode": mode,
        "label": label,
        "offset": offset,
        "pageSize": page_size,
        "total": items.len(),
        "items": items,
        "nextPrompt": next_prompt
    });
    let _ = set_assistant_memory(db, "paged_results_cursor", &payload, "context", "system", 90).await;
}

pub async fn get_paged_results_cursor(db: &Database) -> Option<Value> {
    let val = get_assistant_memory(db, "paged_results_cursor").await?;
    is_fresh(&val, PAGED_RESULTS_TTL_MS).then_some(val)
}

pub async fn clear_paged_results_cursor(db: &Database) {
    delete_assistant_memory(db, "paged_results_cursor").await;
}

pub async fn remember_recommended_anime(db: &Database, items: &[Value]) {
    let mut existing = get_recent_recommended_anime(db).await;
    let now = Utc::now().to_rfc3339();
    for item in items.iter().take(12) {
        let Some(title) = item.get("title").and_then(Value::as_str) else { continue };
        let key = normalize_title_key(title);
        if key.is_empty() || existing.iter().any(|e| e.get("titleKey").and_then(Value::as_str) == Some(&key)) {
            continue;
        }
        existing.push(json!({
            "id": item.get("id").cloned().unwrap_or(Value::Null),
            "title": title,
            "titleKey": key,
            "createdAt": now
        }));
    }
    if existing.len() > 60 {
        let drain = existing.len() - 60;
        existing.drain(0..drain);
    }
    let payload = json!({
        "createdAt": now,
        "items": existing
    });
    let _ = set_assistant_memory(db, "recent_recommended_anime", &payload, "context", "system", 80).await;
}

pub async fn get_recent_recommended_anime(db: &Database) -> Vec<Value> {
    let Some(val) = get_assistant_memory(db, "recent_recommended_anime").await else {
        return Vec::new();
    };
    if !is_fresh(&val, RECENT_RECOMMENDATIONS_TTL_MS) {
        return Vec::new();
    }
    val.get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

// =========================================================================
// User Preference Memory
// =========================================================================

pub async fn add_memory_list_value(db: &Database, key: &str, value: &str) {
    let normalized = normalize_memory_value(value);
    if normalized.is_empty() {
        return;
    }
    let mut list = get_string_list_memory(db, key).await;
    if !list.contains(&normalized) {
        list.push(normalized);
        let _ = set_assistant_memory(db, key, &json!(list), "preferences", "user_interaction", 100).await;
    }
}

pub async fn add_anime_feedback(db: &Database, key: &str, anime: &Value) -> Option<Value> {
    let title = anime.get("title").and_then(Value::as_str)?.trim().to_string();
    let title_key = normalize_title_key(&title);
    if title_key.is_empty() {
        return None;
    }
    let mut items = get_assistant_memory(db, key)
        .await
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();
    let entry = json!({
        "id": anime.get("id").cloned().unwrap_or(Value::Null),
        "external_id": anime.get("external_id").cloned().unwrap_or(Value::Null),
        "source": anime.get("source").cloned().unwrap_or(Value::Null),
        "title": title,
        "titleKey": title_key,
        "createdAt": Utc::now().to_rfc3339()
    });
    if !items.iter().any(|i| i.get("titleKey").and_then(Value::as_str) == Some(&title_key)) {
        items.push(entry.clone());
        let _ = set_assistant_memory(db, key, &Value::Array(items), "preferences", "user_interaction", 100).await;
    }
    Some(entry)
}

pub async fn set_preferred_episode_length(db: &Database, value: &str) {
    let _ = set_assistant_memory(
        db,
        "preferred_episode_length",
        &Value::String(normalize_memory_value(value)),
        "preferences",
        "user_interaction",
        100,
    )
    .await;
}

pub async fn get_string_list_memory(db: &Database, key: &str) -> Vec<String> {
    get_assistant_memory(db, key)
        .await
        .and_then(|v| v.as_array().cloned())
        .map(|arr| {
            arr.into_iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

#[derive(Debug, Clone, Default)]
pub struct RecommendationMemoryPreferences {
    pub favorite_genres: Vec<String>,
    pub disliked_genres: Vec<String>,
    pub favorite_studios: Vec<String>,
    pub disliked_studios: Vec<String>,
    pub favorite_formats: Vec<String>,
    pub disliked_formats: Vec<String>,
    pub favorite_tone_tags: Vec<String>,
    pub disliked_tone_tags: Vec<String>,
    pub preferred_episode_length: String,
    pub disliked_episode_lengths: Vec<String>,
    pub liked_anime: Vec<Value>,
    pub disliked_anime: Vec<Value>,
}

pub async fn get_recommendation_memory_preferences(db: &Database) -> RecommendationMemoryPreferences {
    let preferred_episode_length = get_assistant_memory(db, "preferred_episode_length")
        .await
        .and_then(|v| v.as_str().map(str::to_string))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "desconocido".to_string());
    let liked_anime = get_assistant_memory(db, "liked_anime")
        .await
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();
    let disliked_anime = get_assistant_memory(db, "disliked_anime")
        .await
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();

    RecommendationMemoryPreferences {
        favorite_genres: get_string_list_memory(db, "favorite_genres").await,
        disliked_genres: get_string_list_memory(db, "disliked_genres").await,
        favorite_studios: get_string_list_memory(db, "favorite_studios").await,
        disliked_studios: get_string_list_memory(db, "disliked_studios").await,
        favorite_formats: get_string_list_memory(db, "favorite_formats").await,
        disliked_formats: get_string_list_memory(db, "disliked_formats").await,
        favorite_tone_tags: get_string_list_memory(db, "favorite_tone_tags").await,
        disliked_tone_tags: get_string_list_memory(db, "disliked_tone_tags").await,
        preferred_episode_length,
        disliked_episode_lengths: get_string_list_memory(db, "disliked_episode_lengths").await,
        liked_anime,
        disliked_anime,
    }
}

// =========================================================================
// User Soul Profile
// =========================================================================

pub async fn build_user_soul_profile(db: &Database) -> Result<Value, crate::db::DbError> {
    let (library_size, tracked_series, genre_rows, studio_rows, type_rows, status_rows) = db
        .run(|conn| {
            let library_size: i64 =
                conn.query_row("SELECT COUNT(*) FROM anime", [], |r| r.get(0))?;
            let tracked_series: i64 =
                conn.query_row("SELECT COUNT(*) FROM user_list", [], |r| r.get(0))?;

            let mut g_stmt = conn.prepare(
                "SELECT g.name as genre,
                        COUNT(*) as total,
                        SUM(CASE WHEN ul.watch_status = 'completed' THEN 1 ELSE 0 END) as completed,
                        SUM(CASE WHEN ul.favorite = 1 THEN 1 ELSE 0 END) as favorites,
                        SUM(CASE WHEN ul.watch_status = 'dropped' THEN 1 ELSE 0 END) as dropped,
                        AVG(CASE WHEN ul.user_score > 0 THEN ul.user_score ELSE NULL END) as avg_score
                 FROM anime_genres ag
                 JOIN genres g ON ag.genre_id = g.id
                 LEFT JOIN user_list ul ON ag.anime_id = ul.anime_id
                 GROUP BY g.name",
            )?;
            let genre_rows: Vec<(String, i64, i64, i64, i64, f64)> = g_stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                        r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                        r.get::<_, Option<i64>>(4)?.unwrap_or(0),
                        r.get::<_, Option<f64>>(5)?.unwrap_or(0.0),
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;

            let mut s_stmt = conn.prepare(
                "SELECT COALESCE(NULLIF(TRIM(a.studio), ''), 'Desconocido') as studio,
                        COUNT(*) as total,
                        AVG(CASE WHEN ul.user_score > 0 THEN ul.user_score ELSE NULL END) as avg_score
                 FROM anime a
                 LEFT JOIN user_list ul ON a.id = ul.anime_id
                 GROUP BY studio
                 ORDER BY total DESC, avg_score DESC
                 LIMIT 10",
            )?;
            let studio_rows: Vec<(String, i64, f64)> = s_stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, Option<f64>>(2)?.unwrap_or(0.0),
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;

            let mut t_stmt = conn.prepare(
                "SELECT COALESCE(NULLIF(type, ''), 'unknown') as type, COUNT(*) as total
                 FROM anime
                 GROUP BY type
                 ORDER BY total DESC
                 LIMIT 10",
            )?;
            let type_rows: Vec<(String, i64)> = t_stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
                .collect::<Result<Vec<_>, _>>()?;

            let mut st_stmt = conn.prepare(
                "SELECT COALESCE(watch_status, 'catalog_only') as status, COUNT(*) as total
                 FROM anime a
                 LEFT JOIN user_list ul ON a.id = ul.anime_id
                 GROUP BY status",
            )?;
            let status_rows: Vec<(String, i64)> = st_stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
                .collect::<Result<Vec<_>, _>>()?;

            Ok((
                library_size,
                tracked_series,
                genre_rows,
                studio_rows,
                type_rows,
                status_rows,
            ))
        })
        .await?;

    let prefs = get_recommendation_memory_preferences(db).await;

    let mut inferred_genres: Vec<(f64, Value)> = genre_rows
        .into_iter()
        .map(|(genre, total, completed, favorites, dropped, raw_avg)| {
            let avg_score = (raw_avg * 10.0).round() / 10.0;
            let gl = genre.to_lowercase();
            let explicit_fav = if prefs.favorite_genres.contains(&gl) {
                20.0
            } else {
                0.0
            };
            let disliked_pen = if prefs.disliked_genres.contains(&gl) {
                30.0
            } else {
                0.0
            };
            let weight = ((total as f64) * 2.0
                + (completed as f64) * 5.0
                + (favorites as f64) * 8.0
                + avg_score * 3.0
                + explicit_fav
                - (dropped as f64) * 4.0
                - disliked_pen)
                * 10.0;
            let weight = weight.round() / 10.0;
            (
                weight,
                json!({
                    "genre": genre,
                    "total": total,
                    "completed": completed,
                    "favorites": favorites,
                    "dropped": dropped,
                    "averageUserScore": avg_score,
                    "weight": weight
                }),
            )
        })
        .collect();
    inferred_genres.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let inferred_json: Vec<Value> = inferred_genres.into_iter().map(|(_, v)| v).collect();

    let top_studios: Vec<Value> = studio_rows
        .into_iter()
        .map(|(studio, total, raw_avg)| {
            json!({
                "studio": studio,
                "total": total,
                "averageUserScore": (raw_avg * 10.0).round() / 10.0
            })
        })
        .collect();

    let frequent_formats: Vec<Value> = type_rows
        .into_iter()
        .map(|(t, total)| json!({ "type": t, "total": total }))
        .collect();

    let mut status_distribution = Map::new();
    for (status, total) in status_rows {
        status_distribution.insert(status, json!(total));
    }

    let mut recommendation_hints: Vec<String> = Vec::new();
    for item in inferred_json.iter().take(5) {
        if let (Some(g), Some(w)) = (
            item.get("genre").and_then(Value::as_str),
            item.get("weight").and_then(Value::as_f64),
        ) {
            recommendation_hints.push(format!("Priorizar género {g} por peso {w}"));
        }
    }
    for s in prefs.favorite_studios.iter().take(3) {
        recommendation_hints.push(format!("Priorizar estudio {s} por preferencia explicita"));
    }
    for f in prefs.favorite_formats.iter().take(2) {
        recommendation_hints.push(format!("Priorizar formato {f} por preferencia explicita"));
    }
    for t in prefs.favorite_tone_tags.iter().take(3) {
        recommendation_hints.push(format!("Priorizar tono {t} por preferencia explicita"));
    }
    for item in top_studios.iter().take(3) {
        if let Some(s) = item.get("studio").and_then(Value::as_str) {
            recommendation_hints.push(format!(
                "Considerar estudio {s} por presencia en biblioteca"
            ));
        }
    }
    for item in frequent_formats.iter().take(2) {
        if let Some(t) = item.get("type").and_then(Value::as_str) {
            recommendation_hints.push(format!("Formato frecuente: {t}"));
        }
    }

    let liked_titles: Vec<&str> = prefs
        .liked_anime
        .iter()
        .filter_map(|v| v.get("title").and_then(Value::as_str))
        .collect();
    let disliked_titles: Vec<&str> = prefs
        .disliked_anime
        .iter()
        .filter_map(|v| v.get("title").and_then(Value::as_str))
        .collect();

    let mut trace = vec![
        format!("Catálogo total: {library_size} series."),
        format!("Series en lista personal: {tracked_series}."),
        if !prefs.favorite_genres.is_empty() {
            format!("Géneros favoritos explícitos: {}.", prefs.favorite_genres.join(", "))
        } else {
            "No hay géneros favoritos explícitos.".to_string()
        },
        if !prefs.disliked_genres.is_empty() {
            format!("Géneros rechazados explícitos: {}.", prefs.disliked_genres.join(", "))
        } else {
            "No hay géneros rechazados explícitos.".to_string()
        },
        if !prefs.favorite_studios.is_empty() {
            format!("Estudios favoritos explicitos: {}.", prefs.favorite_studios.join(", "))
        } else {
            "No hay estudios favoritos explicitos.".to_string()
        },
        if !prefs.disliked_studios.is_empty() {
            format!("Estudios rechazados explicitos: {}.", prefs.disliked_studios.join(", "))
        } else {
            "No hay estudios rechazados explicitos.".to_string()
        },
        if !prefs.favorite_formats.is_empty() {
            format!("Formatos favoritos explicitos: {}.", prefs.favorite_formats.join(", "))
        } else {
            "No hay formatos favoritos explicitos.".to_string()
        },
        if !prefs.disliked_formats.is_empty() {
            format!("Formatos rechazados explicitos: {}.", prefs.disliked_formats.join(", "))
        } else {
            "No hay formatos rechazados explicitos.".to_string()
        },
        if !prefs.favorite_tone_tags.is_empty() {
            format!("Tonos favoritos explicitos: {}.", prefs.favorite_tone_tags.join(", "))
        } else {
            "No hay tonos favoritos explicitos.".to_string()
        },
        if !prefs.disliked_tone_tags.is_empty() {
            format!("Tonos rechazados explicitos: {}.", prefs.disliked_tone_tags.join(", "))
        } else {
            "No hay tonos rechazados explicitos.".to_string()
        },
        if prefs.preferred_episode_length != "desconocido" {
            format!("Duracion preferida: {}.", prefs.preferred_episode_length)
        } else {
            "No hay duracion preferida explicita.".to_string()
        },
        if !prefs.disliked_episode_lengths.is_empty() {
            format!("Duraciones rechazadas: {}.", prefs.disliked_episode_lengths.join(", "))
        } else {
            "No hay duraciones rechazadas explicitas.".to_string()
        },
        if !liked_titles.is_empty() {
            format!("Series marcadas como gustadas: {}.", liked_titles.join(", "))
        } else {
            "No hay series marcadas como gustadas.".to_string()
        },
        if !disliked_titles.is_empty() {
            format!("Series rechazadas: {}.", disliked_titles.join(", "))
        } else {
            "No hay series rechazadas.".to_string()
        },
    ];
    for item in inferred_json.iter().take(10) {
        trace.push(format!(
            "Género {}: total={}, completadas={}, favoritas={}, abandonadas={}, scoreMedio={}, peso={}.",
            item["genre"].as_str().unwrap_or(""),
            item["total"].as_i64().unwrap_or(0),
            item["completed"].as_i64().unwrap_or(0),
            item["favorites"].as_i64().unwrap_or(0),
            item["dropped"].as_i64().unwrap_or(0),
            item["averageUserScore"].as_f64().unwrap_or(0.0),
            item["weight"].as_f64().unwrap_or(0.0),
        ));
    }

    let profile = json!({
        "generatedAt": Utc::now().to_rfc3339(),
        "librarySize": library_size,
        "trackedSeries": tracked_series,
        "favoriteGenres": prefs.favorite_genres,
        "dislikedGenres": prefs.disliked_genres,
        "favoriteStudios": prefs.favorite_studios,
        "dislikedStudios": prefs.disliked_studios,
        "favoriteFormats": prefs.favorite_formats,
        "dislikedFormats": prefs.disliked_formats,
        "favoriteToneTags": prefs.favorite_tone_tags,
        "dislikedToneTags": prefs.disliked_tone_tags,
        "preferredEpisodeLength": prefs.preferred_episode_length,
        "dislikedEpisodeLengths": prefs.disliked_episode_lengths,
        "likedAnime": prefs.liked_anime,
        "dislikedAnime": prefs.disliked_anime,
        "inferredGenres": inferred_json,
        "topStudios": top_studios,
        "frequentFormats": frequent_formats,
        "statusDistribution": status_distribution,
        "recommendationHints": recommendation_hints,
        "trace": trace
    });

    set_assistant_memory(db, "user_soul_profile", &profile, "profile", "library_analysis", 95).await?;
    set_assistant_memory(db, "preference_trace", &json!(trace), "analytics", "library_analysis", 90).await?;
    set_assistant_memory(db, "recommendation_hints", &json!(recommendation_hints), "recommendations", "library_analysis", 90).await?;

    let path = soul_path(db);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(pretty) = serde_json::to_string_pretty(&profile) {
        let _ = fs::write(&path, pretty);
    }

    Ok(profile)
}

pub async fn get_user_soul_data(db: &Database) -> Option<Value> {
    if let Some(profile) = get_assistant_memory(db, "user_soul_profile").await {
        return Some(profile);
    }
    let path = soul_path(db);
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str::<Value>(&raw).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[tokio::test]
    async fn profile_build_read_preferences_and_clear_work() {
        let dir = tempdir().unwrap();
        let db = Database::open(dir.path().join("database.sqlite")).unwrap();
        db.init_schema().await.unwrap();

        db.run(|conn| {
            conn.execute(
                "INSERT INTO anime (title, year, type, studio) VALUES ('Frieren', 2023, 'tv', 'Madhouse')",
                [],
            )?;
            let id = conn.last_insert_rowid();
            conn.execute("INSERT INTO genres (name) VALUES ('Fantasy')", [])?;
            let gid = conn.last_insert_rowid();
            conn.execute(
                "INSERT INTO anime_genres (anime_id, genre_id) VALUES (?1, ?2)",
                params![id, gid],
            )?;
            conn.execute(
                "INSERT INTO user_list (anime_id, watch_status, favorite, user_score) VALUES (?1, 'completed', 1, 10)",
                params![id],
            )?;
            Ok(())
        })
        .await
        .unwrap();

        assert!(get_user_soul_data(&db).await.is_none());
        add_memory_list_value(&db, "favorite_genres", "Fantasy").await;

        let profile = build_user_soul_profile(&db).await.unwrap();
        assert_eq!(profile["librarySize"], 1);
        assert_eq!(profile["trackedSeries"], 1);
        assert_eq!(profile["favoriteGenres"][0], "fantasy");
        // total*2 + completed*5 + favorites*8 + avgScore*3 + explicitFav(20) = 2 + 5 + 8 + 30 + 20 = 65
        assert_eq!(profile["inferredGenres"][0]["weight"], 65.0);
        assert!(soul_path(&db).exists());

        let loaded = get_user_soul_data(&db).await.unwrap();
        assert_eq!(loaded["librarySize"], 1);

        clear_all_memory(&db).await.unwrap();
        assert!(get_user_soul_data(&db).await.is_none());
        assert!(!soul_path(&db).exists());
    }
}
