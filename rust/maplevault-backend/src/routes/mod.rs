pub mod assistant;
pub mod backup;
pub mod common;
pub mod data_transfer;
pub mod episodes;
pub mod library;
pub mod manga;
pub mod scraping;
pub mod settings;
pub mod system;

use axum::{extract::State, http::StatusCode, routing::get, Json, Router};
use serde_json::{json, Value};

use crate::AppState;

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .merge(library::router())
        .merge(backup::router())
        .merge(data_transfer::router())
        .merge(settings::router())
        .merge(system::router())
        .merge(manga::router())
        .merge(episodes::router())
        .merge(scraping::router())
        .merge(assistant::router())
        .fallback(not_found)
        .with_state(state)
}

async fn health(State(state): State<AppState>) -> Json<Value> {
    if state.instance_id.is_empty() {
        Json(json!({ "status": "ok" }))
    } else {
        Json(json!({ "status": "ok", "instanceId": state.instance_id }))
    }
}

async fn not_found() -> (StatusCode, Json<Value>) {
    (StatusCode::NOT_FOUND, Json(json!({ "error": "Ruta no encontrada." })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Database;
    use tempfile::tempdir;

    #[tokio::test]
    async fn router_builds_without_route_conflicts() {
        let dir = tempdir().unwrap();
        let db = Database::open(dir.path().join("database.sqlite")).unwrap();
        db.init_schema().await.unwrap();
        let state = AppState::new(
            db,
            "test-instance".to_string(),
            "test-token".to_string(),
            "test-proxy-secret".to_string(),
        );
        let _app = crate::build_app(state);
    }
}
