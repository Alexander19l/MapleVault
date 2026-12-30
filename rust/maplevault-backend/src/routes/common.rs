use rusqlite::{params, Connection, OptionalExtension, Row};
use serde_json::{json, Map, Value};

use crate::db::DbError;

pub const VALID_WATCH_STATUSES: &[&str] = &[
    "watching",
    "plan_to_watch",
    "completed",
    "dropped",
    "on_hold",
];

pub const NON_ADULT_CONDITION: &str = "COALESCE(a.is_adult, 0) = 0
    AND a.id NOT IN (
        SELECT anime_id FROM anime_genres ag2
        JOIN genres g2 ON ag2.genre_id = g2.id
        WHERE g2.name = 'Hentai'
    )
    AND (a.age_rating IS NULL OR (a.age_rating NOT LIKE '%Rx%' AND a.age_rating NOT LIKE '%Hentai%'))";

pub fn parse_positive_id(raw: &str) -> Option<i64> {
    raw.parse::<i64>()
        .ok()
        .filter(|&id| id > 0 && id <= i32::MAX as i64)
}

pub fn str_field(body: &Value, key: &str, default: &str) -> String {
    body.get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| default.to_string())
}

pub fn opt_i64(body: &Value, key: &str) -> Option<i64> {
    body.get(key).and_then(Value::as_i64)
}

pub fn opt_f64(body: &Value, key: &str) -> Option<f64> {
    body.get(key).and_then(Value::as_f64)
}

pub fn row_to_json(row: &Row<'_>) -> Result<Value, rusqlite::Error> {
    let mut obj = Map::new();
    let col_count = row.as_ref().column_count();
    for i in 0..col_count {
        let name = row.as_ref().column_name(i)?;
        let val = row.get_ref(i)?;
        let json_val = match val {
            rusqlite::types::ValueRef::Null => Value::Null,
            rusqlite::types::ValueRef::Integer(n) => json!(n),
            rusqlite::types::ValueRef::Real(f) => json!(f),
            rusqlite::types::ValueRef::Text(bytes) => {
                Value::String(String::from_utf8_lossy(bytes).to_string())
            }
            rusqlite::types::ValueRef::Blob(_) => Value::Null,
        };
        obj.insert(name.to_string(), json_val);
    }
    Ok(Value::Object(obj))
}

pub fn row_to_json_with_genres(row: &Row<'_>) -> Result<Value, rusqlite::Error> {
    let mut obj = Map::new();
    let col_count = row.as_ref().column_count();
    let mut genres_joined: Option<String> = None;

    for i in 0..col_count {
        let name = row.as_ref().column_name(i)?;
        let val = row.get_ref(i)?;
        let json_val = match val {
            rusqlite::types::ValueRef::Null => Value::Null,
            rusqlite::types::ValueRef::Integer(n) => json!(n),
            rusqlite::types::ValueRef::Real(f) => json!(f),
            rusqlite::types::ValueRef::Text(bytes) => {
                let s = String::from_utf8_lossy(bytes).to_string();
                if name == "genres_joined" {
                    genres_joined = Some(s.clone());
                }
                Value::String(s)
            }
            rusqlite::types::ValueRef::Blob(_) => Value::Null,
        };
        if name != "genres_joined" {
            obj.insert(name.to_string(), json_val);
        }
    }

    let genres: Vec<Value> = genres_joined
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| Value::String(s.to_string()))
        .collect();
    obj.insert("genres".to_string(), Value::Array(genres));
    Ok(Value::Object(obj))
}

pub fn replace_anime_genres(
    conn: &Connection,
    anime_id: i64,
    genres: Option<&Value>,
    clear_existing: bool,
) -> Result<(), DbError> {
    if clear_existing {
        conn.execute(
            "DELETE FROM anime_genres WHERE anime_id = ?1",
            params![anime_id],
        )?;
    }
    if let Some(arr) = genres.and_then(Value::as_array) {
        for g in arr {
            if let Some(name) = g.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                conn.execute("INSERT OR IGNORE INTO genres (name) VALUES (?1)", params![name])?;
                let gid: Option<i64> = conn
                    .query_row("SELECT id FROM genres WHERE name = ?1", params![name], |r| {
                        r.get(0)
                    })
                    .optional()?;
                if let Some(genre_id) = gid {
                    conn.execute(
                        "INSERT OR IGNORE INTO anime_genres (anime_id, genre_id) VALUES (?1, ?2)",
                        params![anime_id, genre_id],
                    )?;
                }
            }
        }
    }
    Ok(())
}

