use chrono::Utc;
use reqwest::Client;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::Path;
use std::time::Duration;

use crate::chatbot::secret_store;
use crate::db::{Database, DbError};
use crate::validators::{validate_local_service_url, UrlValidationResult};
use url::Url;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredTranslationSettings {
    pub enabled: bool,
    pub auto_start: bool,
    pub provider: String,
    pub url: String,
    pub api_key: String,
    pub timeout_ms: u64,
    pub cache_enabled: bool,
    pub translate_synopsis: bool,
    pub translate_genres: bool,
    pub translate_statuses: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    pub theme: String,
    pub language: String,
    pub close_behavior: String,
    pub translation: StoredTranslationSettings,
}

impl Default for AppSettings {
    fn default() -> Self {
        let is_test = env::var("NODE_ENV").as_deref() == Ok("test")
            || env::var("VITEST").as_deref() == Ok("true");
        let default_url = env::var("LIBRETRANSLATE_URL")
            .unwrap_or_else(|_| "http://localhost:5001".to_string());
        let default_key = env::var("LIBRETRANSLATE_API_KEY").unwrap_or_default();
        let timeout_ms = env::var("LIBRETRANSLATE_TIMEOUT_MS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(5000)
            .clamp(3000, 15000);

        Self {
            theme: "violet".to_string(),
            language: "es".to_string(),
            close_behavior: "ask".to_string(),
            translation: StoredTranslationSettings {
                enabled: !is_test,
                auto_start: !is_test,
                provider: "libretranslate".to_string(),
                url: default_url,
                api_key: default_key,
                timeout_ms,
                cache_enabled: true,
                translate_synopsis: true,
                translate_genres: true,
                translate_statuses: true,
            },
        }
    }
}

pub fn normalize_theme(value: Option<&str>, fallback: &str) -> String {
    match value {
        Some("violet") => "violet".to_string(),
        Some("ember") => "ember".to_string(),
        _ => {
            if fallback == "ember" {
                "ember".to_string()
            } else {
                "violet".to_string()
            }
        }
    }
}

pub fn normalize_close_behavior(value: Option<&str>, fallback: &str) -> String {
    match value {
        Some("ask") => "ask".to_string(),
        Some("minimize") => "minimize".to_string(),
        Some("quit") => "quit".to_string(),
        _ => match fallback {
            "minimize" => "minimize".to_string(),
            "quit" => "quit".to_string(),
            _ => "ask".to_string(),
        },
    }
}

pub fn normalize_translation_settings(
    raw: Option<&Value>,
    fallback: &StoredTranslationSettings,
) -> StoredTranslationSettings {
    let Some(obj) = raw.and_then(Value::as_object) else {
        return fallback.clone();
    };

    let candidate_url = obj
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or(&fallback.url)
        .trim();
    let validated = validate_local_service_url(candidate_url);
    let url = if validated.valid {
        validated.url
    } else {
        let fb = validate_local_service_url(&fallback.url);
        if fb.valid {
            fb.url
        } else {
            "http://localhost:5001".to_string()
        }
    };

    let api_key = match obj.get("apiKey").and_then(Value::as_str) {
        Some(k) => k.chars().take(500).collect(),
        None => fallback.api_key.clone(),
    };
    let timeout_ms = obj
        .get("timeoutMs")
        .and_then(|v| v.as_f64())
        .map(|n| (n.round() as u64).clamp(3000, 15000))
        .unwrap_or(fallback.timeout_ms);

    StoredTranslationSettings {
        enabled: obj.get("enabled").and_then(Value::as_bool).unwrap_or(fallback.enabled),
        auto_start: obj
            .get("autoStart")
            .and_then(Value::as_bool)
            .unwrap_or(fallback.auto_start),
        provider: "libretranslate".to_string(),
        url,
        api_key,
        timeout_ms,
        cache_enabled: obj
            .get("cacheEnabled")
            .and_then(Value::as_bool)
            .unwrap_or(fallback.cache_enabled),
        translate_synopsis: obj
            .get("translateSynopsis")
            .and_then(Value::as_bool)
            .unwrap_or(fallback.translate_synopsis),
        translate_genres: obj
            .get("translateGenres")
            .and_then(Value::as_bool)
            .unwrap_or(fallback.translate_genres),
        translate_statuses: obj
            .get("translateStatuses")
            .and_then(Value::as_bool)
            .unwrap_or(fallback.translate_statuses),
    }
}

use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

static SETTINGS_CACHE: OnceLock<Mutex<HashMap<std::path::PathBuf, (Option<SystemTime>, AppSettings)>>> =
    OnceLock::new();

fn settings_cache() -> &'static Mutex<HashMap<std::path::PathBuf, (Option<SystemTime>, AppSettings)>> {
    SETTINGS_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn load_settings(db_dir: &Path) -> AppSettings {
    if !db_dir.exists() {
        let _ = fs::create_dir_all(db_dir);
    }
    let path = db_dir.join("settings.json");
    let mtime = fs::metadata(&path).and_then(|m| m.modified()).ok();
    if let Some(m) = mtime {
        if let Ok(cache) = settings_cache().lock() {
            if let Some((cached_mtime, cached_val)) = cache.get(&path) {
                if *cached_mtime == Some(m) {
                    return cached_val.clone();
                }
            }
        }
    }
    let defaults = AppSettings::default();
    if !path.exists() {
        let _ = save_settings(db_dir, &defaults);
        return defaults;
    }

    let Ok(content) = fs::read_to_string(&path) else {
        let _ = save_settings(db_dir, &defaults);
        return defaults;
    };
    let Ok(raw) = serde_json::from_str::<Value>(&content) else {
        let _ = save_settings(db_dir, &defaults);
        return defaults;
    };

    let stored_theme = raw.get("theme").and_then(Value::as_str);
    let stored_lang = raw.get("language").and_then(Value::as_str);
    let normalized = AppSettings {
        theme: normalize_theme(stored_theme, &defaults.theme),
        language: "es".to_string(),
        close_behavior: normalize_close_behavior(
            raw.get("closeBehavior").and_then(Value::as_str),
            &defaults.close_behavior,
        ),
        translation: normalize_translation_settings(raw.get("translation"), &defaults.translation),
    };

    if stored_theme != Some(normalized.theme.as_str()) || stored_lang != Some("es") {
        let _ = save_settings(db_dir, &normalized);
    }
    if let Ok(mut cache) = settings_cache().lock() {
        let new_mtime = fs::metadata(&path).and_then(|m| m.modified()).ok();
        cache.insert(path, (new_mtime, normalized.clone()));
    }
    normalized
}

pub fn save_settings(db_dir: &Path, settings: &AppSettings) -> Result<(), String> {
    if !db_dir.exists() {
        fs::create_dir_all(db_dir).map_err(|e| e.to_string())?;
    }
    let path = db_dir.join("settings.json");
    let content = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
    fs::write(&path, content).map_err(|e| e.to_string())?;
    if let Ok(mut cache) = settings_cache().lock() {
        let mtime = fs::metadata(&path).and_then(|m| m.modified()).ok();
        cache.insert(path, (mtime, settings.clone()));
    }
    Ok(())
}

// =========================================================================
// AI Settings (`ai_settings` SQLite table)
// =========================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AISettings {
    pub provider: String,
    pub model: String,
    pub url: String,
    pub temperature: f64,
    pub context_limit: i64,
    pub max_tokens: i64,
    pub enabled: bool,
}

