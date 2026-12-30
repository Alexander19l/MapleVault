use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{delete, get, post},
    Json, Router,
};
use serde_json::{json, Value};

use crate::backup::{create_backup, delete_backup, list_backups, restore_backup};
use crate::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/settings/backup", post(create_settings_backup))
        .route("/backup/create", post(create_explicit_backup))
        .route("/backup/list", get(list_all_backups))
        .route("/backup/restore", post(restore_from_backup))
        .route("/backup/:name", delete(remove_backup))
}

async fn create_with_message(state: AppState, success_message: &str) -> Response {
    match create_backup(&state.db).await {
        Ok(path) => {
            let filename = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string());
            (
                StatusCode::OK,
                Json(json!({
                    "message": success_message,
                    "path": path.to_string_lossy(),
                    "filename": filename
                })),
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

async fn create_settings_backup(State(state): State<AppState>) -> Response {
    create_with_message(state, "Copia de seguridad creada.").await
}

async fn create_explicit_backup(State(state): State<AppState>) -> Response {
    create_with_message(state, "Copia de seguridad creada con éxito.").await
}

async fn list_all_backups(State(state): State<AppState>) -> Response {
    let items = list_backups(&state.db.db_dir);
    (StatusCode::OK, Json(json!(items))).into_response()
}

async fn restore_from_backup(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    let Some(backup_path) = body
        .get("backupPath")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Se requiere el campo backupPath." })),
        )
            .into_response();
    };

    match restore_backup(&state.db, backup_path).await {
        Ok(()) => {
            state.invalidate_caches();
            state.confirmations.clear();
            (
                StatusCode::OK,
                Json(json!({
                    "message": "Base de datos restaurada correctamente. Los cambios ya están disponibles."
                })),
            )
                .into_response()
        }
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err }))).into_response(),
    }
}

async fn remove_backup(State(state): State<AppState>, Path(name): Path<String>) -> Response {
    match delete_backup(&state.db.db_dir, &name) {
        Ok(()) => (
            StatusCode::OK,
            Json(json!({ "message": "Copia de seguridad eliminada." })),
        )
            .into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err }))).into_response(),
    }
}