/// Inserts or updates a normalized anime payload (by `(source, external_id)` or case-insensitive title)
/// and replaces genres & optional relations.
pub fn save_normalized_anime_to_local(
    conn: &Connection,
    body: &Value,
    default_source: &str,
) -> Result<i64, DbError> {
    let source = {
        let s = str_field(body, "source", default_source);
        if s.trim().is_empty() {
            default_source.to_string()
        } else {
            s
        }
    };
    let external_id = opt_i64(body, "external_id");
    let mal_id = opt_i64(body, "mal_id");
    let title = str_field(body, "title", "");
    let is_adult = body
        .get("is_adult")
        .and_then(|v| v.as_i64().or_else(|| v.as_bool().map(i64::from)))
        .unwrap_or(0);

    let existing_id: Option<i64> = if let Some(ext_id) = external_id {
        conn.query_row(
            "SELECT id FROM anime WHERE source = ?1 AND external_id = ?2 LIMIT 1",
            params![source, ext_id],
            |r| r.get(0),
        )
        .optional()?
    } else {
        None
    }
    .or(conn
        .query_row(
            "SELECT id FROM anime WHERE LOWER(title) = LOWER(?1) LIMIT 1",
            params![title],
            |r| r.get(0),
        )
        .optional()?);

    let anime_id = if let Some(id) = existing_id {
        conn.execute(
            "UPDATE anime
             SET external_id = COALESCE(?1, external_id),
                 mal_id = COALESCE(?2, mal_id),
                 source = ?3,
                 title = ?4,
                 title_romaji = ?5,
                 title_english = ?6,
                 title_japanese = ?7,
                 synopsis = ?8,
                 year = ?9,
                 season = ?10,
                 status = ?11,
                 type = ?12,
                 episodes = ?13,
                 duration = ?14,
                 score = ?15,
                 popularity = ?16,
                 cover_image = ?17,
                 banner_image = ?18,
                 studio = ?19,
                 source_material = ?20,
                 age_rating = ?21,
                 start_date = ?22,
                 end_date = ?23,
                 official_url = ?24,
                 is_adult = ?25,
                 updated_at = CURRENT_TIMESTAMP
             WHERE id = ?26",
            params![
                external_id,
                mal_id,
                source,
                title,
                str_field(body, "title_romaji", ""),
                str_field(body, "title_english", ""),
                str_field(body, "title_japanese", ""),
                str_field(body, "synopsis", ""),
                opt_i64(body, "year"),
                str_field(body, "season", ""),
                str_field(body, "status", "unknown"),
                str_field(body, "type", "tv"),
                opt_i64(body, "episodes"),
                opt_i64(body, "duration"),
                opt_f64(body, "score"),
                opt_i64(body, "popularity").unwrap_or(0),
                str_field(body, "cover_image", ""),
                str_field(body, "banner_image", ""),
                str_field(body, "studio", ""),
                str_field(body, "source_material", ""),
                str_field(body, "age_rating", ""),
                str_field(body, "start_date", ""),
                str_field(body, "end_date", ""),
                str_field(body, "official_url", ""),
                is_adult,
                id
            ],
        )?;
        id
    } else {
        conn.execute(
            "INSERT INTO anime (
                external_id, mal_id, source, title, title_romaji, title_english, title_japanese,
                synopsis, year, season, status, type, episodes, duration, score, popularity,
                cover_image, banner_image, studio, source_material, age_rating, start_date,
                end_date, official_url, is_adult
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25)",
            params![
                external_id,
                mal_id,
                source,
                title,
                str_field(body, "title_romaji", ""),
                str_field(body, "title_english", ""),
                str_field(body, "title_japanese", ""),
                str_field(body, "synopsis", ""),
                opt_i64(body, "year"),
                str_field(body, "season", ""),
                str_field(body, "status", "unknown"),
                str_field(body, "type", "tv"),
                opt_i64(body, "episodes"),
                opt_i64(body, "duration"),
                opt_f64(body, "score"),
                opt_i64(body, "popularity").unwrap_or(0),
                str_field(body, "cover_image", ""),
                str_field(body, "banner_image", ""),
                str_field(body, "studio", ""),
                str_field(body, "source_material", ""),
                str_field(body, "age_rating", ""),
                str_field(body, "start_date", ""),
                str_field(body, "end_date", ""),
                str_field(body, "official_url", ""),
                is_adult
            ],
        )?;
        conn.last_insert_rowid()
    };

    replace_anime_genres(conn, anime_id, body.get("genres"), true)?;

    if let Some(relations) = body.get("relations").and_then(Value::as_array) {
        for rel in relations {
            let Some(rel_ext_id) = rel.get("related_external_id").and_then(Value::as_i64) else {
                continue;
            };
            conn.execute(
                "INSERT INTO anime_relations (
                    anime_id, related_external_id, relation_type, title, format, type, status, cover_image
                 ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)
                 ON CONFLICT(anime_id, related_external_id) DO UPDATE SET
                   relation_type=excluded.relation_type,
                   title=excluded.title,
                   format=excluded.format,
                   type=excluded.type,
                   status=excluded.status,
                   cover_image=excluded.cover_image",
                params![
                    anime_id,
                    rel_ext_id,
                    str_field(rel, "relation_type", ""),
                    str_field(rel, "title", ""),
                    str_field(rel, "format", ""),
                    str_field(rel, "type", ""),
                    str_field(rel, "status", ""),
                    str_field(rel, "cover_image", ""),
                ],
            )?;
        }
    }

    Ok(anime_id)
}
