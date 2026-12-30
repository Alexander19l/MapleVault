use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, patch, post},
    Json, Router,
};
use serde_json::{json, Value};

use std::time::Duration;

use crate::chatbot::secret_store;
use crate::settings::{
    default_ai_model, default_ai_url, get_ai_connectivity_endpoint, get_ai_settings,
    load_settings, normalize_ai_provider, normalize_close_behavior, normalize_theme,
    normalize_translation_settings, reset_ai_settings, save_settings,
    seed_initial_memory_and_profile, set_ai_settings, validate_ai_model, validate_ai_provider_url,
    AppSettings,
};
use crate::translation::reset_libretranslate_backoff;
use crate::validators::{validate_local_service_url, validate_payload_size};
use crate::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/settings", get(get_app_settings).post(save_app_settings))
        .route("/settings/window", patch(patch_window_settings))
        .route(
            "/settings/ai",
            get(get_ai).post(post_ai).delete(delete_ai),
        )
        .route("/settings/ai/seed", post(seed_ai))
        .route("/settings/ai/test", post(test_ai))
        .route("/translation/status", get(translation_status))
        .route("/translation/install/status", get(install_status))
        .route("/translation/install", post(start_install))
}

async fn get_app_settings(State(state): State<AppState>) -> Response {
    let settings = load_settings(&state.db.db_dir);
    (StatusCode::OK, Json(json!(settings))).into_response()
}

async fn save_app_settings(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    if !validate_payload_size(&body) {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({ "error": "El cuerpo de la petición supera el tamaño permitido." })),
        )
            .into_response();
    }

    if let Some(raw_url) = body
        .get("translation")
        .and_then(|t| t.get("url"))
        .and_then(Value::as_str)
    {
        let validated = validate_local_service_url(raw_url);
        if !validated.valid {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": validated.reason.unwrap_or_else(|| "URL no válida.".to_string()) })),
            )
                .into_response();
        }
    }

    let current = load_settings(&state.db.db_dir);
    let next = AppSettings {
        theme: normalize_theme(body.get("theme").and_then(Value::as_str), &current.theme),
        language: "es".to_string(),
        close_behavior: normalize_close_behavior(
            body.get("closeBehavior").and_then(Value::as_str),
            &current.close_behavior,
        ),
        translation: normalize_translation_settings(body.get("translation"), &current.translation),
    };

    match save_settings(&state.db.db_dir, &next) {
        Ok(()) => {
            reset_libretranslate_backoff();
            state.invalidate_caches();
            state.translation_runtime.reset_failure_flag().await;
            if !next.translation.enabled {
                state.translation_runtime.stop().await;
            } else if next.translation.auto_start {
                state.translation_runtime.maybe_autostart_background(
                    state.db.db_dir.clone(),
                    state.no_redirect_http_client.clone(),
                );
            }
            (
                StatusCode::OK,
                Json(json!({ "message": "Ajustes guardados con éxito" })),
            )
                .into_response()
        }
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err })),
        )
            .into_response(),
    }
}

async fn patch_window_settings(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    if !validate_payload_size(&body) {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({ "error": "El cuerpo de la petición supera el tamaño permitido." })),
        )
            .into_response();
    }

    let requested = body.get("closeBehavior").and_then(Value::as_str);
    let current = load_settings(&state.db.db_dir);
    let normalized = normalize_close_behavior(requested, &current.close_behavior);
    if requested != Some(normalized.as_str()) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Comportamiento de cierre no válido." })),
        )
            .into_response();
    }

    let updated = AppSettings {
        close_behavior: normalized.clone(),
        ..current
    };
    match save_settings(&state.db.db_dir, &updated) {
        Ok(()) => (
            StatusCode::OK,
            Json(json!({ "closeBehavior": normalized })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err })),
        )
            .into_response(),
    }
}

