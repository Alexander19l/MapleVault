use reqwest::Client;
use rusqlite::{params, params_from_iter, types::Value as SqlValue, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::env;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use url::Url;

use crate::db::Database;
use crate::settings::load_settings;
use crate::validators::validate_local_service_url;

static LIBRETRANSLATE_UNAVAILABLE_UNTIL_MS: AtomicU64 = AtomicU64::new(0);

pub fn reset_libretranslate_backoff() {
    LIBRETRANSLATE_UNAVAILABLE_UNTIL_MS.store(0, Ordering::Relaxed);
}

#[derive(Debug, Clone)]
pub struct EffectiveTranslationSettings {
    pub enabled: bool,
    pub auto_start: bool,
    pub provider: String,
    pub url: String,
    pub api_key: String,
    pub target_language: String,
    pub timeout_ms: u64,
    pub cache_enabled: bool,
    pub translate_synopsis: bool,
    pub translate_genres: bool,
    pub translate_statuses: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TranslationResult {
    pub text: String,
    pub translated: bool,
    pub provider: String,
    pub cached: bool,
    pub status: String,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn normalize_text_key(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut prev_underscore = false;
    for ch in value.to_lowercase().chars() {
        let mapped = match ch {
            'á' | 'à' | 'ä' | 'â' => 'a',
            'é' | 'è' | 'ë' | 'ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' => 'o',
            'ú' | 'ù' | 'ü' | 'û' => 'u',
            'ñ' => 'n',
            c if c.is_ascii_alphanumeric() => c,
            _ => '_',
        };
        if mapped == '_' {
            if !prev_underscore && !out.is_empty() {
                out.push('_');
                prev_underscore = true;
            }
        } else {
            out.push(mapped);
            prev_underscore = false;
        }
    }
    out.trim_matches('_').to_string()
}

pub fn source_hash(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    hex::encode(hasher.finalize())
}

pub fn get_libretranslate_api_base_url(url: &str) -> String {
    let trimmed = url.trim().trim_end_matches('/');
    let base = if trimmed.is_empty() {
        "http://localhost:5001"
    } else {
        trimmed
    };
    if let Ok(mut parsed) = Url::parse(base) {
        if parsed.host_str() == Some("localhost") {
            let _ = parsed.set_host(Some("127.0.0.1"));
        }
        return parsed.to_string().trim_end_matches('/').to_string();
    }
    base.to_string()
}

pub fn is_probably_spanish(text: &str) -> bool {
    let lower = text.to_lowercase();
    let mut padded = String::with_capacity(lower.len() + 2);
    padded.push(' ');
    for ch in lower.chars() {
        if ch.is_alphanumeric() {
            padded.push(ch);
        } else {
            padded.push(' ');
        }
    }
    padded.push(' ');

    const SPANISH_WORDS: &[&str] = &[
        " el ", " la ", " los ", " las ", " una ", " uno ", " que ", " para ", " con ", " por ",
        " del ", " sus ", " pero ", " como ", " sobre ", " cuando ", " donde ", " mientras ",
        " despues ", " después ", " historia ", " joven ", " vida ", " mundo ", " serie ",
        " capitulos ", " capítulos ",
    ];
    const ENGLISH_WORDS: &[&str] = &[
        " the ", " and ", " that ", " with ", " from ", " his ", " her ", " their ", " which ",
        " into ", " about ", " after ", " before ", " while ", " however ", " although ",
        " because ", " through ", " becomes ", " world ",
    ];

    let mut spanish_score: usize = SPANISH_WORDS.iter().filter(|w| padded.contains(*w)).count();
    if lower.contains('¿') || lower.contains('¡') {
        spanish_score += 1;
    }
    if lower.contains('ñ') {
        spanish_score += 1;
    }
    if ['á', 'é', 'í', 'ó', 'ú'].iter().any(|c| lower.contains(*c)) {
        spanish_score += 1;
    }

    let english_score: usize = ENGLISH_WORDS.iter().filter(|w| padded.contains(*w)).count();

    spanish_score >= 2 && spanish_score > english_score
}

pub fn translate_genre_label(genre: &str) -> String {
    match normalize_text_key(genre).as_str() {
        "action" => "Accion".to_string(),
        "adventure" => "Aventura".to_string(),
        "comedy" => "Comedia".to_string(),
        "drama" => "Drama".to_string(),
        "ecchi" => "Ecchi".to_string(),
        "fantasy" => "Fantasia".to_string(),
        "horror" => "Terror".to_string(),
        "mahou_shoujo" => "Chicas magicas".to_string(),
        "mecha" => "Mecha".to_string(),
        "music" => "Musica".to_string(),
        "mystery" => "Misterio".to_string(),
        "psychological" => "Psicologico".to_string(),
        "romance" => "Romance".to_string(),
        "sci_fi" => "Ciencia ficcion".to_string(),
        "slice_of_life" => "Vida cotidiana".to_string(),
        "sports" => "Deportes".to_string(),
        "supernatural" => "Sobrenatural".to_string(),
        "thriller" => "Suspenso".to_string(),
        "award_winning" => "Premiada".to_string(),
        "boys_love" => "Boys love".to_string(),
        "girls_love" => "Girls love".to_string(),
        "gourmet" => "Gastronomia".to_string(),
        "suspense" => "Suspenso".to_string(),
        "hentai" => "Hentai".to_string(),
        "erotica" => "Erotica".to_string(),
        _ => genre.to_string(),
    }
}

pub fn translate_status_label(status: &str) -> String {
    match normalize_text_key(status).as_str() {
        "finished" | "completed" => "Finalizado".to_string(),
        "airing" | "releasing" => "En emision".to_string(),
        "upcoming" | "not_yet_released" => "Proximamente".to_string(),
        "cancelled" => "Cancelado".to_string(),
        "unknown" => "Desconocido".to_string(),
        "watching" => "Viendo".to_string(),
        "plan_to_watch" => "Pendiente".to_string(),
        "dropped" => "Abandonado".to_string(),
        _ => status.to_string(),
    }
}

pub fn translate_type_label(anime_type: &str) -> String {
    match normalize_text_key(anime_type).as_str() {
        "tv" => "TV".to_string(),
        "movie" => "Pelicula".to_string(),
        "ova" => "OVA".to_string(),
        "ona" => "ONA".to_string(),
        "special" => "Especial".to_string(),
        "unknown" => "Desconocido".to_string(),
        _ => anime_type.to_string(),
    }
}

pub fn get_anime_entity_key(anime: &Value) -> String {
    if let Some(id) = anime.get("id").and_then(Value::as_i64).filter(|&i| i > 0) {
        return format!("local:{id}");
    }
    if let (Some(src), Some(ext)) = (
        anime.get("source").and_then(Value::as_str),
        anime.get("external_id").and_then(Value::as_i64),
    ) {
        return format!("{}:{ext}", src.to_lowercase());
    }
    let raw_title = anime
        .get("title")
        .or_else(|| anime.get("title_romaji"))
        .or_else(|| anime.get("title_english"))
        .and_then(Value::as_str)
        .unwrap_or("anime");
    let year = anime
        .get("year")
        .and_then(Value::as_i64)
        .map(|y| y.to_string())
        .unwrap_or_else(|| "unknown".to_string());
    format!("external:{}:{year}", normalize_text_key(raw_title))
}

pub fn get_effective_translation_settings(db_dir: &Path) -> EffectiveTranslationSettings {
    let stored = load_settings(db_dir).translation;
    let enabled = match env::var("LIBRETRANSLATE_ENABLED").as_deref() {
        Ok("false") => false,
        Ok("true") => true,
        _ => stored.enabled,
    };
    let configured_url = env::var("LIBRETRANSLATE_URL").unwrap_or(stored.url);
    let validated = validate_local_service_url(&configured_url);
    let url = if validated.valid {
        validated.url
    } else {
        "http://localhost:5001".to_string()
    };
    let api_key = env::var("LIBRETRANSLATE_API_KEY").unwrap_or(stored.api_key);
    let timeout_ms = env::var("LIBRETRANSLATE_TIMEOUT_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|&n| n > 0)
        .unwrap_or_else(|| stored.timeout_ms.clamp(3000, 15000));

    EffectiveTranslationSettings {
        enabled,
        auto_start: stored.auto_start,
        provider: "libretranslate".to_string(),
        url,
        api_key,
        target_language: "es".to_string(),
        timeout_ms,
        cache_enabled: stored.cache_enabled,
        translate_synopsis: stored.translate_synopsis,
        translate_genres: stored.translate_genres,
        translate_statuses: stored.translate_statuses,
    }
}

async fn read_cached_translation(
    db: &Database,
    entity_key: String,
    field: String,
    target_language: String,
    hash: String,
) -> Option<String> {
    db.run(move |conn| {
        let row: Option<String> = conn
            .query_row(
                "SELECT translated_text FROM anime_translations
                 WHERE entity_key = ?1 AND field = ?2 AND target_language = ?3
                   AND source_hash = ?4 AND status = 'translated'
                 LIMIT 1",
                params![entity_key, field, target_language, hash],
                |r| r.get(0),
            )
            .optional()?;
        Ok(row)
    })
    .await
    .ok()
    .flatten()
}

#[allow(clippy::too_many_arguments)]
async fn write_cached_translation(
    db: &Database,
    anime_id: Option<i64>,
    entity_key: String,
    field: String,
    target_language: String,
    hash: String,
    source_text: String,
    translated_text: String,
    provider: String,
) {
    let _ = db
        .run(move |conn| {
            let local_anime_id: Option<i64> = match anime_id.filter(|&id| id > 0) {
                Some(id) => conn
                    .query_row("SELECT id FROM anime WHERE id = ?1 LIMIT 1", params![id], |r| r.get(0))
                    .optional()?,
                None => None,
            };
            conn.execute(
                "INSERT INTO anime_translations (
                    anime_id, entity_key, field, source_language, target_language,
                    source_hash, source_text, translated_text, provider, status, updated_at
                 ) VALUES (?1, ?2, ?3, 'auto', ?4, ?5, ?6, ?7, ?8, 'translated', CURRENT_TIMESTAMP)
                 ON CONFLICT(entity_key, field, target_language, source_hash)
                 DO UPDATE SET
                   translated_text = excluded.translated_text,
                   provider = excluded.provider,
                   status = 'translated',
                   error_message = NULL,
                   updated_at = CURRENT_TIMESTAMP",
                params![
                    local_anime_id,
                    entity_key,
                    field,
                    target_language,
                    hash,
                    source_text,
                    translated_text,
                    provider
                ],
            )?;
            Ok(())
        })
        .await;
}

#[allow(clippy::too_many_arguments)]
pub async fn translate_text_for_anime(
    db: &Database,
    no_redirect_client: &Client,
    settings: &EffectiveTranslationSettings,
    anime_id: Option<i64>,
    entity_key: &str,
    field: &str,
    raw_text: Option<&str>,
) -> TranslationResult {
    let text = raw_text.unwrap_or("").trim().to_string();
    if text.is_empty() {
        return TranslationResult {
            text: String::new(),
            translated: false,
            provider: settings.provider.clone(),
            cached: false,
            status: "empty".to_string(),
        };
    }
    if !settings.enabled || (field == "synopsis" && !settings.translate_synopsis) {
        return TranslationResult {
            text,
            translated: false,
            provider: settings.provider.clone(),
            cached: false,
            status: "disabled".to_string(),
        };
    }
    if text.chars().count() < 30 || is_probably_spanish(&text) {
        return TranslationResult {
            text,
            translated: false,
            provider: settings.provider.clone(),
            cached: false,
            status: "spanish_source".to_string(),
        };
    }

    let hash = source_hash(&text);
    if settings.cache_enabled {
        if let Some(cached) = read_cached_translation(
            db,
            entity_key.to_string(),
            field.to_string(),
            settings.target_language.clone(),
            hash.clone(),
        )
        .await
        {
            return TranslationResult {
                text: cached,
                translated: true,
                provider: settings.provider.clone(),
                cached: true,
                status: "cached".to_string(),
            };
        }
    }

    if now_ms() < LIBRETRANSLATE_UNAVAILABLE_UNTIL_MS.load(Ordering::Relaxed) {
        return TranslationResult {
            text,
            translated: false,
            provider: settings.provider.clone(),
            cached: false,
            status: "provider_unavailable".to_string(),
        };
    }

    let endpoint = format!("{}/translate", get_libretranslate_api_base_url(&settings.url));
    let timeout = Duration::from_millis(settings.timeout_ms.max(8000));

    let mut source_lang = "auto";
    let mut attempt = 0u8;
    loop {
        let mut payload = json!({
            "q": text,
            "source": source_lang,
            "target": settings.target_language,
            "format": "text"
        });
        if !settings.api_key.is_empty() {
            payload["api_key"] = Value::String(settings.api_key.clone());
        }

        match no_redirect_client
            .post(&endpoint)
            .timeout(timeout)
            .header("User-Agent", "MapleVault-Local-Client")
            .json(&payload)
            .send()
            .await
        {
            Ok(res) if res.status().is_success() => {
                let body: Value = res.json().await.unwrap_or(Value::Null);
                let translated = body
                    .get("translatedText")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("")
                    .to_string();
                if translated.is_empty() {
                    return TranslationResult {
                        text,
                        translated: false,
                        provider: settings.provider.clone(),
                        cached: false,
                        status: "error".to_string(),
                    };
                }
                reset_libretranslate_backoff();
                if settings.cache_enabled {
                    write_cached_translation(
                        db,
                        anime_id,
                        entity_key.to_string(),
                        field.to_string(),
                        settings.target_language.clone(),
                        hash,
                        text,
                        translated.clone(),
                        settings.provider.clone(),
                    )
                    .await;
                }
                return TranslationResult {
                    text: translated,
                    translated: true,
                    provider: settings.provider.clone(),
                    cached: false,
                    status: "translated".to_string(),
                };
            }
            Ok(res) if res.status() == reqwest::StatusCode::BAD_REQUEST && attempt == 0 => {
                // With --load-only en,es, langdetect may misclassify Japanese romaji names as an unloaded language.
                source_lang = "en";
                attempt += 1;
                continue;
            }
            Ok(_) => {
                LIBRETRANSLATE_UNAVAILABLE_UNTIL_MS.store(now_ms() + 60_000, Ordering::Relaxed);
                return TranslationResult {
                    text,
                    translated: false,
                    provider: settings.provider.clone(),
                    cached: false,
                    status: "provider_unavailable".to_string(),
                };
            }
            Err(_err) => {
                // Back off on both connection failures and timeouts so offline LibreTranslate never stalls UI navigation
                LIBRETRANSLATE_UNAVAILABLE_UNTIL_MS.store(now_ms() + 60_000, Ordering::Relaxed);
                return TranslationResult {
                    text,
                    translated: false,
                    provider: settings.provider.clone(),
                    cached: false,
                    status: "provider_unavailable".to_string(),
                };
            }
        }
    }
}

fn translate_genres_array(anime: &Value, settings: &EffectiveTranslationSettings) -> Vec<Value> {
    anime
        .get("genres")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|g| {
                    let out = if settings.translate_genres {
                        translate_genre_label(g)
                    } else {
                        g.to_string()
                    };
                    Value::String(out)
                })
                .collect()
        })
        .unwrap_or_default()
}