impl Default for AISettings {
    fn default() -> Self {
        Self {
            provider: "gemini_flash".to_string(),
            model: "gemini-2.5-flash-lite".to_string(),
            url: "https://generativelanguage.googleapis.com".to_string(),
            temperature: 0.1,
            context_limit: 8192,
            max_tokens: 512,
            enabled: false,
        }
    }
}

pub const ALLOWED_AI_PROVIDERS: &[&str] = &["anthropic_haiku", "gemini_flash"];

pub fn default_ai_model(provider: &str) -> &'static str {
    match provider {
        "anthropic_haiku" => "claude-haiku-4-5",
        _ => "gemini-2.5-flash-lite",
    }
}

pub fn default_ai_url(provider: &str) -> &'static str {
    match provider {
        "anthropic_haiku" => "https://api.anthropic.com",
        _ => "https://generativelanguage.googleapis.com",
    }
}

pub fn normalize_ai_provider(raw: Option<&str>) -> Result<String, String> {
    let Some(p) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok("gemini_flash".to_string());
    };
    let lower = p.to_ascii_lowercase();
    if ALLOWED_AI_PROVIDERS.contains(&lower.as_str()) {
        Ok(lower)
    } else {
        Err(format!(
            "Proveedor de IA no soportado: {p}. Permitidos: {}.",
            ALLOWED_AI_PROVIDERS.join(", ")
        ))
    }
}

