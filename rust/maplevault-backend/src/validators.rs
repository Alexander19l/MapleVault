use regex::Regex;
use serde_json::Value;
use std::env;
use url::Url;

pub const ALLOWED_SEASONS: &[&str] = &["winter", "spring", "summer", "fall", "unknown"];
pub const ALLOWED_TYPES: &[&str] = &["tv", "movie", "ova", "ona", "special", "unknown"];
pub const ALLOWED_STATUSES: &[&str] = &["finished", "airing", "upcoming", "cancelled", "unknown"];
pub const ALLOWED_WATCH_STATUSES: &[&str] = &["watching", "completed", "plan_to_watch", "dropped", "on_hold"];
pub const MAX_STRING_LENGTH: usize = 2000;
pub const MAX_TITLE_LENGTH: usize = 500;
pub const MAX_GENRES: usize = 20;
pub const MAX_PAYLOAD_SIZE_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone)]
pub struct UrlValidationResult {
    pub valid: bool,
    pub url: String,
    pub reason: Option<String>,
}

fn strip_control_chars(s: &str, keep_newlines: bool) -> String {
    s.chars()
        .filter(|&c| {
            if keep_newlines && matches!(c, '\n' | '\r' | '\t') {
                return true;
            }
            !(c.is_control())
        })
        .collect()
}

pub fn validate_image_url(url_str: &str) -> UrlValidationResult {
    let trimmed = url_str.trim();
    if trimmed.is_empty() {
        return UrlValidationResult {
            valid: true,
            url: String::new(),
            reason: None,
        };
    }

    let Ok(parsed) = Url::parse(trimmed) else {
        return UrlValidationResult {
            valid: false,
            url: String::new(),
            reason: Some("URL malformada.".to_string()),
        };
    };

    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return UrlValidationResult {
            valid: false,
            url: String::new(),
            reason: Some(format!("Protocolo no permitido: {}:", parsed.scheme())),
        };
    }

    let hostname = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    let private_172 = Regex::new(r"^172\.(1[6-9]|2\d|3[0-1])\.").unwrap();
    let is_private = hostname == "localhost"
        || hostname == "127.0.0.1"
        || hostname == "::1"
        || hostname == "[::1]"
        || hostname.starts_with("192.168.")
        || hostname.starts_with("10.")
        || private_172.is_match(&hostname);

    if is_private {
        return UrlValidationResult {
            valid: false,
            url: String::new(),
            reason: Some("No se permiten URLs a redes locales.".to_string()),
        };
    }

    UrlValidationResult {
        valid: true,
        url: parsed.to_string(),
        reason: None,
    }
}

pub fn validate_local_service_url(url_str: &str) -> UrlValidationResult {
    let allow_remote = env::var("MAPLEVAULT_ALLOW_REMOTE_SERVICES")
        .map(|v| v == "true")
        .unwrap_or(false);
    validate_local_service_url_with_flag(url_str, allow_remote)
}

pub fn validate_local_service_url_with_flag(url_str: &str, allow_remote: bool) -> UrlValidationResult {
    let trimmed = url_str.trim();
    if trimmed.is_empty() || url_str.len() > 2048 {
        return UrlValidationResult {
            valid: false,
            url: String::new(),
            reason: Some("La URL del servicio no es válida.".to_string()),
        };
    }

    let Ok(parsed) = Url::parse(trimmed) else {
        return UrlValidationResult {
            valid: false,
            url: String::new(),
            reason: Some("La URL del servicio está malformada.".to_string()),
        };
    };

    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return UrlValidationResult {
            valid: false,
            url: String::new(),
            reason: Some("El servicio debe usar HTTP o HTTPS.".to_string()),
        };
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return UrlValidationResult {
            valid: false,
            url: String::new(),
            reason: Some("La URL del servicio no puede incluir credenciales.".to_string()),
        };
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return UrlValidationResult {
            valid: false,
            url: String::new(),
            reason: Some("La URL del servicio no puede incluir parámetros ni fragmentos.".to_string()),
        };
    }

    let hostname = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    let is_loopback = matches!(hostname.as_str(), "localhost" | "127.0.0.1" | "[::1]" | "::1");
    if !is_loopback && !allow_remote {
        return UrlValidationResult {
            valid: false,
            url: String::new(),
            reason: Some(
                "Solo se permiten servicios locales. Habilita MAPLEVAULT_ALLOW_REMOTE_SERVICES para usar un servidor remoto."
                    .to_string(),
            ),
        };
    }

    UrlValidationResult {
        valid: true,
        url: parsed.to_string().trim_end_matches('/').to_string(),
        reason: None,
    }
}

