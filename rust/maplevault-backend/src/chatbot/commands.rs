use regex::Regex;
use rusqlite::{params, params_from_iter, types::Value as SqlValue, OptionalExtension};
use serde_json::{json, Value};

use crate::chatbot::capabilities::capabilities_payload;
use crate::chatbot::memory::{
    add_anime_feedback, add_memory_list_value, clear_paged_results_cursor, get_catalog_cursor,
    get_last_search_context, get_paged_results_cursor, get_recent_recommended_anime,
    get_recommendation_memory_preferences, normalize_title_key, remember_recommended_anime,
    set_catalog_cursor, set_last_search_context, set_paged_results_cursor,
    set_preferred_episode_length,
};
use crate::chatbot::nlp::NlpResult;
use crate::recommender::get_local_recommendations;
use crate::routes::common::row_to_json_with_genres;
use crate::scraping::anilist::search_anilist;
use crate::translation::{
    decorate_anime_list_with_spanish_translation, decorate_anime_with_spanish_translation,
    get_effective_translation_settings, translate_status_label, translate_type_label,
};
use crate::AppState;

const CATALOG_PAGE_SIZE: usize = 8;
const RESULTS_PAGE_SIZE: usize = 8;

fn with_aliases(mut resp: Value) -> Value {
    if let Some(obj) = resp.as_object_mut() {
        if let Some(text) = obj.get("text").cloned() {
            obj.entry("message").or_insert(text);
        }
        if let Some(vd) = obj.get("visualData").cloned() {
            obj.entry("visual_data").or_insert(vd);
        }
    }
    resp
}

fn decorate_origin(mut anime: Value, origin: &str) -> Value {
    if let Some(obj) = anime.as_object_mut() {
        obj.insert("result_origin".to_string(), Value::String(origin.to_string()));
    }
    anime
}

fn field_or_unavail(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => "dato no disponible".to_string(),
        Some(Value::String(s)) if s.trim().is_empty() => "dato no disponible".to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(arr)) => {
            let parts: Vec<String> = arr
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
            if parts.is_empty() {
                "dato no disponible".to_string()
            } else {
                parts.join(", ")
            }
        }
        Some(other) => other.to_string(),
    }
}

fn infer_season_number(title: &str) -> Option<i64> {
    let norm = normalize_title_key(title);
    if let Some(caps) = Regex::new(r"\b(?:season|temporada|s)\s*(\d{1,2})\b")
        .unwrap()
        .captures(&norm)
    {
        return caps[1].parse::<i64>().ok();
    }
    if norm.contains("first") {
        Some(1)
    } else if norm.contains("second") {
        Some(2)
    } else if norm.contains("third") {
        Some(3)
    } else if norm.contains("fourth") {
        Some(4)
    } else if norm.contains("quinta") || norm.contains("quinto") {
        Some(5)
    } else {
        None
    }
}

fn format_anime_info(anime: &Value) -> String {
    let genres = anime
        .get("genres_es")
        .filter(|v| v.as_array().map(|a| !a.is_empty()).unwrap_or(false))
        .or_else(|| anime.get("genres"));
    let fmt_label = anime
        .get("type_label_es")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| anime.get("type").and_then(Value::as_str).map(translate_type_label));
    let st_label = anime
        .get("status_label_es")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| anime.get("status").and_then(Value::as_str).map(translate_status_label));
    let synopsis = anime
        .get("synopsis_es")
        .or_else(|| anime.get("synopsis"));
    [
        format!("**{}**", field_or_unavail(anime.get("title"))),
        format!(
            "Origen: {}",
            field_or_unavail(anime.get("result_origin").or_else(|| anime.get("source")))
        ),
        format!("Año: {}", field_or_unavail(anime.get("year"))),
        format!(
            "Formato: {}",
            fmt_label.unwrap_or_else(|| "dato no disponible".to_string())
        ),
        format!(
            "Estado: {}",
            st_label.unwrap_or_else(|| "dato no disponible".to_string())
        ),
        format!("Episodios: {}", field_or_unavail(anime.get("episodes"))),
        format!("Score: {}", field_or_unavail(anime.get("score"))),
        format!("Estudio: {}", field_or_unavail(anime.get("studio"))),
        format!("Géneros: {}", field_or_unavail(genres)),
        format!("Sinopsis: {}", field_or_unavail(synopsis)),
    ]
    .join("\n")
}