pub fn validate_ai_model(model: &str) -> Result<String, String> {
    let trimmed = model.trim();
    if trimmed.is_empty() || trimmed.len() > 80 {
        return Err("El nombre del modelo debe tener entre 1 y 80 caracteres.".to_string());
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-'))
    {
        return Err("El nombre del modelo contiene caracteres no permitidos.".to_string());
    }
    Ok(trimmed.to_string())
}

fn local_llm_test_url_allowed() -> bool {
    env::var("NODE_ENV").as_deref() == Ok("test")
        || env::var("MAPLEVAULT_ALLOW_LOCAL_LLM_TEST_URL").as_deref() == Ok("1")
}

/// Strict SSRF guard for the 2 supported external AI APIs:
/// - `anthropic_haiku`: official `https://api.anthropic.com` (or loopback ONLY in test mode).
/// - `gemini_flash`: official `https://generativelanguage.googleapis.com` (or loopback ONLY in test mode).
pub fn validate_ai_provider_url(provider: &str, raw_url: &str) -> UrlValidationResult {
    match provider {
        "anthropic_haiku" | "gemini_flash" => {
            let trimmed = raw_url.trim();
            let candidate = if trimmed.is_empty() {
                default_ai_url(provider)
            } else {
                trimmed
            };

            let Ok(parsed) = Url::parse(candidate) else {
                return UrlValidationResult {
                    valid: false,
                    url: String::new(),
                    reason: Some("URL de proveedor de IA malformada.".to_string()),
                };
            };

            if !parsed.username().is_empty() || parsed.password().is_some() {
                return UrlValidationResult {
                    valid: false,
                    url: String::new(),
                    reason: Some("No se permiten credenciales embebidas en la URL.".to_string()),
                };
            }

            let expected_host = if provider == "anthropic_haiku" {
                "api.anthropic.com"
            } else {
                "generativelanguage.googleapis.com"
            };
            let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
            let path_ok = parsed.path().is_empty() || parsed.path() == "/";
            if parsed.scheme() == "https" && host == expected_host && path_ok && parsed.query().is_none() {
                let normalized = format!("https://{expected_host}");
                return UrlValidationResult {
                    valid: true,
                    url: normalized,
                    reason: None,
                };
            }

            if local_llm_test_url_allowed() {
                let local_check = validate_local_service_url(candidate);
                if local_check.valid {
                    return local_check;
                }
            }

            UrlValidationResult {
                valid: false,
                url: String::new(),
                reason: Some(format!(
                    "URL no permitida para {provider}. Solo se acepta https://{expected_host}."
                )),
            }
        }
        _ => UrlValidationResult {
            valid: false,
            url: String::new(),
            reason: Some(format!("Proveedor de IA no soportado: {provider}.")),
        },
    }
}

pub async fn get_ai_settings(db: &Database) -> Result<AISettings, DbError> {
    db.run(|conn| {
        let mut settings = AISettings::default();
        let mut stored_provider: Option<String> = None;
        let mut stored_model: Option<String> = None;
        let mut stmt = conn.prepare("SELECT key, value FROM ai_settings")?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (k, raw_val) = row?;
            let Ok(v) = serde_json::from_str::<Value>(&raw_val) else {
                continue;
            };
            match k.as_str() {
                "provider" => {
                    if let Some(s) = v.as_str() {
                        if ALLOWED_AI_PROVIDERS.contains(&s) {
                            stored_provider = Some(s.to_string());
                        }
                    }
                }
                "model" => {
                    if let Some(s) = v.as_str() {
                        if validate_ai_model(s).is_ok() {
                            stored_model = Some(s.to_string());
                        }
                    }
                }
                "url" => {
                    if let Some(s) = v.as_str() {
                        settings.url = s.to_string();
                    }
                }
                "temperature" => {
                    if let Some(n) = v.as_f64() {
                        settings.temperature = n;
                    }
                }
                "contextLimit" => {
                    if let Some(n) = v.as_i64() {
                        settings.context_limit = n;
                    }
                }
                "maxTokens" => {
                    if let Some(n) = v.as_i64() {
                        settings.max_tokens = n;
                    }
                }
                "enabled" => {
                    if let Some(b) = v.as_bool() {
                        settings.enabled = b;
                    }
                }
                _ => {}
            }
        }
        // Legacy databases that stored removed local providers fall back cleanly to disabled Gemini Flash.
        let (provider, model, url, enabled) = match stored_provider {
            Some(p) => (
                p.clone(),
                stored_model.unwrap_or_else(|| default_ai_model(&p).to_string()),
                settings.url,
                settings.enabled,
            ),
            None => (
                "gemini_flash".to_string(),
                "gemini-2.5-flash-lite".to_string(),
                "https://generativelanguage.googleapis.com".to_string(),
                false,
            ),
        };
        settings.provider = provider;
        settings.model = model;
        settings.url = url;
        settings.enabled = enabled;
        Ok(settings)
    })
    .await
}