pub fn validate_anime_payload(data: &Value) -> Result<Value, Vec<String>> {
    let mut errors = Vec::new();
    let Some(obj) = data.as_object() else {
        return Err(vec!["El cuerpo debe ser un objeto JSON.".to_string()]);
    };

    let mut sanitized = obj.clone();

    match obj.get("title").and_then(Value::as_str) {
        Some(t) if !t.trim().is_empty() => {
            if t.chars().count() > MAX_TITLE_LENGTH {
                errors.push(format!("El título no puede superar {MAX_TITLE_LENGTH} caracteres."));
            } else {
                sanitized.insert("title".to_string(), Value::String(strip_control_chars(t.trim(), false)));
            }
        }
        _ => errors.push("El título es requerido y debe ser texto.".to_string()),
    }

    if let Some(syn) = obj.get("synopsis") {
        if !syn.is_null() {
            if let Some(s) = syn.as_str() {
                let truncated: String = s.chars().take(MAX_STRING_LENGTH).collect();
                sanitized.insert("synopsis".to_string(), Value::String(strip_control_chars(&truncated, true)));
            } else {
                errors.push("La sinopsis debe ser texto.".to_string());
            }
        }
    }

    if let Some(y_val) = obj.get("year") {
        if !y_val.is_null() {
            match y_val.as_i64() {
                Some(y) if (1900..=2100).contains(&y) => {}
                _ => errors.push("El año debe ser un número entero entre 1900 y 2100.".to_string()),
            }
        }
    }

    if let Some(s_val) = obj.get("season") {
        if let Some(s) = s_val.as_str() {
            let norm = s.trim().to_ascii_lowercase();
            if !norm.is_empty() && !ALLOWED_SEASONS.contains(&norm.as_str()) {
                errors.push(format!("La temporada debe ser una de: {}.", ALLOWED_SEASONS.join(", ")));
            } else if !norm.is_empty() {
                sanitized.insert("season".to_string(), Value::String(norm));
            }
        }
    }

    if let Some(t_val) = obj.get("type") {
        if let Some(t) = t_val.as_str() {
            let norm = t.trim().to_ascii_lowercase();
            if !norm.is_empty() && !ALLOWED_TYPES.contains(&norm.as_str()) {
                errors.push(format!("El tipo debe ser uno de: {}.", ALLOWED_TYPES.join(", ")));
            } else if !norm.is_empty() {
                sanitized.insert("type".to_string(), Value::String(norm));
            }
        }
    }

    if let Some(st_val) = obj.get("status") {
        if let Some(st) = st_val.as_str() {
            let norm = st.trim().to_ascii_lowercase();
            if !norm.is_empty() && !ALLOWED_STATUSES.contains(&norm.as_str()) {
                errors.push(format!("El estado debe ser uno de: {}.", ALLOWED_STATUSES.join(", ")));
            } else if !norm.is_empty() {
                sanitized.insert("status".to_string(), Value::String(norm));
            }
        }
    }

    if let Some(ep_val) = obj.get("episodes") {
        if !ep_val.is_null() {
            match ep_val.as_i64() {
                Some(ep) if (0..=10000).contains(&ep) => {}
                _ => errors.push("El número de episodios debe ser un entero entre 0 y 10000.".to_string()),
            }
        }
    }

    if let Some(sc_val) = obj.get("score") {
        if !sc_val.is_null() {
            match sc_val.as_f64() {
                Some(sc) if sc.is_finite() && (0.0..=10.0).contains(&sc) => {
                    let rounded = (sc * 100.0).round() / 100.0;
                    sanitized.insert("score".to_string(), serde_json::json!(rounded));
                }
                _ => errors.push("La puntuación debe ser un número entre 0 y 10.".to_string()),
            }
        }
    }

    if let Some(cov_val) = obj.get("cover_image") {
        if !cov_val.is_null() {
            if let Some(cov) = cov_val.as_str() {
                let res = validate_image_url(cov);
                if !res.valid {
                    errors.push(res.reason.unwrap_or_else(|| "URL de imagen no válida.".to_string()));
                } else {
                    sanitized.insert("cover_image".to_string(), Value::String(res.url));
                }
            } else {
                errors.push("La imagen de portada debe ser una URL.".to_string());
            }
        }
    }

    if let Some(g_val) = obj.get("genres") {
        if !g_val.is_null() {
            match g_val.as_array() {
                Some(arr) if arr.len() <= MAX_GENRES => {
                    let cleaned: Vec<Value> = arr
                        .iter()
                        .filter_map(Value::as_str)
                        .map(|g| g.trim().chars().take(100).collect::<String>())
                        .filter(|g| !g.is_empty())
                        .map(Value::String)
                        .collect();
                    sanitized.insert("genres".to_string(), Value::Array(cleaned));
                }
                Some(_) => errors.push(format!("No se permiten más de {MAX_GENRES} géneros.")),
                None => errors.push("Los géneros deben ser un array.".to_string()),
            }
        }
    }

    if errors.is_empty() {
        Ok(Value::Object(sanitized))
    } else {
        Err(errors)
    }
}