async fn read_cached_translations_batch(
    db: &Database,
    keys_and_hashes: Vec<(String, String)>,
    field: String,
    target_language: String,
) -> HashMap<(String, String), String> {
    if keys_and_hashes.is_empty() {
        return HashMap::new();
    }
    let unique_keys: Vec<String> = {
        let mut seen = std::collections::HashSet::new();
        keys_and_hashes
            .iter()
            .filter_map(|(k, _)| {
                if seen.insert(k.clone()) {
                    Some(k.clone())
                } else {
                    None
                }
            })
            .collect()
    };
    let expected: std::collections::HashSet<(String, String)> =
        keys_and_hashes.into_iter().collect();

    db.run(move |conn| {
        let placeholders = vec!["?"; unique_keys.len()].join(", ");
        let sql = format!(
            "SELECT entity_key, source_hash, translated_text
             FROM anime_translations
             WHERE field = ? AND target_language = ? AND status = 'translated'
               AND entity_key IN ({placeholders})"
        );
        let mut sql_params: Vec<SqlValue> = Vec::with_capacity(2 + unique_keys.len());
        sql_params.push(SqlValue::Text(field));
        sql_params.push(SqlValue::Text(target_language));
        for k in unique_keys {
            sql_params.push(SqlValue::Text(k));
        }
        let mut stmt = conn.prepare(&sql)?;
        let mut map = HashMap::new();
        for row in stmt.query_map(params_from_iter(sql_params), |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })? {
            let (ek, sh, txt) = row?;
            if expected.contains(&(ek.clone(), sh.clone())) {
                map.insert((ek, sh), txt);
            }
        }
        Ok(map)
    })
    .await
    .unwrap_or_default()
}