async fn get_ai(State(state): State<AppState>) -> Response {
    match get_ai_settings(&state.db).await {
        Ok(s) => {
            let (maybe_key, source) = secret_store::resolve_api_key(&state.db.db_dir, &s.provider);
            let mut payload = json!(s);
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("hasApiKey".to_string(), json!(maybe_key.is_some()));
                obj.insert("apiKeySource".to_string(), json!(source));
                obj.insert(
                    "configuredProviders".to_string(),
                    secret_store::provider_secret_status(&state.db.db_dir),
                );
            }
            (StatusCode::OK, Json(payload)).into_response()
        }
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn post_ai(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    match set_ai_settings(&state.db, &body).await {
        Ok(()) => (StatusCode::OK, Json(json!({ "success": true }))).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err }))).into_response(),
    }
}

async fn delete_ai(State(state): State<AppState>) -> Response {
    match reset_ai_settings(&state.db).await {
        Ok(()) => (StatusCode::OK, Json(json!({ "success": true }))).into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn seed_ai(State(state): State<AppState>) -> Response {
    match seed_initial_memory_and_profile(&state.db).await {
        Ok(profile) => (
            StatusCode::OK,
            Json(json!({
                "message": "Memoria inicial y perfil de gustos generados con éxito.",
                "profile": profile
            })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn test_ai(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    let saved = get_ai_settings(&state.db).await.unwrap_or_default();
    let provider = match body.get("provider").and_then(Value::as_str) {
        Some(raw) => match normalize_ai_provider(Some(raw)) {
            Ok(p) => p,
            Err(err) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "success": false, "message": err })),
                )
                    .into_response();
            }
        },
        None => saved.provider.clone(),
    };

    let raw_model = body
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let model = match raw_model {
        Some(m) => match validate_ai_model(m) {
            Ok(v) => v,
            Err(err) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "success": false, "message": err })),
                )
                    .into_response();
            }
        },
        None if provider == saved.provider => saved.model.clone(),
        None => default_ai_model(&provider).to_string(),
    };

    let raw_url = body
        .get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if provider == saved.provider {
                saved.url.as_str()
            } else {
                default_ai_url(&provider)
            }
        });
    let validated = validate_ai_provider_url(&provider, raw_url);
    if !validated.valid {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "success": false,
                "message": validated.reason.unwrap_or_else(|| "URL no válida.".to_string())
            })),
        )
            .into_response();
    }

    let endpoint = get_ai_connectivity_endpoint(&validated.url, Some(&provider), Some(&model));
    let mut req = state
        .no_redirect_http_client
        .get(&endpoint)
        .timeout(Duration::from_secs(10));

    if matches!(provider.as_str(), "anthropic_haiku" | "gemini_flash") {
        let key_opt = body
            .get("apiKey")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| secret_store::resolve_api_key(&state.db.db_dir, &provider).0);
        let Some(api_key) = key_opt else {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "success": false,
                    "message": format!("Falta API key para {provider}. Configúrala o define la variable de entorno correspondiente.")
                })),
            )
                .into_response();
        };
        if provider == "anthropic_haiku" {
            req = req
                .header("x-api-key", api_key)
                .header("anthropic-version", "2023-06-01");
        } else {
            req = req.header("x-goog-api-key", api_key);
        }
    }

    let res = match req.send().await {
        Ok(r) => r,
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "success": false,
                    "message": format!("Error de conexión: {err}")
                })),
            )
                .into_response();
        }
    };

    if !res.status().is_success() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "success": false,
                "message": format!("Error de conexión: estado HTTP {}", res.status().as_u16())
            })),
        )
            .into_response();
    }

    let _data: Value = res.json().await.unwrap_or(Value::Null);

    (
        StatusCode::OK,
        Json(json!({
            "success": true,
            "provider": provider,
            "model": model,
            "message": "Conexión establecida correctamente."
        })),
    )
        .into_response()
}

async fn translation_status(State(state): State<AppState>) -> Response {
    let status = state
        .translation_runtime
        .get_status(&state.db.db_dir, &state.no_redirect_http_client)
        .await;
    (StatusCode::OK, Json(status)).into_response()
}

async fn install_status(State(state): State<AppState>) -> Response {
    let status = state.translation_runtime.install_status().await;
    (StatusCode::OK, Json(status)).into_response()
}

async fn start_install(State(state): State<AppState>) -> Response {
    let status = state
        .translation_runtime
        .start_install(
            state.db.db_dir.clone(),
            state.no_redirect_http_client.clone(),
        )
        .await;
    (StatusCode::OK, Json(status)).into_response()
}