pub fn validate_user_list_input(data: &Value, require_anime_id: bool) -> Result<(), Vec<String>> {
    let mut errors = Vec::new();
    let Some(obj) = data.as_object() else {
        return Err(vec!["El cuerpo debe ser un objeto JSON.".to_string()]);
    };

    if require_anime_id {
        match obj.get("anime_id").and_then(Value::as_i64) {
            Some(id) if id > 0 => {}
            _ => errors.push("El anime_id debe ser un entero positivo.".to_string()),
        }
    }

    match obj.get("watch_status").and_then(Value::as_str) {
        Some(st) if ALLOWED_WATCH_STATUSES.contains(&st) => {}
        _ => errors.push(format!(
            "watch_status debe ser uno de: {}.",
            ALLOWED_WATCH_STATUSES.join(", ")
        )),
    }

    if let Some(sc_val) = obj.get("user_score") {
        if !sc_val.is_null() {
            match sc_val.as_f64() {
                Some(sc) if sc.is_finite() && (0.0..=10.0).contains(&sc) => {}
                _ => errors.push("user_score debe ser un número entre 0 y 10.".to_string()),
            }
        }
    }

    if let Some(ep_val) = obj.get("episodes_watched") {
        if !ep_val.is_null() {
            match ep_val.as_i64() {
                Some(ep) if (0..=10000).contains(&ep) => {}
                _ => errors.push("episodes_watched debe ser un entero entre 0 y 10000.".to_string()),
            }
        }
    }

    if let Some(n_val) = obj.get("notes") {
        if !n_val.is_null() {
            match n_val.as_str() {
                Some(s) if s.chars().count() <= 5000 => {}
                Some(_) => errors.push("notes no puede superar 5000 caracteres.".to_string()),
                None => errors.push("notes debe ser texto.".to_string()),
            }
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

pub fn validate_payload_size(data: &Value) -> bool {
    serde_json::to_vec(data)
        .map(|b| b.len() <= MAX_PAYLOAD_SIZE_BYTES)
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn local_service_url_blocks_remote_creds_query_and_non_http() {
        assert!(validate_local_service_url_with_flag("http://localhost:11434/", false).valid);
        assert_eq!(
            validate_local_service_url_with_flag("http://127.0.0.1:5001///", false).url,
            "http://127.0.0.1:5001"
        );
        assert!(!validate_local_service_url_with_flag("https://example.com", false).valid);
        assert!(validate_local_service_url_with_flag("https://example.com", true).valid);
        assert!(!validate_local_service_url_with_flag("http://user:pass@127.0.0.1:5001", false).valid);
        assert!(!validate_local_service_url_with_flag("http://127.0.0.1:5001?foo=bar", false).valid);
        assert!(!validate_local_service_url_with_flag("file:///etc/passwd", false).valid);
    }

    #[test]
    fn image_url_blocks_private_ips() {
        assert!(validate_image_url("").valid);
        assert!(validate_image_url("https://s4.anilist.co/file/cover.jpg").valid);
        assert!(!validate_image_url("http://127.0.0.1/a.png").valid);
        assert!(!validate_image_url("http://192.168.1.5/a.png").valid);
        assert!(!validate_image_url("http://10.0.0.1/a.png").valid);
        assert!(!validate_image_url("http://172.16.0.1/a.png").valid);
        assert!(!validate_image_url("javascript:alert(1)").valid);
    }

    #[test]
    fn anime_and_user_list_bounds_are_enforced() {
        assert!(validate_anime_payload(&json!({ "title": "Frieren", "year": 2023, "score": 9.345 })).is_ok());
        assert!(validate_anime_payload(&json!({ "title": "" })).is_err());
        assert!(validate_anime_payload(&json!({ "title": "X", "year": 1800 })).is_err());
        assert!(validate_anime_payload(&json!({ "title": "X", "score": 11 })).is_err());
        assert!(validate_user_list_input(&json!({ "anime_id": 1, "watch_status": "watching", "user_score": 8 }), true).is_ok());
        assert!(validate_user_list_input(&json!({ "anime_id": 0, "watch_status": "watching" }), true).is_err());
        assert!(validate_user_list_input(&json!({ "anime_id": 1, "watch_status": "invalid" }), true).is_err());
    }
}