pub async fn decorate_anime_cached_only(
    db: &Database,
    settings: &EffectiveTranslationSettings,
    mut anime: Value,
) -> Value {
    let entity_key = get_anime_entity_key(&anime);
    let original_synopsis = anime
        .get("synopsis_original")
        .or_else(|| anime.get("synopsis"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();

    let (final_synopsis, status, translated, cached) = if original_synopsis.is_empty() {
        (String::new(), "empty", false, false)
    } else if !settings.enabled || !settings.translate_synopsis {
        (original_synopsis.clone(), "disabled", false, false)
    } else if original_synopsis.chars().count() < 30 || is_probably_spanish(&original_synopsis) {
        (original_synopsis.clone(), "spanish_source", false, false)
    } else {
        let hash = source_hash(&original_synopsis);
        let cached_opt = if settings.cache_enabled {
            read_cached_translation(
                db,
                entity_key,
                "synopsis".to_string(),
                settings.target_language.clone(),
                hash,
            )
            .await
        } else {
            None
        };
        if let Some(hit) = cached_opt {
            (hit, "cached", true, true)
        } else if now_ms() < LIBRETRANSLATE_UNAVAILABLE_UNTIL_MS.load(Ordering::Relaxed) {
            (original_synopsis.clone(), "provider_unavailable", false, false)
        } else {
            (original_synopsis.clone(), "pending", false, false)
        }
    };

    let genres_es = translate_genres_array(&anime, settings);
    let status_label_es = anime.get("status").and_then(Value::as_str).map(|s| {
        if settings.translate_statuses {
            translate_status_label(s)
        } else {
            s.to_string()
        }
    });
    let type_label_es = anime
        .get("type")
        .and_then(Value::as_str)
        .map(translate_type_label);

    if let Some(obj) = anime.as_object_mut() {
        if !original_synopsis.is_empty() {
            obj.insert("synopsis_original".to_string(), Value::String(original_synopsis));
        }
        obj.insert("synopsis_es".to_string(), Value::String(final_synopsis.clone()));
        obj.insert("synopsis".to_string(), Value::String(final_synopsis));
        obj.insert("genres_es".to_string(), Value::Array(genres_es));
        if let Some(lbl) = status_label_es {
            obj.insert("status_label_es".to_string(), Value::String(lbl));
        }
        if let Some(tlbl) = type_label_es {
            obj.insert("type_label_es".to_string(), Value::String(tlbl));
        }
        obj.insert(
            "translation".to_string(),
            json!({
                "provider": settings.provider,
                "synopsisStatus": status,
                "synopsisTranslated": translated,
                "synopsisCached": cached
            }),
        );
    }
    anime
}

pub async fn decorate_anime_with_spanish_translation(
    db: &Database,
    no_redirect_client: &Client,
    settings: &EffectiveTranslationSettings,
    mut anime: Value,
) -> Value {
    let entity_key = get_anime_entity_key(&anime);
    let anime_id = anime.get("id").and_then(Value::as_i64);
    let original_synopsis = anime
        .get("synopsis_original")
        .or_else(|| anime.get("synopsis"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    let tr = translate_text_for_anime(
        db,
        no_redirect_client,
        settings,
        anime_id,
        &entity_key,
        "synopsis",
        Some(&original_synopsis),
    )
    .await;

    let genres_es = translate_genres_array(&anime, settings);
    let status_label_es = anime.get("status").and_then(Value::as_str).map(|s| {
        if settings.translate_statuses {
            translate_status_label(s)
        } else {
            s.to_string()
        }
    });
    let type_label_es = anime
        .get("type")
        .and_then(Value::as_str)
        .map(translate_type_label);

    if let Some(obj) = anime.as_object_mut() {
        let final_synopsis = if tr.text.is_empty() {
            original_synopsis.clone()
        } else {
            tr.text.clone()
        };
        if !original_synopsis.is_empty() {
            obj.insert("synopsis_original".to_string(), Value::String(original_synopsis));
        }
        obj.insert("synopsis_es".to_string(), Value::String(final_synopsis.clone()));
        obj.insert("synopsis".to_string(), Value::String(final_synopsis));
        obj.insert("genres_es".to_string(), Value::Array(genres_es));
        if let Some(lbl) = status_label_es {
            obj.insert("status_label_es".to_string(), Value::String(lbl));
        }
        if let Some(tlbl) = type_label_es {
            obj.insert("type_label_es".to_string(), Value::String(tlbl));
        }
        obj.insert(
            "translation".to_string(),
            json!({
                "provider": tr.provider,
                "synopsisStatus": tr.status,
                "synopsisTranslated": tr.translated,
                "synopsisCached": tr.cached
            }),
        );
    }
    anime
}

pub async fn decorate_anime_list_with_spanish_translation(
    db: &Database,
    no_redirect_client: &Client,
    db_dir: &Path,
    rows: Vec<Value>,
    max_rows_to_translate: usize,
) -> Vec<Value> {
    let settings = get_effective_translation_settings(db_dir);
    let mut cached_map: HashMap<(String, String), String> = HashMap::new();

    if settings.cache_enabled && settings.enabled && settings.translate_synopsis && !rows.is_empty() {
        let mut pairs = Vec::new();
        for row in &rows {
            let syn = row
                .get("synopsis_original")
                .or_else(|| row.get("synopsis"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if syn.chars().count() >= 30 && !is_probably_spanish(syn) {
                pairs.push((get_anime_entity_key(row), source_hash(syn)));
            }
        }
        if !pairs.is_empty() {
            cached_map = read_cached_translations_batch(
                db,
                pairs,
                "synopsis".to_string(),
                settings.target_language.clone(),
            )
            .await;
        }
    }

    let mut out = Vec::with_capacity(rows.len());

    for (idx, mut row) in rows.into_iter().enumerate() {
        let entity_key = get_anime_entity_key(&row);
        let original_syn = row
            .get("synopsis_original")
            .or_else(|| row.get("synopsis"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let hash = if !original_syn.is_empty() {
            source_hash(&original_syn)
        } else {
            String::new()
        };
        let batch_hit = if !hash.is_empty() {
            cached_map.get(&(entity_key.clone(), hash)).cloned()
        } else {
            None
        };

        if let Some(cached_text) = batch_hit {
            let genres_es = translate_genres_array(&row, &settings);
            let status_label_es = row.get("status").and_then(Value::as_str).map(|s| {
                if settings.translate_statuses {
                    translate_status_label(s)
                } else {
                    s.to_string()
                }
            });
            let type_label_es = row
                .get("type")
                .and_then(Value::as_str)
                .map(translate_type_label);
            if let Some(obj) = row.as_object_mut() {
                if !original_syn.is_empty() {
                    obj.insert("synopsis_original".to_string(), Value::String(original_syn));
                }
                obj.insert("synopsis_es".to_string(), Value::String(cached_text.clone()));
                obj.insert("synopsis".to_string(), Value::String(cached_text));
                obj.insert("genres_es".to_string(), Value::Array(genres_es));
                if let Some(lbl) = status_label_es {
                    obj.insert("status_label_es".to_string(), Value::String(lbl));
                }
                if let Some(tlbl) = type_label_es {
                    obj.insert("type_label_es".to_string(), Value::String(tlbl));
                }
                obj.insert(
                    "translation".to_string(),
                    json!({
                        "provider": settings.provider,
                        "synopsisStatus": "cached",
                        "synopsisTranslated": true,
                        "synopsisCached": true
                    }),
                );
            }
            out.push(row);
        } else if idx >= max_rows_to_translate {
            let genres_es = translate_genres_array(&row, &settings);
            let status_label_es = row.get("status").and_then(Value::as_str).map(|s| {
                if settings.translate_statuses {
                    translate_status_label(s)
                } else {
                    s.to_string()
                }
            });
            let type_label_es = row
                .get("type")
                .and_then(Value::as_str)
                .map(translate_type_label);
            if let Some(obj) = row.as_object_mut() {
                if let Some(syn) = obj
                    .get("synopsis_original")
                    .or_else(|| obj.get("synopsis"))
                    .cloned()
                {
                    obj.insert("synopsis_original".to_string(), syn.clone());
                    obj.entry("synopsis_es").or_insert(syn);
                }
                obj.insert("genres_es".to_string(), Value::Array(genres_es));
                if let Some(lbl) = status_label_es {
                    obj.insert("status_label_es".to_string(), Value::String(lbl));
                }
                if let Some(tlbl) = type_label_es {
                    obj.insert("type_label_es".to_string(), Value::String(tlbl));
                }
                obj.insert(
                    "translation".to_string(),
                    json!({
                        "provider": settings.provider,
                        "synopsisStatus": "deferred",
                        "synopsisTranslated": false,
                        "synopsisCached": false
                    }),
                );
            }
            out.push(row);
        } else {
            out.push(
                decorate_anime_with_spanish_translation(db, no_redirect_client, &settings, row)
                    .await,
            );
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn label_maps_and_spanish_heuristic_match_node() {
        assert_eq!(translate_genre_label("Sci-Fi"), "Ciencia ficcion");
        assert_eq!(translate_genre_label("Slice of Life"), "Vida cotidiana");
        assert_eq!(translate_genre_label("Mystery"), "Misterio");
        assert_eq!(translate_status_label("airing"), "En emision");
        assert_eq!(translate_status_label("plan_to_watch"), "Pendiente");
        assert_eq!(translate_type_label("movie"), "Pelicula");
        assert!(is_probably_spanish("Una joven maga viaja por el mundo con sus amigos."));
        assert!(is_probably_spanish("Después de derrotar al rey demonio, la protagonista busca un nuevo hogar."));
        assert!(!is_probably_spanish("An elf mage travels northward after defeating the Demon King."));
        assert!(!is_probably_spanish("A young barista opens a cozy café with his fiancé after discovering a cliché map to El Dorado."));
        assert!(!is_probably_spanish("Ash leaves home to catch every Pokémon and challenge the league champion."));
    }

    #[tokio::test]
    async fn retries_with_en_on_400_and_caches_result() {
        use axum::{routing::post, Json, Router};
        use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
        use std::sync::Arc;

        reset_libretranslate_backoff();

        let calls = Arc::new(AtomicUsize::new(0));
        let calls_clone = calls.clone();
        let app = Router::new().route(
            "/translate",
            post(move |Json(payload): Json<Value>| {
                let calls_inner = calls_clone.clone();
                async move {
                    calls_inner.fetch_add(1, AtomicOrdering::SeqCst);
                    if payload.get("source").and_then(Value::as_str) == Some("auto") {
                        (
                            reqwest::StatusCode::BAD_REQUEST,
                            Json(json!({ "error": "xx is not supported" })),
                        )
                    } else {
                        (
                            reqwest::StatusCode::OK,
                            Json(json!({ "translatedText": "Una historia sobre un mundo antiguo." })),
                        )
                    }
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let dir = tempdir().unwrap();
        let db = Database::open(dir.path().join("database.sqlite")).unwrap();
        db.init_schema().await.unwrap();
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();

        let settings = EffectiveTranslationSettings {
            enabled: true,
            auto_start: false,
            provider: "libretranslate".to_string(),
            url: format!("http://{addr}"),
            api_key: String::new(),
            target_language: "es".to_string(),
            timeout_ms: 3000,
            cache_enabled: true,
            translate_synopsis: true,
            translate_genres: true,
            translate_statuses: true,
        };

        let text = "Sousou no Frieren tells a quiet story about an ancient world and her memories.";
        let first = translate_text_for_anime(
            &db,
            &client,
            &settings,
            None,
            "anilist:test-retry",
            "synopsis",
            Some(text),
        )
        .await;
        assert_eq!(first.status, "translated");
        assert!(first.translated);
        assert!(!first.cached);
        assert_eq!(first.text, "Una historia sobre un mundo antiguo.");
        assert_eq!(calls.load(AtomicOrdering::SeqCst), 2);

        let second = translate_text_for_anime(
            &db,
            &client,
            &settings,
            None,
            "anilist:test-retry",
            "synopsis",
            Some(text),
        )
        .await;
        assert_eq!(second.status, "cached");
        assert!(second.translated);
        assert!(second.cached);
        assert_eq!(second.text, "Una historia sobre un mundo antiguo.");
        assert_eq!(calls.load(AtomicOrdering::SeqCst), 2);

        server.abort();
    }

    #[tokio::test]
    async fn cache_hit_and_deferred_decoration_work() {
        let dir = tempdir().unwrap();
        let db = Database::open(dir.path().join("database.sqlite")).unwrap();
        db.init_schema().await.unwrap();
        let client = Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();

        let text = "An elf mage travels northward after defeating the Demon King with her party.";
        let hash = source_hash(text);
        write_cached_translation(
            &db,
            None,
            "manga:mangadex:abc".to_string(),
            "synopsis".to_string(),
            "es".to_string(),
            hash,
            text.to_string(),
            "Una maga elfa viaja al norte.".to_string(),
            "libretranslate".to_string(),
        )
        .await;

        let settings = EffectiveTranslationSettings {
            enabled: true,
            auto_start: false,
            provider: "libretranslate".to_string(),
            url: "http://127.0.0.1:59999".to_string(),
            api_key: String::new(),
            target_language: "es".to_string(),
            timeout_ms: 3000,
            cache_enabled: true,
            translate_synopsis: true,
            translate_genres: true,
            translate_statuses: true,
        };

        let hit = translate_text_for_anime(
            &db,
            &client,
            &settings,
            None,
            "manga:mangadex:abc",
            "synopsis",
            Some(text),
        )
        .await;
        assert_eq!(hit.status, "cached");
        assert!(hit.translated);
        assert!(hit.cached);
        assert_eq!(hit.text, "Una maga elfa viaja al norte.");

        let deferred = decorate_anime_list_with_spanish_translation(
            &db,
            &client,
            dir.path(),
            vec![json!({ "id": 1, "title": "Frieren", "genres": ["Adventure"], "status": "finished", "type": "tv", "synopsis": "abc" })],
            0,
        )
        .await;
        assert_eq!(deferred[0]["genres_es"][0], "Aventura");
        assert_eq!(deferred[0]["status_label_es"], "Finalizado");
        assert_eq!(deferred[0]["type_label_es"], "TV");
        assert_eq!(deferred[0]["translation"]["synopsisStatus"], "deferred");
    }
}