fn ref_str(entities: &serde_json::Map<String, Value>) -> Option<String> {
    entities
        .get("refIndexOrTitle")
        .or_else(|| entities.get("animeTitle"))
        .or_else(|| entities.get("query"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

async fn resolve_reference_or_title(state: &AppState, raw_ref: Option<&str>) -> Option<Value> {
    let normalized = raw_ref?.trim();
    if normalized.is_empty() {
        return None;
    }
    let settings = get_effective_translation_settings(&state.db.db_dir);

    if Regex::new(r"(?i)^(?:el\s+|la\s+)?(?:primero|primera)$").unwrap().is_match(normalized) {
        let last = get_last_search_context(&state.db).await;
        let first = last.into_iter().next()?;
        return Some(
            decorate_anime_with_spanish_translation(&state.db, &state.no_redirect_http_client, &settings, first).await,
        );
    }

    if Regex::new(r"(?i)^(?:esto|eso|este|esta|ese|esa|anterior|lo anterior)$").unwrap().is_match(normalized) {
        let last = get_last_search_context(&state.db).await;
        if last.len() == 1 {
            return Some(
                decorate_anime_with_spanish_translation(
                    &state.db,
                    &state.no_redirect_http_client,
                    &settings,
                    last.into_iter().next().unwrap(),
                )
                .await,
            );
        }
        return None;
    }

    if let Some(caps) = Regex::new(r"(?i)^(?:el\s+)?(\d+)$").unwrap().captures(normalized) {
        if let Ok(idx) = caps[1].parse::<usize>() {
            if idx >= 1 {
                let last = get_last_search_context(&state.db).await;
                if let Some(item) = last.get(idx - 1).cloned() {
                    return Some(
                        decorate_anime_with_spanish_translation(&state.db, &state.no_redirect_http_client, &settings, item).await,
                    );
                }
            }
        }
        return None;
    }

    let q_lower = normalized.to_lowercase();
    let pat = format!("%{q_lower}%");
    let local_opt = state
        .db
        .run(move |conn| {
            conn.query_row(
                "SELECT a.*, ul.watch_status, ul.favorite, ul.user_score, ul.episodes_watched,
                        GROUP_CONCAT(DISTINCT g.name) as genres_joined
                 FROM anime a
                 LEFT JOIN user_list ul ON a.id = ul.anime_id
                 LEFT JOIN anime_genres ag ON a.id = ag.anime_id
                 LEFT JOIN genres g ON ag.genre_id = g.id
                 WHERE LOWER(a.title) LIKE ?1
                    OR LOWER(a.title_romaji) LIKE ?1
                    OR LOWER(a.title_english) LIKE ?1
                 GROUP BY a.id
                 ORDER BY CASE WHEN LOWER(a.title) = ?2 THEN 0 ELSE 1 END,
                          a.popularity DESC, a.score DESC
                 LIMIT 1",
                params![pat, q_lower],
                row_to_json_with_genres,
            )
            .optional()
            .map_err(Into::into)
        })
        .await
        .ok()
        .flatten();

    if let Some(row) = local_opt {
        return Some(
            decorate_anime_with_spanish_translation(
                &state.db,
                &state.no_redirect_http_client,
                &settings,
                decorate_origin(row, "local"),
            )
            .await,
        );
    }

    let key = normalize_title_key(normalized);
    if !key.is_empty() {
        let last = get_last_search_context(&state.db).await;
        if let Some(item) = last.into_iter().find(|it| {
            it.get("title")
                .and_then(Value::as_str)
                .map(|t| normalize_title_key(t).contains(&key))
                .unwrap_or(false)
        }) {
            return Some(
                decorate_anime_with_spanish_translation(&state.db, &state.no_redirect_http_client, &settings, item).await,
            );
        }
    }

    None
}

async fn resolve_local_context_or_online(state: &AppState, raw_ref: Option<&str>) -> Option<Value> {
    if let Some(found) = resolve_reference_or_title(state, raw_ref).await {
        return Some(found);
    }
    let q = raw_ref?.trim();
    if q.is_empty() {
        return None;
    }
    let online = search_anilist(&state.db, &state.http_client, q, 1, 5).await;
    online.into_iter().next().map(|v| decorate_origin(v, "online"))
}

async fn render_paged_results(
    state: &AppState,
    mode: &str,
    label: &str,
    items: Vec<Value>,
    offset: usize,
    custom_text: Option<String>,
) -> Value {
    let total = items.len();
    if total == 0 {
        return json!({
            "text": format!("No encontré series para {label}."),
            "visualData": {
                "type": "anime_page",
                "data": { "items": [], "page": 0, "totalPages": 0, "total": 0, "hasMore": false, "hasPrevious": false }
            }
        });
    }
    let end = (offset + RESULTS_PAGE_SIZE).min(total);
    if offset >= total {
        return json!({ "text": format!("Ya viste los {total} resultados disponibles.") });
    }
    let slice: Vec<Value> = items[offset..end].to_vec();
    let page = (offset / RESULTS_PAGE_SIZE) + 1;
    let total_pages = total.div_ceil(RESULTS_PAGE_SIZE);
    let has_more = end < total;

    set_last_search_context(&state.db, &slice).await;
    set_paged_results_cursor(
        &state.db,
        mode,
        label,
        end,
        RESULTS_PAGE_SIZE,
        &items,
        "ver más resultados",
    )
    .await;

    let text = custom_text.unwrap_or_else(|| {
        if has_more {
            format!("{label}: página {page} de {total_pages}. Mostrando {} de {total} resultados.", slice.len())
        } else {
            format!("{label}: página {page} de {total_pages}. Ya estás en la última página.")
        }
    });

    json!({
        "text": text,
        "visualData": {
            "type": "anime_page",
            "data": {
                "items": slice,
                "page": page,
                "totalPages": total_pages,
                "total": total,
                "hasMore": has_more,
                "hasPrevious": page > 1,
                "nextPrompt": "ver más resultados",
                "previousPrompt": "página anterior",
                "pagePromptPrefix": "ir a la página"
            }
        }
    })
}

async fn load_catalog_page(
    state: &AppState,
    status: Option<&str>,
    genres: &[String],
    offset: usize,
) -> Value {
    let status_owned = status.map(str::to_string);
    let genres_owned = genres.to_vec();
    let (total, rows) = match state
        .db
        .run(move |conn| {
            let mut conds: Vec<String> = Vec::new();
            let mut params_vec: Vec<SqlValue> = Vec::new();
            if let Some(ref st) = status_owned {
                conds.push("ul.watch_status = ?".to_string());
                params_vec.push(SqlValue::Text(st.clone()));
            }
            if !genres_owned.is_empty() {
                let ph = vec!["?"; genres_owned.len()].join(", ");
                conds.push(format!(
                    "a.id IN (SELECT ag2.anime_id FROM anime_genres ag2 JOIN genres g2 ON ag2.genre_id = g2.id WHERE LOWER(g2.name) IN ({ph}) GROUP BY ag2.anime_id HAVING COUNT(DISTINCT LOWER(g2.name)) >= ?)"
                ));
                for g in &genres_owned {
                    params_vec.push(SqlValue::Text(g.to_lowercase()));
                }
                params_vec.push(SqlValue::Integer(genres_owned.len() as i64));
            }
            let where_sql = if conds.is_empty() {
                String::new()
            } else {
                format!("WHERE {}", conds.join(" AND "))
            };
            let count_sql = format!(
                "SELECT COUNT(*) FROM anime a LEFT JOIN user_list ul ON a.id = ul.anime_id {where_sql}"
            );
            let total: i64 =
                conn.query_row(&count_sql, params_from_iter(params_vec.clone()), |r| r.get(0))?;

            let mut list_params = params_vec;
            list_params.push(SqlValue::Integer(CATALOG_PAGE_SIZE as i64));
            list_params.push(SqlValue::Integer(offset as i64));
            let list_sql = format!(
                "SELECT a.*, ul.watch_status, ul.favorite, ul.user_score, ul.episodes_watched,
                        GROUP_CONCAT(DISTINCT g.name) as genres_joined
                 FROM anime a
                 LEFT JOIN user_list ul ON a.id = ul.anime_id
                 LEFT JOIN anime_genres ag ON a.id = ag.anime_id
                 LEFT JOIN genres g ON ag.genre_id = g.id
                 {where_sql}
                 GROUP BY a.id
                 ORDER BY a.updated_at DESC, a.id DESC
                 LIMIT ? OFFSET ?"
            );
            let mut stmt = conn.prepare(&list_sql)?;
            let rows: Vec<Value> = stmt
                .query_map(params_from_iter(list_params), row_to_json_with_genres)?
                .collect::<Result<Vec<_>, _>>()?;
            Ok((total.max(0) as usize, rows))
        })
        .await
    {
        Ok(res) => res,
        Err(err) => return json!({ "text": format!("Ocurrió un error al consultar el catálogo: {err}") }),
    };

    if total == 0 {
        set_catalog_cursor(&state.db, 0, CATALOG_PAGE_SIZE, 0, status, genres).await;
        return json!({
            "text": "No encontré series en tu catálogo con esos filtros.",
            "visualData": {
                "type": "anime_page",
                "data": { "items": [], "page": 0, "totalPages": 0, "total": 0, "hasMore": false, "hasPrevious": false }
            }
        });
    }
    if offset >= total {
        return json!({ "text": format!("Ya viste las {total} series disponibles para esta consulta.") });
    }

    let raw_items: Vec<Value> = rows.into_iter().map(|r| decorate_origin(r, "local")).collect();
    let decorated = decorate_anime_list_with_spanish_translation(
        &state.db,
        &state.no_redirect_http_client,
        &state.db.db_dir,
        raw_items,
        CATALOG_PAGE_SIZE,
    )
    .await;
    let next_offset = offset + decorated.len();
    let has_more = next_offset < total;
    let page = (offset / CATALOG_PAGE_SIZE) + 1;
    let total_pages = total.div_ceil(CATALOG_PAGE_SIZE);

    set_last_search_context(&state.db, &decorated).await;
    set_catalog_cursor(&state.db, next_offset, CATALOG_PAGE_SIZE, total, status, genres).await;

    let text = if has_more {
        format!("Catálogo: página {page} de {total_pages}. Mostrando {} de {total} series.", decorated.len())
    } else {
        format!("Catálogo: página {page} de {total_pages}. Ya estás en la última página.")
    };

    json!({
        "text": text,
        "visualData": {
            "type": "anime_page",
            "data": {
                "items": decorated,
                "page": page,
                "totalPages": total_pages,
                "total": total,
                "hasMore": has_more,
                "hasPrevious": page > 1,
                "nextPrompt": "ver más series",
                "previousPrompt": "página anterior",
                "pagePromptPrefix": "ir a la página"
            }
        }
    })
}

async fn navigate_active_cursor(state: &AppState, direction: &str, explicit_page: Option<usize>) -> Value {
    if let Some(cursor) = get_paged_results_cursor(&state.db).await {
        let items = cursor.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
        let total = items.len();
        let page_size = cursor.get("pageSize").and_then(Value::as_u64).unwrap_or(RESULTS_PAGE_SIZE as u64) as usize;
        let offset = cursor.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
        let mode = cursor.get("mode").and_then(Value::as_str).unwrap_or("search");
        let label = cursor.get("label").and_then(Value::as_str).unwrap_or("Resultados");
        let current_page = (offset.min(total).div_ceil(page_size)).max(1);
        let total_pages = total.div_ceil(page_size);

        let target_offset = match direction {
            "next" => {
                if current_page >= total_pages {
                    return json!({ "text": format!("Ya viste los {total} resultados disponibles.") });
                }
                current_page * page_size
            }
            "prev" => {
                if current_page <= 1 {
                    return json!({ "text": "Ya estás en la primera página de resultados." });
                }
                (current_page - 2) * page_size
            }
            _ => {
                let p = explicit_page.unwrap_or(1);
                if p < 1 || p > total_pages {
                    return json!({ "text": format!("La página {p} no existe. Hay {total_pages} páginas.") });
                }
                (p - 1) * page_size
            }
        };
        return render_paged_results(state, mode, label, items, target_offset, None).await;
    }

    if let Some(cursor) = get_catalog_cursor(&state.db).await {
        let total = cursor.get("total").and_then(Value::as_u64).unwrap_or(0) as usize;
        let page_size = cursor.get("pageSize").and_then(Value::as_u64).unwrap_or(CATALOG_PAGE_SIZE as u64) as usize;
        let offset = cursor.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
        let status = cursor.pointer("/filters/status").and_then(Value::as_str).map(str::to_string);
        let genres: Vec<String> = cursor
            .pointer("/filters/genres")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
            .unwrap_or_default();
        let current_page = (offset.min(total).div_ceil(page_size)).max(1);
        let total_pages = total.div_ceil(page_size);

        let target_offset = match direction {
            "next" => {
                if current_page >= total_pages {
                    return json!({ "text": format!("Ya viste las {total} series disponibles para esta consulta.") });
                }
                current_page * page_size
            }
            "prev" => {
                if current_page <= 1 {
                    return json!({ "text": "Ya estás en la primera página del catálogo." });
                }
                (current_page - 2) * page_size
            }
            _ => {
                let p = explicit_page.unwrap_or(1);
                if p < 1 || p > total_pages {
                    return json!({ "text": format!("La página {p} no existe. Este catálogo tiene {total_pages} páginas.") });
                }
                (p - 1) * page_size
            }
        };
        return load_catalog_page(state, status.as_deref(), &genres, target_offset).await;
    }

    let msg = match direction {
        "prev" => "No hay una lista reciente para retroceder. Inicia una búsqueda, recomendación o consulta del catálogo.",
        "page" => "No hay una lista reciente para navegar. Inicia una búsqueda, recomendación o consulta del catálogo.",
        _ => "No hay una lista reciente para continuar. Inicia una búsqueda, recomendación o consulta del catálogo.",
    };
    json!({ "text": msg })
}

async fn handle_search_anime(state: &AppState, nlp: &NlpResult) -> Value {
    let query_text = nlp
        .entities
        .get("query")
        .or_else(|| nlp.entities.get("animeTitle"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let genre = nlp.entities.get("genre").and_then(Value::as_str).map(str::to_string);
    let studio = nlp.entities.get("studio").and_then(Value::as_str).map(str::to_string);
    let year = nlp.entities.get("year").and_then(Value::as_i64);
    let season = nlp.entities.get("season").and_then(Value::as_str).map(str::to_string);
    let source = nlp.entities.get("source").and_then(Value::as_str).unwrap_or("");
    let wants_online_only = source == "online";
    let wants_local_only = source == "local";

    if query_text.is_none() && genre.is_none() && studio.is_none() && year.is_none() && season.is_none() {
        return json!({
            "text": "Necesito un criterio más concreto para buscar. Puedes pedirme un título, género, estudio, temporada, año o puntuación mínima."
        });
    }

    let mut local_results: Vec<Value> = Vec::new();
    if !wants_online_only {
        let q_clone = query_text.clone();
        let g_clone = genre.clone();
        let s_clone = studio.clone();
        let se_clone = season.clone();
        let rows = state
            .db
            .run(move |conn| {
                let mut conds: Vec<String> = Vec::new();
                let mut params_vec: Vec<SqlValue> = Vec::new();
                if let Some(q) = q_clone {
                    let pat = format!("%{}%", q.to_lowercase());
                    conds.push("(LOWER(a.title) LIKE ? OR LOWER(a.title_romaji) LIKE ? OR LOWER(a.title_english) LIKE ?)".to_string());
                    params_vec.push(SqlValue::Text(pat.clone()));
                    params_vec.push(SqlValue::Text(pat.clone()));
                    params_vec.push(SqlValue::Text(pat));
                }
                if let Some(g) = g_clone {
                    conds.push("EXISTS (SELECT 1 FROM anime_genres ag2 JOIN genres g2 ON ag2.genre_id = g2.id WHERE ag2.anime_id = a.id AND LOWER(g2.name) = ?)".to_string());
                    params_vec.push(SqlValue::Text(g.to_lowercase()));
                }
                if let Some(st) = s_clone {
                    conds.push("LOWER(a.studio) LIKE ?".to_string());
                    params_vec.push(SqlValue::Text(format!("%{}%", st.to_lowercase())));
                }
                if let Some(y) = year {
                    conds.push("a.year = ?".to_string());
                    params_vec.push(SqlValue::Integer(y));
                }
                if let Some(se) = se_clone {
                    conds.push("LOWER(a.season) = ?".to_string());
                    params_vec.push(SqlValue::Text(se.to_lowercase()));
                }
                let where_sql = if conds.is_empty() {
                    String::new()
                } else {
                    format!("WHERE {}", conds.join(" AND "))
                };
                let sql = format!(
                    "SELECT a.*, ul.watch_status, ul.favorite, ul.user_score, ul.episodes_watched,
                            GROUP_CONCAT(DISTINCT g.name) as genres_joined
                     FROM anime a
                     LEFT JOIN user_list ul ON a.id = ul.anime_id
                     LEFT JOIN anime_genres ag ON a.id = ag.anime_id
                     LEFT JOIN genres g ON ag.genre_id = g.id
                     {where_sql}
                     GROUP BY a.id
                     ORDER BY a.score DESC, a.popularity DESC
                     LIMIT 32"
                );
                let mut stmt = conn.prepare(&sql)?;
                let items: Vec<Value> = stmt
                    .query_map(params_from_iter(params_vec), row_to_json_with_genres)?
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(items)
            })
            .await
            .unwrap_or_default();
        local_results = rows.into_iter().map(|r| decorate_origin(r, "local")).collect();
    }

    let label = format!(
        "Resultados para \"{}\"",
        query_text.as_deref().or(genre.as_deref()).unwrap_or("tu consulta")
    );

    if !local_results.is_empty() {
        let decorated = decorate_anime_list_with_spanish_translation(
            &state.db,
            &state.no_redirect_http_client,
            &state.db.db_dir,
            local_results,
            12,
        )
        .await;
        let count = decorated.len();
        let word = if count == 1 { "resultado" } else { "resultados" };
        let msg = format!(
            "Encontré {count} {word} para \"{}\" en tu biblioteca local. Puedes abrir una ficha con \"info el 1\".",
            query_text.as_deref().or(genre.as_deref()).unwrap_or("tu consulta")
        );
        return render_paged_results(state, "search", &label, decorated, 0, Some(msg)).await;
    }

    if !wants_local_only {
        if let Some(q) = query_text.as_deref() {
            let online = search_anilist(&state.db, &state.http_client, q, 1, 10).await;
            if !online.is_empty() {
                let raw: Vec<Value> = online.into_iter().map(|v| decorate_origin(v, "online")).collect();
                let decorated = decorate_anime_list_with_spanish_translation(
                    &state.db,
                    &state.no_redirect_http_client,
                    &state.db.db_dir,
                    raw,
                    10,
                )
                .await;
                let msg = format!(
                    "Encontré {} resultado(s) online en AniList para \"{q}\". Puedes decir \"agrega el 1\" para importarlo.",
                    decorated.len()
                );
                return render_paged_results(state, "search", &label, decorated, 0, Some(msg)).await;
            }
        }
    }

    json!({
        "text": "No encontré esa serie en fuentes verificadas. Prueba con otro título o una búsqueda online más específica."
    })
}

async fn handle_recommend_general(state: &AppState, nlp: &NlpResult) -> Value {
    let genre = nlp.entities.get("genre").and_then(Value::as_str).map(str::to_lowercase);
    let recs = get_local_recommendations(&state.db).await.unwrap_or_default();
    let mut items: Vec<Value> = recs
        .into_iter()
        .filter_map(|r| serde_json::to_value(r).ok())
        .map(|v| decorate_origin(v, "local"))
        .collect();

    if let Some(ref g) = genre {
        let filtered: Vec<Value> = items
            .iter()
            .filter(|it| {
                it.get("genres")
                    .and_then(Value::as_array)
                    .map(|arr| arr.iter().any(|x| x.as_str().map(|s| s.to_lowercase() == *g).unwrap_or(false)))
                    .unwrap_or(false)
            })
            .cloned()
            .collect();
        if !filtered.is_empty() {
            items = filtered;
        }
    }

    if items.is_empty() {
        return json!({ "text": "No encontré recomendaciones locales disponibles todavía. Importa algunas series para mejorar las sugerencias." });
    }

    let decorated = decorate_anime_list_with_spanish_translation(
        &state.db,
        &state.no_redirect_http_client,
        &state.db.db_dir,
        items.into_iter().take(12).collect(),
        10,
    )
    .await;
    remember_recommended_anime(&state.db, &decorated).await;
    let lines: Vec<String> = decorated
        .iter()
        .take(5)
        .enumerate()
        .map(|(i, a)| format!("{}. {}", i + 1, a.get("title").and_then(Value::as_str).unwrap_or("Anime")))
        .collect();
    let text = format!("Te podría gustar:\n{}", lines.join("\n"));
    render_paged_results(state, "recommendation", "Recomendaciones", decorated, 0, Some(text)).await
}

async fn handle_recommend_similar(state: &AppState, nlp: &NlpResult) -> Value {
    let reference = ref_str(&nlp.entities);
    let Some(target) = resolve_local_context_or_online(state, reference.as_deref()).await else {
        return json!({
            "text": format!("No capto la serie de referencia \"{}\". Búscala primero o escribe el título con más detalle para recomendar algo parecido.", reference.unwrap_or_default())
        });
    };
    let target_id = target.get("id").and_then(Value::as_i64);
    let target_title = target.get("title").and_then(Value::as_str).unwrap_or("esta serie").to_string();
    let target_genres: Vec<String> = target
        .get("genres")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(|s| s.to_lowercase()).collect())
        .unwrap_or_default();
    if target_genres.is_empty() {
        return json!({
            "text": format!("Encontré \"{target_title}\", pero no tengo géneros verificados para calcular similitud. Probemos con otra referencia.")
        });
    }
    let recent = get_recent_recommended_anime(&state.db).await;
    let recent_keys: Vec<String> = recent
        .iter()
        .filter_map(|v| v.get("titleKey").and_then(Value::as_str).map(str::to_string))
        .collect();
    let candidates = state
        .db
        .run(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT a.*, ul.watch_status, ul.user_score, GROUP_CONCAT(DISTINCT g.name) as genres_joined
                 FROM anime a
                 LEFT JOIN user_list ul ON a.id = ul.anime_id
                 LEFT JOIN anime_genres ag ON a.id = ag.anime_id
                 LEFT JOIN genres g ON ag.genre_id = g.id
                 WHERE (ul.watch_status IS NULL OR ul.watch_status = 'plan_to_watch')
                   AND (?1 IS NULL OR a.id <> ?1)
                 GROUP BY a.id
                 LIMIT 150",
            )?;
            let rows: Vec<Value> = stmt
                .query_map(params![target_id], row_to_json_with_genres)?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .await
        .unwrap_or_default();

    let mut scored: Vec<(i64, Value)> = candidates
        .into_iter()
        .filter_map(|row| {
            let t = row.get("title").and_then(Value::as_str).unwrap_or("");
            if recent_keys.contains(&normalize_title_key(t)) {
                return None;
            }
            let overlap = row
                .get("genres")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .filter(|g| target_genres.contains(&g.to_lowercase()))
                        .count() as i64
                })
                .unwrap_or(0);
            if overlap == 0 {
                return None;
            }
            Some((overlap, decorate_origin(row, "local")))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0));
    let items: Vec<Value> = scored.into_iter().take(12).map(|(_, v)| v).collect();
    if items.is_empty() {
        return json!({ "text": format!("No encontré recomendaciones similares confiables para **{target_title}** por ahora.") });
    }
    let decorated = decorate_anime_list_with_spanish_translation(
        &state.db,
        &state.no_redirect_http_client,
        &state.db.db_dir,
        items,
        12,
    )
    .await;
    remember_recommended_anime(&state.db, &decorated).await;
    let reasons: Vec<String> = decorated
        .iter()
        .enumerate()
        .map(|(i, a)| format!("{}. {}: comparte géneros con {target_title}.", i + 1, a.get("title").and_then(Value::as_str).unwrap_or("")))
        .collect();
    let text = format!("Si te interesa algo como **{target_title}**:\n{}", reasons.join("\n"));
    render_paged_results(state, "similar", &format!("Series similares a {target_title}"), decorated, 0, Some(text)).await
}

pub async fn handle_local_intent(state: &AppState, nlp: &NlpResult) -> Value {
    let resp = match nlp.intent.as_str() {
        "GREETING" => json!({
            "text": "Hola. Soy Maple Assistant. Puedo ayudarte a buscar, organizar y recomendar series desde tu biblioteca local. Escribe \"ayuda\" para ver más comandos."
        }),
        "THANKS" => json!({
            "text": "De nada. Cuando necesites buscar, revisar o recomendar series, dime qué quieres hacer."
        }),
        "HELP" => {
            let caps = capabilities_payload();
            json!({
                "text": "Estas son las funciones principales disponibles. Selecciona una consulta para ejecutarla.",
                "visualData": {
                    "type": "assistant_help",
                    "data": {
                        "categories": caps["categories"],
                        "intents": caps["intents"],
                        "featuredPrompts": caps["featuredPrompts"],
                        "protectedActionNotice": "Las acciones que modifican tu biblioteca requieren confirmación."
                    }
                }
            })
        }
        "UNSUPPORTED_DOWNLOAD" => json!({
            "text": "No tengo función de descarga en esta versión. MapleVault se enfoca en catálogo, búsqueda, fichas, seguimiento y recomendaciones."
        }),
        "EXPLAIN_CONCEPT" => {
            if nlp.entities.get("concept").and_then(Value::as_str) == Some("slice_of_life") {
                json!({ "text": "Slice of life, o recuentos de la vida, describe historias centradas en experiencias cotidianas, relaciones y desarrollo personal, normalmente sin una trama de acción dominante." })
            } else {
                json!({ "text": "No tengo una definición verificada para ese concepto." })
            }
        }
        "CLEAR_SEARCH_FILTERS" => json!({
            "text": "Los filtros conversacionales de la búsqueda quedaron restablecidos."
        }),
        "VIEW_CATALOG" => {
            clear_paged_results_cursor(&state.db).await;
            let status = nlp.entities.get("status").and_then(Value::as_str);
            let genres: Vec<String> = nlp
                .entities
                .get("genre")
                .and_then(Value::as_str)
                .map(|g| vec![g.to_string()])
                .unwrap_or_default();
            load_catalog_page(state, status, &genres, 0).await
        }
        "CONTINUE_CATALOG" | "CONTINUE_RESULTS" | "CONTINUE_ACTIVE" => {
            navigate_active_cursor(state, "next", None).await
        }
        "PREVIOUS_ACTIVE_PAGE" => navigate_active_cursor(state, "prev", None).await,
        "NAVIGATE_ACTIVE_PAGE" => {
            let page = nlp.entities.get("page").and_then(Value::as_i64).unwrap_or(0);
            if page < 1 {
                json!({ "text": "Indica un número de página válido, por ejemplo: \"ir a la página 2\"." })
            } else {
                navigate_active_cursor(state, "page", Some(page as usize)).await
            }
        }
        "SHOW_ANIME_INFO" => {
            let r = ref_str(&nlp.entities);
            match resolve_reference_or_title(state, r.as_deref()).await {
                Some(target) => json!({
                    "text": format_anime_info(&target),
                    "visualData": { "type": "anime_list", "data": [target] }
                }),
                None => json!({ "text": "No pude resolver esa serie. Haz una búsqueda primero o escribe un título más específico." }),
            }
        }
        "SEARCH_ANIME" => handle_search_anime(state, nlp).await,
        "SEARCH_PENDING" => {
            let rows = state
                .db
                .run(|conn| {
                    let mut stmt = conn.prepare(
                        "SELECT a.*, ul.watch_status, ul.favorite, ul.user_score, ul.episodes_watched,
                                GROUP_CONCAT(DISTINCT g.name) as genres_joined
                         FROM user_list ul
                         JOIN anime a ON ul.anime_id = a.id
                         LEFT JOIN anime_genres ag ON a.id = ag.anime_id
                         LEFT JOIN genres g ON ag.genre_id = g.id
                         WHERE ul.watch_status IN ('plan_to_watch', 'watching')
                         GROUP BY a.id
                         ORDER BY ul.updated_at DESC, a.id DESC
                         LIMIT 32",
                    )?;
                    let rows: Vec<Value> = stmt.query_map([], row_to_json_with_genres)?.collect::<Result<Vec<_>, _>>()?;
                    Ok(rows)
                })
                .await
                .unwrap_or_default();
            if rows.is_empty() {
                json!({
                    "text": "No tienes animes pendientes o en progreso guardados en tu biblioteca local.",
                    "visualData": { "type": "anime_page", "data": { "items": [], "page": 0, "total": 0, "hasMore": false } }
                })
            } else {
                let raw: Vec<Value> = rows.into_iter().map(|r| decorate_origin(r, "local")).collect();
                let decorated = decorate_anime_list_with_spanish_translation(&state.db, &state.no_redirect_http_client, &state.db.db_dir, raw, 12).await;
                let msg = format!("Tienes {} series pendientes o en progreso.", decorated.len());
                render_paged_results(state, "pending", "Pendientes y en progreso", decorated, 0, Some(msg)).await
            }
        }
        "SEARCH_COMPLETED" => {
            let rows = state
                .db
                .run(|conn| {
                    let mut stmt = conn.prepare(
                        "SELECT a.*, ul.watch_status, ul.favorite, ul.user_score, ul.episodes_watched,
                                GROUP_CONCAT(DISTINCT g.name) as genres_joined
                         FROM user_list ul
                         JOIN anime a ON ul.anime_id = a.id
                         LEFT JOIN anime_genres ag ON a.id = ag.anime_id
                         LEFT JOIN genres g ON ag.genre_id = g.id
                         WHERE ul.watch_status = 'completed'
                         GROUP BY a.id
                         ORDER BY ul.updated_at DESC, a.id DESC
                         LIMIT 32",
                    )?;
                    let rows: Vec<Value> = stmt.query_map([], row_to_json_with_genres)?.collect::<Result<Vec<_>, _>>()?;
                    Ok(rows)
                })
                .await
                .unwrap_or_default();
            if rows.is_empty() {
                json!({ "text": "Aún no has completado ningún anime en tu biblioteca local." })
            } else {
                let raw: Vec<Value> = rows.into_iter().map(|r| decorate_origin(r, "local")).collect();
                let decorated = decorate_anime_list_with_spanish_translation(&state.db, &state.no_redirect_http_client, &state.db.db_dir, raw, 12).await;
                let msg = format!("Has completado {} series disponibles en esta consulta.", decorated.len());
                render_paged_results(state, "completed", "Series completadas", decorated, 0, Some(msg)).await
            }
        }
        "LIBRARY_STATS" => {
            let (total, user_total, by_status) = state
                .db
                .run(|conn| {
                    let total: i64 = conn.query_row("SELECT COUNT(*) FROM anime", [], |r| r.get(0))?;
                    let user_total: i64 = conn.query_row("SELECT COUNT(*) FROM user_list", [], |r| r.get(0))?;
                    let mut stmt = conn.prepare("SELECT watch_status, COUNT(*) FROM user_list GROUP BY watch_status")?;
                    let rows: Vec<(String, i64)> = stmt
                        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                        .collect::<Result<Vec<_>, _>>()?;
                    Ok((total, user_total, rows))
                })
                .await
                .unwrap_or((0, 0, Vec::new()));
            let formatted: Vec<Value> = by_status
                .into_iter()
                .map(|(st, cnt)| {
                    let label = match st.as_str() {
                        "completed" => "Completados",
                        "watching" => "Viendo",
                        "plan_to_watch" => "Pendientes",
                        "on_hold" => "Pausados",
                        _ => "Abandonados",
                    };
                    let percent = if user_total > 0 {
                        ((cnt as f64 / user_total as f64) * 100.0).round() as i64
                    } else {
                        0
                    };
                    json!({ "label": label, "value": cnt, "percent": percent })
                })
                .collect();
            json!({
                "text": format!("Tienes un total de **{total}** animes en tu biblioteca local."),
                "visualData": { "type": "stats", "data": formatted }
            })
        }
        "FIND_DUPLICATES" => {
            let dups = state
                .db
                .run(|conn| {
                    let mut stmt = conn.prepare(
                        "SELECT title, COUNT(*) as count, GROUP_CONCAT(source) as sources
                         FROM anime
                         GROUP BY LOWER(title)
                         HAVING COUNT(*) > 1",
                    )?;
                    let rows: Vec<Value> = stmt
                        .query_map([], |r| {
                            Ok(json!({
                                "title": r.get::<_, String>(0)?,
                                "count": r.get::<_, i64>(1)?,
                                "sources": r.get::<_, Option<String>>(2)?
                            }))
                        })?
                        .collect::<Result<Vec<_>, _>>()?;
                    Ok(rows)
                })
                .await
                .unwrap_or_default();
            if dups.is_empty() {
                json!({ "text": "Tu biblioteca está limpia. No he encontrado animes duplicados." })
            } else {
                json!({
                    "text": format!("He encontrado {} posibles duplicados en tu base de datos.", dups.len()),
                    "visualData": { "type": "anime_duplicates", "data": dups }
                })
            }
        }
        "COMPARE_ANIME" => {
            let t1 = nlp.entities.get("title_1").and_then(Value::as_str);
            let t2 = nlp.entities.get("title_2").and_then(Value::as_str);
            let first = resolve_local_context_or_online(state, t1).await;
            let second = resolve_local_context_or_online(state, t2).await;
            match (first, second) {
                (Some(a_raw), Some(b_raw)) => {
                    let decorated = decorate_anime_list_with_spanish_translation(&state.db, &state.no_redirect_http_client, &state.db.db_dir, vec![a_raw, b_raw], 2).await;
                    set_last_search_context(&state.db, &decorated).await;
                    let (a, b) = (&decorated[0], &decorated[1]);
                    let text = [
                        format!("Comparacion entre **{}** y **{}**:", field_or_unavail(a.get("title")), field_or_unavail(b.get("title"))),
                        format!("- Puntaje: {} vs {}.", field_or_unavail(a.get("score")), field_or_unavail(b.get("score"))),
                        format!("- Episodios: {} vs {}.", field_or_unavail(a.get("episodes")), field_or_unavail(b.get("episodes"))),
                        format!("- Estado: {} vs {}.", field_or_unavail(a.get("status_label_es").or_else(|| a.get("status"))), field_or_unavail(b.get("status_label_es").or_else(|| b.get("status")))),
                    ].join("\n");
                    json!({ "text": text, "visualData": { "type": "anime_list", "data": decorated } })
                }
                (None, _) => json!({ "text": format!("No pude resolver \"{}\". Para comparar necesito dos series verificables por título local o fuente online.", t1.unwrap_or("")) }),
                (_, None) => json!({ "text": format!("No pude resolver \"{}\". Para comparar necesito dos series verificables por título local o fuente online.", t2.unwrap_or("")) }),
            }
        }
        "WATCH_ORDER" => {
            let franchise = nlp.entities.get("franchise").or_else(|| nlp.entities.get("query")).and_then(Value::as_str).unwrap_or("").trim().to_string();
            if franchise.is_empty() {
                json!({ "text": "Dime la saga o franquicia para buscar un orden de visualizacion." })
            } else {
                let pat = format!("%{}%", franchise.to_lowercase());
                let mut rows = state
                    .db
                    .run(move |conn| {
                        let mut stmt = conn.prepare(
                            "SELECT a.*, ul.watch_status, ul.favorite, ul.user_score, ul.episodes_watched,
                                    GROUP_CONCAT(DISTINCT g.name) as genres_joined
                             FROM anime a
                             LEFT JOIN user_list ul ON a.id = ul.anime_id
                             LEFT JOIN anime_genres ag ON a.id = ag.anime_id
                             LEFT JOIN genres g ON ag.genre_id = g.id
                             WHERE LOWER(a.title) LIKE ?1 OR LOWER(a.title_romaji) LIKE ?1 OR LOWER(a.title_english) LIKE ?1
                             GROUP BY a.id
                             ORDER BY COALESCE(a.year, 9999) ASC, COALESCE(a.start_date, '') ASC, a.id ASC
                             LIMIT 12",
                        )?;
                        let rows: Vec<Value> = stmt.query_map(params![pat], row_to_json_with_genres)?.collect::<Result<Vec<_>, _>>()?;
                        Ok(rows)
                    })
                    .await
                    .unwrap_or_default()
                    .into_iter()
                    .map(|r| decorate_origin(r, "local"))
                    .collect::<Vec<_>>();
                if rows.is_empty() {
                    rows = search_anilist(&state.db, &state.http_client, &franchise, 1, 8).await.into_iter().map(|v| decorate_origin(v, "online")).collect();
                }
                if rows.is_empty() {
                    json!({ "text": format!("No encontré datos suficientes para ordenar la saga \"{franchise}\".") })
                } else {
                    let ordered = decorate_anime_list_with_spanish_translation(&state.db, &state.no_redirect_http_client, &state.db.db_dir, rows, 8).await;
                    set_last_search_context(&state.db, &ordered).await;
                    let lines: Vec<String> = ordered
                        .iter()
                        .enumerate()
                        .map(|(i, a)| format!("{}. {} ({})", i + 1, field_or_unavail(a.get("title")), field_or_unavail(a.get("year").or_else(|| a.get("start_date")))))
                        .collect();
                    json!({
                        "text": format!("Orden sugerido por fecha de emision disponible para \"{franchise}\":\n{}", lines.join("\n")),
                        "visualData": { "type": "anime_list", "data": ordered }
                    })
                }
            }
        }
        "RECOMMEND_GENERAL" => handle_recommend_general(state, nlp).await,
        "RECOMMEND_SIMILAR" => handle_recommend_similar(state, nlp).await,
        "SHOW_EPISODES" => {
            let Some(title) = nlp.entities.get("animeTitle").and_then(Value::as_str) else {
                return with_aliases(json!({ "text": "Por favor dime de qué anime quieres ver los capítulos." }));
            };
            let pat = format!("%{}%", title.to_lowercase());
            let found = state
                .db
                .run(move |conn| {
                    let row = conn
                        .query_row(
                            "SELECT id, title, episodes FROM anime WHERE LOWER(title) LIKE ?1 LIMIT 1",
                            params![pat],
                            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<i64>>(2)?)),
                        )
                        .optional()?;
                    let Some((id, t, eps)) = row else { return Ok(None) };
                    let cnt: i64 = conn.query_row("SELECT COUNT(*) FROM watched_episodes WHERE anime_id = ?1", params![id], |r| r.get(0))?;
                    Ok(Some((t, eps, cnt)))
                })
                .await
                .ok()
                .flatten();
            match found {
                Some((t, eps, cnt)) => json!({ "text": format!("La serie **{t}** tiene un total de {} capítulos. Has visto {cnt} capítulos.", eps.map(|n| n.to_string()).unwrap_or_else(|| "?".to_string())) }),
                None => json!({ "text": format!("No tengo el anime \"{title}\" en tu biblioteca.") }),
            }
        }
        "FILTER_EPISODES_PENDING" => {
            let list = state
                .db
                .run(|conn| {
                    let mut stmt = conn.prepare("SELECT a.id, a.title, a.episodes FROM user_list ul JOIN anime a ON ul.anime_id = a.id WHERE ul.watch_status = 'watching' LIMIT 5")?;
                    let rows: Vec<(i64, String, Option<i64>)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<Vec<_>, _>>()?;
                    let mut out = Vec::new();
                    for (id, title, eps) in rows {
                        let max_ep: i64 = conn.query_row("SELECT COALESCE(MAX(episode_number), 0) FROM watched_episodes WHERE anime_id = ?1", params![id], |r| r.get(0))?;
                        let next = max_ep + 1;
                        if eps.map(|e| e == 0 || next <= e).unwrap_or(true) {
                            out.push(format!("- **{title}**: Capítulo {next}"));
                        }
                    }
                    Ok(out)
                })
                .await
                .unwrap_or_default();
            if list.is_empty() {
                json!({ "text": "No tienes capítulos pendientes." })
            } else {
                json!({ "text": format!("Estos son algunos de tus próximos capítulos pendientes:\n{}", list.join("\n")) })
            }
        }
        "NEXT_PENDING_EPISODE" => {
            let next = state
                .db
                .run(|conn| {
                    conn.query_row(
                        "SELECT a.title, COALESCE(MAX(w.episode_number), 0) + 1 AS next_episode
                         FROM user_list ul
                         JOIN anime a ON ul.anime_id = a.id
                         LEFT JOIN watched_episodes w ON w.anime_id = a.id
                         WHERE ul.watch_status = 'watching'
                         GROUP BY a.id, a.title, a.episodes, ul.updated_at
                         HAVING a.episodes IS NULL OR a.episodes = 0 OR COALESCE(MAX(w.episode_number), 0) < a.episodes
                         ORDER BY ul.updated_at DESC, a.title ASC
                         LIMIT 1",
                        [],
                        |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
                    )
                    .optional()
                    .map_err(Into::into)
                })
                .await
                .ok()
                .flatten();
            match next {
                Some((t, ep)) => json!({ "text": format!("Tu siguiente episodio pendiente es el **Episodio {ep}** de **{t}**.") }),
                None => json!({ "text": "No encontré un siguiente episodio pendiente entre tus series en progreso." }),
            }
        }
        "LAST_WATCHED_EPISODE" => {
            let last = state
                .db
                .run(|conn| {
                    conn.query_row(
                        "SELECT a.title, w.episode_number FROM watched_episodes w JOIN anime a ON w.anime_id = a.id ORDER BY w.id DESC LIMIT 1",
                        [],
                        |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
                    )
                    .optional()
                    .map_err(Into::into)
                })
                .await
                .ok()
                .flatten();
            match last {
                Some((t, ep)) => json!({ "text": format!("El último capítulo que viste fue el **Episodio {ep}** de **{t}**.") }),
                None => json!({ "text": "No tienes registro de capítulos vistos aún." }),
            }
        }
        "FILTER_EPISODES_WATCHED" => {
            let rows = state
                .db
                .run(|conn| {
                    let mut stmt = conn.prepare("SELECT a.title, w.episode_number FROM watched_episodes w JOIN anime a ON w.anime_id = a.id ORDER BY w.watched_at DESC LIMIT 5")?;
                    let rows: Vec<String> = stmt.query_map([], |r| Ok(format!("- **{}** (Cap. {})", r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?.collect::<Result<Vec<_>, _>>()?;
                    Ok(rows)
                })
                .await
                .unwrap_or_default();
            if rows.is_empty() {
                json!({ "text": "No tienes capítulos vistos recientemente." })
            } else {
                json!({ "text": format!("Estos son los últimos capítulos que has visto:\n{}", rows.join("\n")) })
            }
        }
        "REMEMBER_PREFERENCE" => {
            let mut notes = Vec::new();
            if let Some(r) = ref_str(&nlp.entities) {
                if let Some(target) = resolve_reference_or_title(state, Some(&r)).await {
                    if let Some(stored) = add_anime_feedback(&state.db, "liked_anime", &target).await {
                        notes.push(format!("serie {}", stored["title"].as_str().unwrap_or("")));
                    }
                }
            }
            if let Some(g) = nlp.entities.get("genre").and_then(Value::as_str) {
                add_memory_list_value(&state.db, "favorite_genres", g).await;
                notes.push(format!("género {g}"));
            }
            if let Some(s) = nlp.entities.get("studio").and_then(Value::as_str) {
                add_memory_list_value(&state.db, "favorite_studios", s).await;
                notes.push(format!("estudio {s}"));
            }
            if let Some(f) = nlp.entities.get("format").and_then(Value::as_str) {
                add_memory_list_value(&state.db, "favorite_formats", f).await;
                notes.push(format!("formato {f}"));
            }
            if let Some(d) = nlp.entities.get("durationPreference").and_then(Value::as_str) {
                set_preferred_episode_length(&state.db, d).await;
                notes.push(format!("duración {d}"));
            }
            if let Some(tags) = nlp.entities.get("toneTags").and_then(Value::as_array) {
                for t in tags.iter().filter_map(Value::as_str) {
                    add_memory_list_value(&state.db, "favorite_tone_tags", t).await;
                    notes.push(format!("tono {t}"));
                }
            }
            if notes.is_empty() {
                json!({ "text": "Puedo recordar preferencias si me mencionas un género, estudio, formato, duración o tono. Por ejemplo: \"prefiero series cortas\" o \"me gusta algo oscuro\"." })
            } else {
                json!({ "text": format!("Anotado. Voy a priorizar {} en futuras recomendaciones.", notes.join(", ")) })
            }
        }
        "REMEMBER_DISLIKE" => {
            let mut notes = Vec::new();
            if let Some(r) = ref_str(&nlp.entities) {
                if let Some(target) = resolve_reference_or_title(state, Some(&r)).await {
                    if let Some(stored) = add_anime_feedback(&state.db, "disliked_anime", &target).await {
                        notes.push(format!("serie {}", stored["title"].as_str().unwrap_or("")));
                    }
                }
            }
            if let Some(g) = nlp.entities.get("genre").and_then(Value::as_str) {
                add_memory_list_value(&state.db, "disliked_genres", g).await;
                notes.push(format!("género {g}"));
            }
            if let Some(s) = nlp.entities.get("studio").and_then(Value::as_str) {
                add_memory_list_value(&state.db, "disliked_studios", s).await;
                notes.push(format!("estudio {s}"));
            }
            if let Some(f) = nlp.entities.get("format").and_then(Value::as_str) {
                add_memory_list_value(&state.db, "disliked_formats", f).await;
                notes.push(format!("formato {f}"));
            }
            if let Some(d) = nlp.entities.get("durationPreference").and_then(Value::as_str) {
                add_memory_list_value(&state.db, "disliked_episode_lengths", d).await;
                notes.push(format!("duración {d}"));
            }
            if let Some(tags) = nlp.entities.get("dislikedToneTags").and_then(Value::as_array) {
                for t in tags.iter().filter_map(Value::as_str) {
                    add_memory_list_value(&state.db, "disliked_tone_tags", t).await;
                    notes.push(format!("tono {t}"));
                }
            }
            if notes.is_empty() {
                json!({ "text": "Dime qué quieres evitar: género, estudio, formato, duración o tono. Por ejemplo: \"no me recomiendes mecha\" o \"no quiero romance\"." })
            } else {
                json!({ "text": format!("Entendido. Voy a evitar {} cuando haya alternativas.", notes.join(", ")) })
            }
        }
        "RECALL_PREFERENCE" => {
            let prefs = get_recommendation_memory_preferences(&state.db).await;
            let mut parts = Vec::new();
            if !prefs.favorite_genres.is_empty() {
                parts.push(format!("géneros: **{}**", prefs.favorite_genres.join(", ")));
            }
            if !prefs.favorite_studios.is_empty() {
                parts.push(format!("estudios: **{}**", prefs.favorite_studios.join(", ")));
            }
            if !prefs.favorite_formats.is_empty() {
                parts.push(format!("formatos: **{}**", prefs.favorite_formats.join(", ")));
            }
            if !prefs.favorite_tone_tags.is_empty() {
                parts.push(format!("tonos: **{}**", prefs.favorite_tone_tags.join(", ")));
            }
            if !prefs.disliked_tone_tags.is_empty() {
                parts.push(format!("tonos a evitar: **{}**", prefs.disliked_tone_tags.join(", ")));
            }
            if prefs.preferred_episode_length != "desconocido" {
                parts.push(format!("duración: **{}**", prefs.preferred_episode_length));
            }
            if parts.is_empty() {
                json!({ "text": "Aún no me has dicho preferencias concretas. Puedes decir: \"prefiero series cortas\", \"me gusta el estudio madhouse\" o \"quiero algo oscuro\"." })
            } else {
                json!({ "text": format!("Recuerdo estas preferencias: {}.", parts.join("; ")) })
            }
        }
        // Protected action proposals (never mutate DB directly!)
        "ADD_TO_LIBRARY" => {
            let Some(reference) = ref_str(&nlp.entities) else {
                return with_aliases(json!({ "text": "Dime qué serie quieres agregar. También puedes buscar primero y luego escribir \"agrega el 2\"." }));
            };
            let mut target = resolve_reference_or_title(state, Some(&reference)).await;
            if let Some(ref t) = target {
                if t.get("id").is_some() && t.get("result_origin").and_then(Value::as_str) == Some("local") {
                    return with_aliases(json!({ "text": format!("\"{}\" ya existe en tu catálogo local.", t["title"].as_str().unwrap_or("")) }));
                }
            }
            if target.is_none() {
                let online: Vec<Value> = search_anilist(&state.db, &state.http_client, &reference, 1, 5)
                    .await
                    .into_iter()
                    .map(|v| decorate_origin(v, "online"))
                    .collect();
                set_last_search_context(&state.db, &online).await;
                target = online.into_iter().next();
            }
            let Some(mut anime) = target else {
                return with_aliases(json!({ "text": format!("No encontré una serie verificada para \"{reference}\". Prueba con otro título.") }));
            };
            let status = nlp.entities.get("status").and_then(Value::as_str).unwrap_or("plan_to_watch");
            let title = anime.get("title").and_then(Value::as_str).unwrap_or("Anime").to_string();
            if let Some(obj) = anime.as_object_mut() {
                obj.insert("watch_status".to_string(), Value::String(status.to_string()));
            }
            json!({
                "text": format!("Encontré \"{title}\". Confirma si quieres agregarla como {status}."),
                "visualData": { "type": "anime_list", "data": [anime.clone()] },
                "action": {
                    "type": "add_anime",
                    "data": anime,
                    "confirmMessage": format!("Agregar {title} como {status}")
                }
            })
        }
        "REMOVE_FROM_LIBRARY" => {
            let r = ref_str(&nlp.entities);
            let Some(target) = resolve_reference_or_title(state, r.as_deref()).await else {
                return with_aliases(json!({ "text": "No encontré esa serie en tu catálogo local para eliminarla." }));
            };
            let Some(id) = target.get("id").and_then(Value::as_i64) else {
                return with_aliases(json!({ "text": "Ese resultado viene de una búsqueda online y todavía no está en tu catálogo local." }));
            };
            if target.get("result_origin").and_then(Value::as_str) == Some("online") {
                return with_aliases(json!({ "text": "Ese resultado viene de una búsqueda online y todavía no está en tu catálogo local." }));
            }
            let title = target.get("title").and_then(Value::as_str).unwrap_or("Anime").to_string();
            json!({
                "text": format!("Encontré \"{title}\". ¿Estás seguro de que deseas eliminarlo de tu catálogo local?"),
                "action": {
                    "type": "delete_anime",
                    "data": { "animeId": id, "title": title },
                    "confirmMessage": format!("Eliminar {title} de la biblioteca")
                }
            })
        }
        "UPDATE_STATUS" => {
            let r = ref_str(&nlp.entities);
            let Some(target) = resolve_reference_or_title(state, r.as_deref()).await else {
                return with_aliases(json!({ "text": "No encontré esa serie en el catálogo local para cambiar su estado." }));
            };
            if target.get("result_origin").and_then(Value::as_str) == Some("online") {
                return with_aliases(json!({ "text": "No encontré esa serie en el catálogo local para cambiar su estado." }));
            }
            let Some(id) = target.get("id").and_then(Value::as_i64) else {
                return with_aliases(json!({ "text": "No encontré esa serie en el catálogo local para cambiar su estado." }));
            };
            let Some(status) = nlp.entities.get("status").and_then(Value::as_str) else {
                return with_aliases(json!({ "text": "Indica un estado válido: viendo, pendiente, completado, pausado o abandonado." }));
            };
            let title = target.get("title").and_then(Value::as_str).unwrap_or("Anime").to_string();
            json!({
                "text": format!("Preparé el cambio de estado de \"{title}\" a {status}."),
                "action": {
                    "type": "update_status",
                    "data": { "animeId": id, "watchStatus": status },
                    "confirmMessage": format!("Cambiar el estado de {title} a {status}")
                }
            })
        }
        "RATE_ANIME" => {
            let r = ref_str(&nlp.entities);
            let Some(target) = resolve_reference_or_title(state, r.as_deref()).await else {
                return with_aliases(json!({ "text": "No encontré esa serie en el catálogo local para calificarla." }));
            };
            if target.get("result_origin").and_then(Value::as_str) == Some("online") {
                return with_aliases(json!({ "text": "No encontré esa serie en el catálogo local para calificarla." }));
            }
            let Some(id) = target.get("id").and_then(Value::as_i64) else {
                return with_aliases(json!({ "text": "No encontré esa serie en el catálogo local para calificarla." }));
            };
            let score = nlp.entities.get("score").and_then(Value::as_f64).unwrap_or(-1.0);
            if !score.is_finite() || !(0.0..=10.0).contains(&score) {
                return with_aliases(json!({ "text": "La calificación debe estar entre 0 y 10." }));
            }
            let title = target.get("title").and_then(Value::as_str).unwrap_or("Anime").to_string();
            json!({
                "text": format!("Preparé la calificación de \"{title}\" con {score}/10."),
                "action": {
                    "type": "update_score",
                    "data": { "animeId": id, "userScore": score },
                    "confirmMessage": format!("Calificar {title} con {score}/10")
                }
            })
        }
        "REMOVE_FROM_LIST" => {
            let r = ref_str(&nlp.entities);
            let Some(target) = resolve_reference_or_title(state, r.as_deref()).await else {
                return with_aliases(json!({ "text": "No encontré esa serie en el catálogo local para quitarla de tu lista." }));
            };
            if target.get("result_origin").and_then(Value::as_str) == Some("online") {
                return with_aliases(json!({ "text": "No encontré esa serie en el catálogo local para quitarla de tu lista." }));
            }
            let Some(id) = target.get("id").and_then(Value::as_i64) else {
                return with_aliases(json!({ "text": "No encontré esa serie en el catálogo local para quitarla de tu lista." }));
            };
            let title = target.get("title").and_then(Value::as_str).unwrap_or("Anime").to_string();
            json!({
                "text": format!("Preparé la eliminación de \"{title}\" de tu lista personal. El registro seguirá disponible en el catálogo."),
                "action": {
                    "type": "remove_from_list",
                    "data": { "animeId": id },
                    "confirmMessage": format!("Quitar {title} de la lista personal")
                }
            })
        }
        "CLEAR_USER_LIST" => json!({
            "text": "Preparé la limpieza completa de tu lista personal. El catálogo local se conservará.",
            "action": {
                "type": "clear_user_list",
                "data": {},
                "confirmMessage": "Quitar todas las series de la lista personal"
            }
        }),
        "MARK_EPISODE_WATCHED" => {
            let Some(r) = ref_str(&nlp.entities) else {
                return with_aliases(json!({ "text": "Indica la serie y el episodio. Ejemplo: \"marca el episodio 3 de Naruto como visto\"." }));
            };
            let ep_num = nlp.entities.get("episodeNumber").and_then(Value::as_i64).unwrap_or(0);
            if !(1..=10000).contains(&ep_num) {
                return with_aliases(json!({ "text": "Indica la serie y el episodio. Ejemplo: \"marca el episodio 3 de Naruto como visto\"." }));
            }
            let Some(target) = resolve_reference_or_title(state, Some(&r)).await else {
                return with_aliases(json!({ "text": format!("No encontré \"{r}\" en el catálogo local. Agrégala antes de actualizar episodios.") }));
            };
            if target.get("result_origin").and_then(Value::as_str) != Some("local") {
                return with_aliases(json!({ "text": format!("No encontré \"{r}\" en el catálogo local. Agrégala antes de actualizar episodios.") }));
            }
            let Some(id) = target.get("id").and_then(Value::as_i64) else {
                return with_aliases(json!({ "text": format!("No encontré \"{r}\" en el catálogo local.") }));
            };
            let total_eps = target.get("episodes").and_then(Value::as_i64).unwrap_or(0);
            let title = target.get("title").and_then(Value::as_str).unwrap_or("Anime").to_string();
            if total_eps > 0 && ep_num > total_eps {
                return with_aliases(json!({ "text": format!("\"{title}\" tiene {total_eps} episodios registrados. No preparé ningún cambio.") }));
            }
            json!({
                "text": format!("Preparé el episodio {ep_num} de \"{title}\" para marcarlo como visto. Confirma para actualizar tu progreso."),
                "action": {
                    "type": "mark_watched",
                    "data": { "animeId": id, "title": title, "episodeNumber": ep_num, "watched": true },
                    "confirmMessage": format!("Marcar episodio {ep_num} de {title} como visto")
                }
            })
        }
        "MARK_ALL_WATCHED" => json!({
            "text": "¿Estás seguro de que deseas marcar todos tus capítulos pendientes como vistos? Esto actualizará tu progreso global.",
            "action": {
                "type": "mark_all_watched",
                "data": {},
                "confirmMessage": "Marcar todo como visto"
            }
        }),
        "BATCH_UPDATE_STATUS" => {
            let Some(reference) = ref_str(&nlp.entities) else {
                return with_aliases(json!({ "text": "Para actualizar por lote necesito título y temporadas. Ejemplo: \"marca temporada 1 y 2 de Code Geass como vistas\"." }));
            };
            let seasons: Vec<i64> = nlp
                .entities
                .get("seasons")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_i64).collect())
                .unwrap_or_default();
            if seasons.is_empty() {
                return with_aliases(json!({ "text": "Para actualizar por lote necesito título y temporadas. Ejemplo: \"marca temporada 1 y 2 de Code Geass como vistas\"." }));
            }
            let status = nlp.entities.get("status").and_then(Value::as_str).unwrap_or("completed");
            let pat = format!("%{}%", reference.to_lowercase());
            let rows = state
                .db
                .run(move |conn| {
                    let mut stmt = conn.prepare(
                        "SELECT a.*, ul.watch_status, ul.favorite, ul.user_score, ul.episodes_watched,
                                GROUP_CONCAT(DISTINCT g.name) as genres_joined
                         FROM anime a
                         LEFT JOIN user_list ul ON a.id = ul.anime_id
                         LEFT JOIN anime_genres ag ON a.id = ag.anime_id
                         LEFT JOIN genres g ON ag.genre_id = g.id
                         WHERE LOWER(a.title) LIKE ?1 OR LOWER(a.title_romaji) LIKE ?1 OR LOWER(a.title_english) LIKE ?1
                         GROUP BY a.id
                         ORDER BY COALESCE(a.year, 9999) ASC, a.id ASC
                         LIMIT 20",
                    )?;
                    let rows: Vec<Value> = stmt.query_map(params![pat], row_to_json_with_genres)?.collect::<Result<Vec<_>, _>>()?;
                    Ok(rows)
                })
                .await
                .unwrap_or_default();
            let selected: Vec<Value> = rows
                .into_iter()
                .filter(|row| {
                    let inferred = row.get("title").and_then(Value::as_str).and_then(infer_season_number);
                    match inferred {
                        Some(n) => seasons.contains(&n),
                        None => seasons.contains(&1),
                    }
                })
                .map(|r| decorate_origin(r, "local"))
                .collect();
            if selected.is_empty() {
                let s_str = seasons.iter().map(i64::to_string).collect::<Vec<_>>().join(", ");
                return with_aliases(json!({
                    "text": format!("No pude resolver con claridad las temporadas {s_str} de \"{reference}\". No preparé ninguna acción para evitar cambios incorrectos.")
                }));
            }
            let ids: Vec<i64> = selected.iter().filter_map(|v| v.get("id").and_then(Value::as_i64)).collect();
            let s_str = seasons.iter().map(i64::to_string).collect::<Vec<_>>().join(", ");
            json!({
                "text": format!("Preparé una actualización por lote para {} registro(s) de \"{reference}\". Requiere confirmación antes de modificar la lista.", selected.len()),
                "visualData": { "type": "anime_list", "data": selected },
                "action": {
                    "type": "batch_update_status",
                    "data": {
                        "animeIds": ids,
                        "status": status,
                        "markEpisodesWatched": status == "completed",
                        "seasons": seasons,
                        "title": reference
                    },
                    "confirmMessage": format!("Actualizar temporadas {s_str} de {reference} como {status}")
                }
            })
        }
        "SYNC_LIBRARY" | "SYNC_METADATA" => json!({
            "text": "La sincronización masiva de metadatos consultará a internet para actualizar tu biblioteca. ¿Estás seguro?",
            "action": {
                "type": "sync_all",
                "data": {},
                "confirmMessage": "¿Iniciar sincronización masiva?"
            }
        }),
        "CANCEL_SYNC" => {
            let (accepted, snap) = state.chatbot_sync.request_cancellation();
            if !accepted {
                json!({ "text": format!("No hay una sincronización activa para cancelar. Estado actual: {}.", snap.status) })
            } else {
                json!({ "text": "Cancelación solicitada. La sincronización se detendrá al finalizar el elemento actual." })
            }
        }
        "SYNC_SUMMARY" => {
            let snap = state.chatbot_sync.get_snapshot();
            if snap.status == "idle" {
                json!({ "text": "Todavía no se ejecutó una sincronización en esta sesión." })
            } else {
                let err_detail = snap
                    .error_message
                    .map(|e| format!(" Error: {e}."))
                    .unwrap_or_default();
                json!({
                    "text": format!(
                        "Sincronización {}. Progreso: {}/{}. Actualizados: {}. Errores: {}.{}",
                        snap.status, snap.processed, snap.total, snap.updated, snap.errors, err_detail
                    )
                })
            }
        }
        _ => json!({ "text": "No entendí esa solicitud. Escribe \"ayuda\" para ver qué puedo hacer." }),
    };

    with_aliases(resp)
}