pub async fn set_ai_settings(db: &Database, patch: &Value) -> Result<(), String> {
    let current = get_ai_settings(db).await.map_err(|e| e.to_string())?;
    let provider = match patch.get("provider").and_then(Value::as_str) {
        Some(raw) => normalize_ai_provider(Some(raw))?,
        None => current.provider.clone(),
    };
    let provider_changed = provider != current.provider;

    let raw_model = patch
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let model = match raw_model {
        Some(m) => validate_ai_model(m)?,
        None if provider_changed => default_ai_model(&provider).to_string(),
        None => current.model.clone(),
    };

    let candidate_url = match patch.get("url").and_then(Value::as_str) {
        Some(u) => u,
        None if provider_changed => default_ai_url(&provider),
        None => &current.url,
    };
    let validated = validate_ai_provider_url(&provider, candidate_url);
    if !validated.valid {
        return Err(validated
            .reason
            .unwrap_or_else(|| "URL de servicio no válida.".to_string()));
    }

    // Store/clear API key strictly in secret_store (OS keyring / scoped memory), NEVER SQLite.
    if patch.get("clearApiKey").and_then(Value::as_bool) == Some(true)
        && secret_store::is_supported_secret_provider(&provider)
    {
        secret_store::clear_api_key(&db.db_dir, &provider);
    }
    if let Some(raw_key) = patch.get("apiKey").and_then(Value::as_str) {
        let trimmed = raw_key.trim();
        if !trimmed.is_empty() {
            if !secret_store::is_supported_secret_provider(&provider) {
                return Err(format!("El proveedor {provider} no usa API key."));
            }
            secret_store::store_api_key(&db.db_dir, &provider, trimmed)?;
        }
    }

    let temperature = patch
        .get("temperature")
        .and_then(Value::as_f64)
        .unwrap_or(current.temperature)
        .clamp(0.0, 1.0);
    let context_limit = patch
        .get("contextLimit")
        .and_then(Value::as_i64)
        .unwrap_or(current.context_limit)
        .clamp(512, 32768);
    let max_tokens = patch
        .get("maxTokens")
        .and_then(Value::as_i64)
        .unwrap_or(current.max_tokens)
        .clamp(64, 4096);
    let enabled = patch
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(current.enabled);

    let entries = vec![
        ("provider", json!(provider)),
        ("model", json!(model)),
        ("url", json!(validated.url)),
        ("temperature", json!(temperature)),
        ("contextLimit", json!(context_limit)),
        ("maxTokens", json!(max_tokens)),
        ("enabled", json!(enabled)),
    ];

    db.with_transaction(move |conn| {
        for (k, v) in entries {
            let serialized = serde_json::to_string(&v).unwrap_or_else(|_| "null".to_string());
            conn.execute(
                "INSERT INTO ai_settings (key, value, updated_at) VALUES (?1, ?2, CURRENT_TIMESTAMP)
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=CURRENT_TIMESTAMP",
                params![k, serialized],
            )?;
        }
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())
}

pub async fn reset_ai_settings(db: &Database) -> Result<(), DbError> {
    secret_store::clear_api_keys(&db.db_dir);
    db.run(|conn| {
        conn.execute("DELETE FROM ai_settings", [])?;
        Ok(())
    })
    .await
}

pub fn get_ai_connectivity_endpoint(base_url: &str, provider: Option<&str>, model: Option<&str>) -> String {
    let base = base_url.trim_end_matches('/');
    match provider {
        Some("anthropic_haiku") => format!("{base}/v1/models"),
        _ => {
            let m = model.filter(|s| !s.is_empty()).unwrap_or("gemini-2.5-flash-lite");
            format!("{base}/v1beta/models/{m}")
        }
    }
}

// =========================================================================
// LibreTranslate Runtime Status (Non-blocking, degraded gracefully)
// =========================================================================

pub async fn check_libretranslate_status(db_dir: &Path, client: &Client) -> Value {
    let app_settings = load_settings(db_dir);
    let url = app_settings.translation.url.trim_end_matches('/').to_string();
    if !app_settings.translation.enabled {
        return json!({
            "state": "disabled",
            "url": url
        });
    }

    let install_hint = "LibreTranslate no esta instalado, no esta disponible o no tiene el modelo hacia espanol. Puedes instalar el componente opcional y el modelo translate-en_es desde Ajustes > Traduccion de metadata.";

    let probe_url = format!("{url}/languages");
    let res = match client
        .get(&probe_url)
        .timeout(Duration::from_millis(700))
        .send()
        .await
    {
        Ok(r) => r,
        Err(err) => {
            return json!({
                "state": "unavailable",
                "url": url,
                "lastError": err.to_string(),
                "installHint": install_hint
            });
        }
    };

    if !res.status().is_success() {
        return json!({
            "state": "unavailable",
            "url": url,
            "lastError": format!("LibreTranslate respondio con estado {}", res.status().as_u16()),
            "installHint": install_hint
        });
    }

    let data: Value = res.json().await.unwrap_or(Value::Null);
    let languages = if let Some(arr) = data.as_array() {
        arr.clone()
    } else if let Some(arr) = data.get("languages").and_then(Value::as_array) {
        arr.clone()
    } else {
        Vec::new()
    };

    let supports_es = languages.iter().any(|lang| {
        lang.get("targets")
            .and_then(Value::as_array)
            .map(|targets| targets.iter().any(|t| t.as_str() == Some("es")))
            .unwrap_or(false)
    });

    if !supports_es {
        return json!({
            "state": "unavailable",
            "url": url,
            "lastError": "LibreTranslate esta activo, pero no tiene instalado un modelo hacia \"es\"",
            "installHint": install_hint
        });
    }

    json!({
        "state": "already_running",
        "url": url
    })
}

pub fn translation_install_status() -> Value {
    json!({
        "state": "idle"
    })
}

pub fn start_translation_install_non_windows() -> Value {
    json!({
        "state": "unsupported",
        "message": "La instalacion automatica de LibreTranslate esta disponible actualmente en Windows."
    })
}

// =========================================================================
// Assistant Initial Memory & User Soul Profile
// =========================================================================

pub async fn seed_initial_memory_and_profile(db: &Database) -> Result<Value, DbError> {
    db.with_transaction(|conn| {
        let base_rules = json!([
            "No inventes datos que no esten en SQLite o en una fuente externa verificada.",
            "Toda accion de escritura requiere confirmacion con token."
        ]);
        let rules_json = serde_json::to_string(&base_rules).unwrap();
        conn.execute(
            "INSERT INTO assistant_memory (key, value, category, source, confidence, updated_at)
             VALUES ('system_instructions', ?1, 'system', 'seed', 100, CURRENT_TIMESTAMP)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=CURRENT_TIMESTAMP",
            params![rules_json],
        )?;

        let library_size: i64 =
            conn.query_row("SELECT COUNT(*) FROM anime", [], |r| r.get(0))?;
        let tracked_series: i64 =
            conn.query_row("SELECT COUNT(*) FROM user_list", [], |r| r.get(0))?;

        let mut status_stmt = conn.prepare(
            "SELECT watch_status, COUNT(*) FROM user_list GROUP BY watch_status",
        )?;
        let mut status_dist = serde_json::Map::new();
        for row in status_stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))? {
            let (st, c) = row?;
            status_dist.insert(st, json!(c));
        }

        let mut genre_stmt = conn.prepare(
            "SELECT g.name,
                    COUNT(*) as total,
                    SUM(CASE WHEN ul.watch_status = 'completed' THEN 1 ELSE 0 END) as completed,
                    SUM(CASE WHEN ul.favorite = 1 THEN 1 ELSE 0 END) as favorites,
                    SUM(CASE WHEN ul.watch_status = 'dropped' THEN 1 ELSE 0 END) as dropped,
                    AVG(CASE WHEN ul.user_score > 0 THEN ul.user_score END) as avg_score
             FROM user_list ul
             JOIN anime_genres ag ON ul.anime_id = ag.anime_id
             JOIN genres g ON ag.genre_id = g.id
             GROUP BY g.name
             ORDER BY total DESC, g.name ASC
             LIMIT 10",
        )?;
        let mut inferred_genres = Vec::new();
        let mut favorite_genres = Vec::new();
        let mut genre_weights: HashMap<String, f64> = HashMap::new();

        for row in genre_stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, Option<f64>>(5)?.unwrap_or(0.0),
            ))
        })? {
            let (genre, total, completed, favorites, dropped, avg_score) = row?;
            let weight = (completed as f64) * 1.5 + (favorites as f64) * 2.0 + avg_score * 0.5
                - (dropped as f64) * 1.0;
            genre_weights.insert(genre.clone(), weight);
            if favorite_genres.len() < 5 && weight >= 0.0 {
                favorite_genres.push(genre.clone());
            }
            inferred_genres.push(json!({
                "genre": genre,
                "total": total,
                "completed": completed,
                "favorites": favorites,
                "dropped": dropped,
                "averageUserScore": (avg_score * 10.0).round() / 10.0,
                "weight": (weight * 10.0).round() / 10.0
            }));
        }

        let existing_profile: Option<String> = conn
            .query_row(
                "SELECT value FROM assistant_memory WHERE key = 'user_soul_profile'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        let _ = existing_profile;

        let profile = json!({
            "generatedAt": Utc::now().to_rfc3339(),
            "librarySize": library_size,
            "trackedSeries": tracked_series,
            "favoriteGenres": favorite_genres,
            "dislikedGenres": [],
            "favoriteStudios": [],
            "dislikedStudios": [],
            "favoriteFormats": [],
            "dislikedFormats": [],
            "favoriteToneTags": [],
            "dislikedToneTags": [],
            "preferredEpisodeLength": "any",
            "dislikedEpisodeLengths": [],
            "likedAnime": [],
            "dislikedAnime": [],
            "inferredGenres": inferred_genres,
            "topStudios": [],
            "frequentFormats": [],
            "statusDistribution": status_dist,
            "recommendationHints": [],
            "trace": ["Perfil generado localmente por Rust backend (Hito 1A)."]
        });

        let profile_str = serde_json::to_string(&profile).unwrap();
        conn.execute(
            "INSERT INTO assistant_memory (key, value, category, source, confidence, updated_at)
             VALUES ('user_soul_profile', ?1, 'profile', 'seed', 100, CURRENT_TIMESTAMP)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=CURRENT_TIMESTAMP",
            params![profile_str],
        )?;

        Ok(profile)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn app_settings_persist_clamp_and_validate_url() {
        let dir = tempdir().unwrap();
        let loaded = load_settings(dir.path());
        assert_eq!(loaded.theme, "violet");
        assert_eq!(loaded.language, "es");
        assert_eq!(loaded.close_behavior, "ask");

        let raw_update = json!({
            "url": "https://evil.example/translate",
            "timeoutMs": 999999,
            "enabled": true
        });
        let norm = normalize_translation_settings(Some(&raw_update), &loaded.translation);
        assert_eq!(norm.url, "http://localhost:5001", "Remote URL must fall back to safe loopback");
        assert_eq!(norm.timeout_ms, 15000);
    }

    #[tokio::test]
    async fn ai_settings_and_seed_profile_roundtrip() {
        let dir = tempdir().unwrap();
        let db = Database::open(dir.path().join("database.sqlite")).unwrap();
        db.init_schema().await.unwrap();

        // Removed local provider & untrusted hosts must be rejected
        assert!(set_ai_settings(&db, &json!({ "provider": "ollama" })).await.is_err());
        assert!(set_ai_settings(&db, &json!({ "provider": "unknown_llm" })).await.is_err());
        assert!(set_ai_settings(&db, &json!({ "provider": "anthropic_haiku", "url": "https://evil.example" })).await.is_err());
        assert!(set_ai_settings(&db, &json!({ "provider": "gemini_flash", "url": "https://evil.example" })).await.is_err());

        // Cloud provider stores key outside SQLite
        std::env::set_var("MAPLEVAULT_DISABLE_OS_KEYRING", "1");
        set_ai_settings(
            &db,
            &json!({
                "provider": "anthropic_haiku",
                "url": "https://api.anthropic.com",
                "enabled": true,
                "temperature": 2.5,
                "apiKey": "sk-ant-unit-test-secret"
            }),
        )
        .await
        .unwrap();
        let cloud = get_ai_settings(&db).await.unwrap();
        assert!(cloud.enabled);
        assert_eq!(cloud.temperature, 1.0);
        assert_eq!(cloud.provider, "anthropic_haiku");
        assert_eq!(cloud.model, "claude-haiku-4-5");
        let leaked: i64 = db
            .run(|conn| {
                Ok(conn.query_row(
                    "SELECT COUNT(*) FROM ai_settings WHERE key = 'apiKey' OR value LIKE '%sk-ant-unit-test%'",
                    [],
                    |r| r.get(0),
                )?)
            })
            .await
            .unwrap();
        assert_eq!(leaked, 0, "API key must NEVER be stored in SQLite");
        let (resolved, _) = secret_store::resolve_api_key(&db.db_dir, "anthropic_haiku");
        assert_eq!(resolved.as_deref(), Some("sk-ant-unit-test-secret"));

        let profile = seed_initial_memory_and_profile(&db).await.unwrap();
        assert_eq!(profile["librarySize"], 0);

        reset_ai_settings(&db).await.unwrap();
        let after = get_ai_settings(&db).await.unwrap();
        assert!(!after.enabled);
        assert_eq!(after.provider, "gemini_flash");
        assert_eq!(after.model, "gemini-2.5-flash-lite");
    }
}
