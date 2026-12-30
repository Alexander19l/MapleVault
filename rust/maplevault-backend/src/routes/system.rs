use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use serde_json::{json, Value};

use crate::backup::list_backups;
use crate::routes::common::row_to_json;
use crate::settings::get_ai_settings;
use crate::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/system/health", get(system_health))
        .route("/system/diagnostics", get(system_diagnostics))
        .route("/system/agents", get(system_agents))
        .route("/system/source-candidates", get(system_source_candidates))
}

async fn system_health(State(state): State<AppState>) -> Response {
    let db_path = state.db.db_path.to_string_lossy().to_string();
    let backups = list_backups(&state.db.db_dir);
    let latest = backups.first().map(|b| b.created_at.clone());
    let uptime = state.started_at.elapsed().as_secs_f64();

    match state
        .db
        .run(|conn| {
            let anime_count: i64 = conn.query_row("SELECT COUNT(*) FROM anime", [], |r| r.get(0))?;
            let list_count: i64 =
                conn.query_row("SELECT COUNT(*) FROM user_list", [], |r| r.get(0))?;
            Ok((anime_count, list_count))
        })
        .await
    {
        Ok((anime_count, list_count)) => (
            StatusCode::OK,
            Json(json!({
                "status": "ok",
                "database": {
                    "connected": true,
                    "animeCount": anime_count,
                    "userListCount": list_count,
                    "dbPath": db_path
                },
                "backup": {
                    "count": backups.len(),
                    "latest": latest
                },
                "uptime": uptime
            })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "status": "error", "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn system_diagnostics(State(state): State<AppState>) -> Response {
    let db_path = state.db.db_path.to_string_lossy().to_string();
    let backups = list_backups(&state.db.db_dir);
    let latest = backups.first().map(|b| b.created_at.clone());
    let uptime = state.started_at.elapsed().as_secs_f64();

    let ai = match get_ai_settings(&state.db).await {
        Ok(s) => s,
        Err(err) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "status": "error", "error": err.to_string() })),
            )
                .into_response();
        }
    };

    match state
        .db
        .run(|conn| {
            let anime_count: i64 = conn.query_row("SELECT COUNT(*) FROM anime", [], |r| r.get(0))?;
            let list_count: i64 =
                conn.query_row("SELECT COUNT(*) FROM user_list", [], |r| r.get(0))?;
            let mut stmt = conn.prepare(
                "SELECT name, enabled, rate_limit, last_sync FROM sources ORDER BY name ASC",
            )?;
            let sources: Vec<Value> = stmt
                .query_map([], row_to_json)?
                .collect::<Result<Vec<_>, _>>()?;
            Ok((anime_count, list_count, sources))
        })
        .await
    {
        Ok((anime_count, list_count, sources)) => (
            StatusCode::OK,
            Json(json!({
                "app": "MapleVault",
                "status": "ok",
                "database": {
                    "connected": true,
                    "path": db_path,
                    "animeCount": anime_count,
                    "userListCount": list_count
                },
                "assistant": {
                    "provider": ai.provider,
                    "model": ai.model,
                    "enabled": ai.enabled,
                    "url": ai.url
                },
                "scraping": {
                    "sources": sources
                },
                "backup": {
                    "count": backups.len(),
                    "latest": latest
                },
                "uptime": uptime
            })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "status": "error", "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn system_agents() -> Json<Value> {
    Json(json!({
        "product": "MapleVault",
        "mode": "local-development-support",
        "leadAgent": {
            "id": "maplevault-architect",
            "label": "Arquitecto de MapleVault",
            "purpose": "Coordina decisiones, valida riesgos y fusiona resultados de subagentes sin romper contratos existentes."
        },
        "tokenReductionPolicy": [
            "Delegar tareas laterales y acotadas; mantener local el trabajo bloqueante.",
            "Compartir rutas y hallazgos concretos en lugar de volcar archivos completos.",
            "Usar snapshots de capacidades, diagnósticos y resultados de pruebas antes que logs extensos.",
            "Limitar cada subagente a rutas explícitas y salidas accionables.",
            "Evitar dependencias nuevas salvo que reduzcan complejidad real y tengan mantenimiento aceptable."
        ],
        "subagents": [
            {
                "id": "security-reviewer",
                "label": "Subagente de seguridad",
                "purpose": "Revisar sanitización, IPC, CORS, confirmaciones del chatbot, rutas y dependencias.",
                "scope": ["app/backend/src/security", "app/backend/src/routes", "app/desktop/electron"],
                "riskLevel": "high"
            },
            {
                "id": "code-optimizer",
                "label": "Subagente de optimización",
                "purpose": "Detectar duplicación, consultas costosas, estados grandes y limpieza segura.",
                "scope": ["app/backend/src", "app/frontend/src"],
                "riskLevel": "medium"
            },
            {
                "id": "scraping-analyst",
                "label": "Subagente de scraping avanzado",
                "purpose": "Validar proveedores, rate limits, identidad de episodios y degradación ante fallos externos.",
                "scope": ["app/backend/src/scraping", "app/backend/src/routes/episodeRoutes.ts", "app/backend/src/routes/scrapingSyncService.ts"],
                "riskLevel": "high"
            },
            {
                "id": "chatbot-evaluator",
                "label": "Subagente de Maple Assistant",
                "purpose": "Fortalecer intents, memoria, capacidades, confirmaciones y pruebas semánticas.",
                "scope": ["app/backend/src/chatbot", "app/backend/src/chatbot/__tests__"],
                "riskLevel": "medium"
            },
            {
                "id": "manga-planner",
                "label": "Subagente de manga",
                "purpose": "Preparar el dominio manga sin mezclarlo con anime ni activar proveedores no revisados.",
                "scope": ["app/backend/src/manga", "app/backend/src/routes/mangaRoutes.ts", "app/frontend/src/pages/Manga.tsx"],
                "riskLevel": "medium"
            },
            {
                "id": "test-runner",
                "label": "Subagente de verificación",
                "purpose": "Ejecutar typecheck, lint, pruebas y build con resultados reproducibles.",
                "scope": ["package.json", "app/backend/package.json", "app/frontend/package.json", "tests"],
                "riskLevel": "low"
            }
        ]
    }))
}

fn source_candidates_list() -> Vec<Value> {
    vec![
        json!({ "id": "anilist", "name": "AniList GraphQL", "url": "https://graphql.anilist.co", "content": "metadata", "languages": ["multi"], "use": ["metadata", "tracker"], "risk": "low", "enabledByDefault": false, "notes": "Fuente recomendada para metadata, temporadas, relaciones y futuro soporte de manga." }),
        json!({ "id": "jikan", "name": "Jikan API", "url": "https://api.jikan.moe/v4", "content": "metadata", "languages": ["multi"], "use": ["metadata"], "risk": "low", "enabledByDefault": false, "notes": "API pública no oficial de MyAnimeList; útil como fallback con rate limit conservador." }),
        json!({ "id": "kitsu", "name": "Kitsu API", "url": "https://kitsu.io/api/edge", "content": "metadata", "languages": ["multi"], "use": ["metadata", "tracker"], "risk": "low", "enabledByDefault": false, "notes": "Metadata y tracking; útil para enriquecer títulos alternativos y categorías." }),
        json!({ "id": "mangadex", "name": "MangaDex API", "url": "https://api.mangadex.org", "content": "manga", "languages": ["multi"], "use": ["metadata", "manga-provider"], "risk": "medium", "enabledByDefault": false, "notes": "Proveedor principal por API pública; requiere manejo de idioma, scanlation y rate limits." }),
        json!({ "id": "zonatmo", "name": "ZonaTMO", "url": "https://zonatmo.org", "content": "manga", "languages": ["es"], "use": ["manga-provider"], "risk": "high", "enabledByDefault": false, "notes": "Adaptador operativo en español con límites conservadores; requiere revisión periódica de permisos, términos y estabilidad." }),
        json!({ "id": "shademanga", "name": "ShadeManga", "url": "https://shademanga.com/api", "content": "manga", "languages": ["es"], "use": ["metadata", "manga-provider"], "risk": "medium", "enabledByDefault": false, "notes": "Adaptador operativo sobre endpoints JSON públicos; limita contenido adulto y valida la CDN de imágenes." }),
        json!({ "id": "seanime-providers", "name": "Seanime Providers", "url": "https://github.com/Seanime-contributions/Seanime-Providers", "content": "anime-manga", "languages": ["multi"], "use": ["extension-marketplace", "streaming-provider", "manga-provider"], "risk": "high", "enabledByDefault": false, "notes": "Referencia para arquitectura de extensiones; cada proveedor debe auditarse legal y técnicamente por separado." }),
        json!({ "id": "aniyomi-extensions", "name": "Aniyomi extensions ecosystem", "url": "https://github.com/aniyomiorg/aniyomi", "content": "anime-manga", "languages": ["multi"], "use": ["extension-marketplace", "streaming-provider", "manga-provider"], "risk": "high", "enabledByDefault": false, "notes": "Referencia de ecosistema de extensiones; no integrar proveedores sin sandbox, permisos y validación." }),
        json!({ "id": "torrentio", "name": "Torrentio-style provider", "url": "https://torrentio.strem.fun", "content": "anime", "languages": ["multi"], "use": ["torrent-provider"], "risk": "high", "enabledByDefault": false, "notes": "Solo evaluar como referencia de arquitectura; alto riesgo legal y operativo según contenido consultado." }),
        json!({ "id": "nyaa", "name": "Nyaa-style torrent search", "url": "https://nyaa.si", "content": "anime", "languages": ["en", "ja", "multi"], "use": ["torrent-provider"], "risk": "high", "enabledByDefault": false, "notes": "No recomendado como integración base de MapleVault; requiere revisión legal, filtros y consentimiento explícito." }),
        json!({ "id": "animeav1", "name": "AnimeAV1", "url": "https://animev1.com", "content": "anime", "languages": ["es"], "use": ["streaming-provider"], "risk": "high", "enabledByDefault": false, "notes": "Ya existe como fuente de episodios; requiere validación estricta de identidad y rate limit conservador." }),
        json!({ "id": "tioanime", "name": "TioAnime", "url": "https://tioanime.com", "content": "anime", "languages": ["es"], "use": ["streaming-provider"], "risk": "high", "enabledByDefault": false, "notes": "Fuente en español existente; mantener como adaptador aislado y con degradación ante cambios HTML." }),
        json!({ "id": "jkanime", "name": "JKAnime", "url": "https://jkanime.net", "content": "anime", "languages": ["es"], "use": ["streaming-provider"], "risk": "high", "enabledByDefault": false, "notes": "Fuente en español existente; usar como fallback cuando AnimeAV1 no valida identidad." }),
        json!({ "id": "animeflv", "name": "AnimeFLV", "url": "https://animeflv.net", "content": "anime", "languages": ["es"], "use": ["streaming-provider"], "risk": "high", "enabledByDefault": false, "notes": "Fuente en español existente; tratar como HTML inestable y nunca bloquear UI si falla." }),
    ]
}

pub fn manga_source_candidates_json() -> Value {
    let filtered: Vec<Value> = source_candidates_list()
        .into_iter()
        .filter(|source| {
            matches!(
                source.get("content").and_then(Value::as_str),
                Some("manga") | Some("anime-manga")
            )
        })
        .map(|source| {
            json!({
                "id": source.get("id").cloned().unwrap_or(Value::Null),
                "name": source.get("name").cloned().unwrap_or(Value::Null),
                "url": source.get("url").cloned().unwrap_or(Value::Null),
                "languages": source.get("languages").cloned().unwrap_or(json!([])),
                "use": source.get("use").cloned().unwrap_or(json!([])),
                "risk": source.get("risk").cloned().unwrap_or(Value::Null),
                "enabledByDefault": source.get("enabledByDefault").cloned().unwrap_or(json!(false)),
                "notes": source.get("notes").cloned().unwrap_or(Value::Null)
            })
        })
        .collect();
    Value::Array(filtered)
}

async fn system_source_candidates() -> Json<Value> {
    Json(json!({
        "policy": "Candidatos desactivados por defecto. Cada fuente debe auditarse antes de convertirse en proveedor activo.",
        "playerCapabilities": {
            "httpsEmbed": "supported",
            "directMp4": "partial",
            "hls": "partial",
            "torrent": "unsupported",
            "note": "El reproductor actual abre URLs HTTP/HTTPS aisladas. HLS requiere un adaptador dedicado y los torrents no se ejecutan."
        },
        "selected": [
            {
                "id": "seanime-local-bridge",
                "name": "Seanime local",
                "referenceUrl": "https://github.com/5rahim/seanime",
                "languages": ["multi"],
                "languageLabel": "Multilenguaje",
                "category": "local-bridge",
                "transports": ["https-embed", "direct-mp4", "hls", "torrent"],
                "playerSupport": "partial",
                "integrationStatus": "planned",
                "risk": "medium",
                "enabledByDefault": false,
                "requiresExternalService": true
            },
            {
                "id": "google-drive-private",
                "name": "Google Drive privado",
                "referenceUrl": "https://developers.google.com/drive/api/guides/manage-downloads",
                "languages": ["multi"],
                "languageLabel": "Multilenguaje",
                "category": "private-cloud",
                "transports": ["direct-mp4"],
                "playerSupport": "partial",
                "integrationStatus": "planned",
                "risk": "medium",
                "enabledByDefault": false,
                "requiresExternalService": true
            },
            {
                "id": "animeheaven-community",
                "name": "AnimeHeaven Community",
                "referenceUrl": "https://github.com/Seanime-contributions/Seanime-Providers/tree/main/src/anime/animeheaven",
                "languages": ["en"],
                "languageLabel": "Inglés",
                "category": "community-stream",
                "transports": ["direct-mp4"],
                "playerSupport": "partial",
                "integrationStatus": "research-only",
                "risk": "high",
                "enabledByDefault": false,
                "requiresExternalService": true
            },
            {
                "id": "nyaa-torrent-index",
                "name": "Nyaa Torrent Index",
                "referenceUrl": "https://nyaa.si",
                "languages": ["en"],
                "languageLabel": "Inglés",
                "category": "torrent-index",
                "transports": ["torrent"],
                "playerSupport": "unsupported",
                "integrationStatus": "research-only",
                "risk": "high",
                "enabledByDefault": false,
                "requiresExternalService": true
            }
        ],
        "candidates": source_candidates_list()
    }))
}
