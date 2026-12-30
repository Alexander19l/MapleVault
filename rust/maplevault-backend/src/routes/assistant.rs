use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{delete, get, post},
    Json, Router,
};
use serde_json::{json, Map, Value};

use crate::chatbot::actions::execute_chatbot_action;
use crate::chatbot::memory::{build_user_soul_profile, clear_all_memory, get_user_soul_data};
use crate::chatbot::sanitize::sanitize_chat_input;
use crate::chatbot::{capabilities_payload, handle_chat_message, is_allowed_chatbot_action};
use crate::routes::common::row_to_json;
use crate::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/chat/capabilities", get(chat_capabilities))
        .route("/chat/message", post(chat_message))
        .route("/chat/execute-action", post(execute_action))
        .route("/chat/history", get(get_chat_history).delete(clear_chat_history))
        .route("/chat/memory", delete(clear_chat_memory))
        .route(
            "/chat/memory/profile",
            get(get_memory_profile).post(generate_memory_profile),
        )
        .route("/chat/actions/history", get(get_action_history))
}

async fn chat_capabilities() -> Json<Value> {
    Json(capabilities_payload())
}

async fn chat_message(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    let Some(raw_msg) = body.get("message").and_then(Value::as_str) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "El mensaje es requerido y debe ser texto." })),
        )
            .into_response();
    };
    if raw_msg.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "El mensaje es requerido y debe ser texto." })),
        )
            .into_response();
    }
    let safe_message = sanitize_chat_input(raw_msg);
    if safe_message.chars().count() > 2000 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "El mensaje no puede superar los 2000 caracteres." })),
        )
            .into_response();
    }

    let response = handle_chat_message(&state, &safe_message).await;
    (StatusCode::OK, Json(response)).into_response()
}

async fn execute_action(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    let Some(action_type) = body
        .get("type")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "\"type\" es requerido." })),
        )
            .into_response();
    };
    if !is_allowed_chatbot_action(action_type) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Tipo de accion no permitido." })),
        )
            .into_response();
    }

    let data = body.get("data").cloned().unwrap_or_else(|| json!({}));
    let confirm_token = body.get("confirmToken").and_then(Value::as_str);
    let message = execute_chatbot_action(&state, action_type, data, confirm_token).await;
    (StatusCode::OK, Json(json!({ "text": message }))).into_response()
}

fn parse_optional_json(raw: Option<String>) -> Option<Value> {
    let s = raw?;
    if s.is_empty() {
        return None;
    }
    serde_json::from_str::<Value>(&s).ok()
}

async fn get_chat_history(State(state): State<AppState>) -> Response {
    match state
        .db
        .run(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, role, content, created_at, visual_data, action
                 FROM chat_messages
                 ORDER BY id ASC",
            )?;
            let rows: Vec<Value> = stmt
                .query_map([], |r| {
                    let id: i64 = r.get(0)?;
                    let role: String = r.get(1)?;
                    let content: String = r.get(2)?;
                    let created_at: String = r.get(3)?;
                    let visual_raw: Option<String> = r.get(4)?;
                    let action_raw: Option<String> = r.get(5)?;

                    let mut obj = Map::new();
                    obj.insert("id".to_string(), json!(id));
                    obj.insert("role".to_string(), json!(role));
                    obj.insert("content".to_string(), json!(content));
                    obj.insert("created_at".to_string(), json!(created_at));
                    if let Some(vd) = parse_optional_json(visual_raw) {
                        obj.insert("visualData".to_string(), vd);
                    }
                    if let Some(act) = parse_optional_json(action_raw) {
                        obj.insert("action".to_string(), act);
                    }
                    Ok(Value::Object(obj))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Value::Array(rows))
        })
        .await
    {
        Ok(rows) => (StatusCode::OK, Json(rows)).into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn clear_chat_history(State(state): State<AppState>) -> Response {
    match state
        .db
        .run(|conn| {
            conn.execute("DELETE FROM chat_messages", [])?;
            Ok(())
        })
        .await
    {
        Ok(()) => (
            StatusCode::OK,
            Json(json!({ "message": "Historial del chatbot borrado con exito" })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn clear_chat_memory(State(state): State<AppState>) -> Response {
    match clear_all_memory(&state.db).await {
        Ok(()) => (
            StatusCode::OK,
            Json(json!({ "message": "Memoria local del chatbot borrada con exito" })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn get_memory_profile(State(state): State<AppState>) -> Response {
    match get_user_soul_data(&state.db).await {
        Some(profile) => (StatusCode::OK, Json(profile)).into_response(),
        None => (
            StatusCode::OK,
            Json(json!({ "message": "Perfil de usuario no generado todavia." })),
        )
            .into_response(),
    }
}

async fn generate_memory_profile(State(state): State<AppState>) -> Response {
    match build_user_soul_profile(&state.db).await {
        Ok(profile) => (
            StatusCode::OK,
            Json(json!({
                "message": "Perfil de memoria, gustos y alma generado con exito.",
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

async fn get_action_history(State(state): State<AppState>) -> Response {
    match state
        .db
        .run(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, user_prompt, detected_intent, nlp_engine, selected_tool,
                        requires_confirmation, execution_status, latency_ms, error_message,
                        model_response_parsed, created_at
                 FROM assistant_prompt_runs
                 ORDER BY id DESC
                 LIMIT 100",
            )?;
            let rows: Vec<Value> = stmt
                .query_map([], row_to_json)?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Value::Array(rows))
        })
        .await
    {
        Ok(rows) => (StatusCode::OK, Json(rows)).into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}
