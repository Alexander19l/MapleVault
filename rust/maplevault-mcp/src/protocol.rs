use serde_json::{json, Value};
use url::form_urlencoded;

use crate::client::MapleVaultClient;

pub const MCP_PROTOCOL_VERSION: &str = "2024-11-05";
pub const SERVER_NAME: &str = "maplevault-mcp";
pub const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn resources_list() -> Value {
    json!({
        "resources": [
            {
                "uri": "maplevault://system/health",
                "name": "System Health",
                "description": "Estado de salud del backend MapleVault y conteos de SQLite.",
                "mimeType": "application/json"
            },
            {
                "uri": "maplevault://system/diagnostics",
                "name": "System Diagnostics",
                "description": "Diagnóstico completo de fuentes de scraping, configuración y runtime.",
                "mimeType": "application/json"
            },
            {
                "uri": "maplevault://chat/capabilities",
                "name": "Chat Capabilities",
                "description": "Catálogo de intenciones, acciones protegidas, proveedores LLM y política de seguridad.",
                "mimeType": "application/json"
            },
            {
                "uri": "maplevault://chat/actions/history",
                "name": "Chat Audit History",
                "description": "Auditoría de ejecuciones del asistente (motor NLP, latencia y costo estimado USD).",
                "mimeType": "application/json"
            },
            {
                "uri": "maplevault://backups/list",
                "name": "SQLite Backups",
                "description": "Lista de respaldos VACUUM INTO disponibles.",
                "mimeType": "application/json"
            },
            {
                "uri": "maplevault://settings",
                "name": "App & AI Settings (Redacted)",
                "description": "Ajustes generales y de IA (sin exponer API keys).",
                "mimeType": "application/json"
            }
        ]
    })
}

pub async fn read_resource(client: &MapleVaultClient, uri: &str) -> Result<Value, String> {
    let data = match uri {
        "maplevault://system/health" => client.get("/system/health").await?.to_value(),
        "maplevault://system/diagnostics" => client.get("/system/diagnostics").await?.to_value(),
        "maplevault://chat/capabilities" => client.get("/chat/capabilities").await?.to_value(),
        "maplevault://chat/actions/history" => client.get("/chat/actions/history").await?.to_value(),
        "maplevault://backups/list" => client.get("/backup/list").await?.to_value(),
        "maplevault://settings" => {
            let app = client.get("/settings").await?.to_value();
            let ai = client.get("/settings/ai").await?.to_value();
            json!({ "app": app, "ai": redact_secrets(ai) })
        }
        other => return Err(format!("Recurso MCP desconocido: {other}")),
    };
    let text = serde_json::to_string_pretty(&data).unwrap_or_else(|_| data.to_string());
    Ok(json!({
        "contents": [{
            "uri": uri,
            "mimeType": "application/json",
            "text": text
        }]
    }))
}

/// Defense-in-depth redaction so MCP responses can never echo raw secret fields.
fn redact_secrets(value: Value) -> Value {
    match value {
        Value::Object(mut map) => {
            for k in ["apiKey", "api_key", "token", "secret"] {
                if map.contains_key(k) {
                    map.insert(k.to_string(), json!("[REDACTED]"));
                }
            }
            for (_, v) in map.iter_mut() {
                if matches!(v, Value::Object(_) | Value::Array(_)) {
                    let next = redact_secrets(v.take());
                    *v = next;
                }
            }
            Value::Object(map)
        }
        Value::Array(arr) => Value::Array(arr.into_iter().map(redact_secrets).collect()),
        other => other,
    }
}

pub fn tools_list() -> Value {
    json!({
        "tools": [
            {
                "name": "system_diagnostics",
                "description": "Obtiene salud del sistema, diagnóstico completo y configuración de IA (redactada) sin capturas de pantalla.",
                "inputSchema": { "type": "object", "properties": {} }
            },
            {
                "name": "library_list",
                "description": "Consulta el catálogo local de anime con filtros opcionales.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "q": { "type": "string" },
                        "genre": { "type": "string" },
                        "status": { "type": "string" },
                        "year": { "type": "integer" },
                        "season": { "type": "string" },
                        "sort": { "type": "string" },
                        "limit": { "type": "integer" },
                        "offset": { "type": "integer" },
                        "withTotal": { "type": "boolean" }
                    }
                }
            },
            {
                "name": "library_get_anime",
                "description": "Obtiene ficha completa y episodios de un anime por ID.",
                "inputSchema": {
                    "type": "object",
                    "properties": { "id": { "type": "integer" } },
                    "required": ["id"]
                }
            },
            {
                "name": "library_import_anime",
                "description": "Importa o actualiza un registro de anime en la biblioteca local (POST /anime/import).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "anime": { "type": "object", "description": "Objeto anime con al menos title." }
                    },
                    "required": ["anime"]
                }
            },
            {
                "name": "user_list_get",
                "description": "Consulta la lista personal del usuario (watch_status, favorite, user_score).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "status": { "type": "string" },
                        "favorite": { "type": "boolean" }
                    }
                }
            },
            {
                "name": "manga_list",
                "description": "Consulta la biblioteca local de manga.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "q": { "type": "string" },
                        "status": { "type": "string" },
                        "withTotal": { "type": "boolean" }
                    }
                }
            },
            {
                "name": "manga_providers",
                "description": "Lista proveedores de manga activos y candidatos.",
                "inputSchema": { "type": "object", "properties": {} }
            },
            {
                "name": "chat_send",
                "description": "Envía un mensaje a Maple Assistant (Capa 0 regex + escalado opcional a LLM barato). Las escrituras devuelven action + confirmToken sin mutar SQLite.",
                "inputSchema": {
                    "type": "object",
                    "properties": { "message": { "type": "string" } },
                    "required": ["message"]
                }
            },
            {
                "name": "chat_execute_action",
                "description": "Ejecuta una acción protegida del asistente ÚNICAMENTE con confirmToken válido de un solo uso.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "type": { "type": "string" },
                        "confirmToken": { "type": "string" },
                        "data": { "type": "object" }
                    },
                    "required": ["type", "confirmToken"]
                }
            },
            {
                "name": "chat_history",
                "description": "Devuelve el historial de mensajes y auditoría de ejecuciones (incluyendo nlp_engine y costo USD estimado).",
                "inputSchema": { "type": "object", "properties": {} }
            },
            {
                "name": "backup_list",
                "description": "Lista los backups SQLite existentes.",
                "inputSchema": { "type": "object", "properties": {} }
            },
            {
                "name": "backup_create",
                "description": "Crea un nuevo respaldo SQLite mediante VACUUM INTO.",
                "inputSchema": { "type": "object", "properties": {} }
            },
            {
                "name": "ai_settings_get",
                "description": "Lee la configuración activa de IA (provider, model, enabled, hasApiKey). Nunca expone la API key.",
                "inputSchema": { "type": "object", "properties": {} }
            },
            {
                "name": "ai_settings_update",
                "description": "Actualiza proveedor/modelo/URL/habilitación de IA. Si envías apiKey se guarda en secret_store (nunca en SQLite ni en la respuesta).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "provider": { "type": "string", "enum": ["anthropic_haiku", "gemini_flash"] },
                        "model": { "type": "string" },
                        "url": { "type": "string" },
                        "temperature": { "type": "number" },
                        "contextLimit": { "type": "integer" },
                        "maxTokens": { "type": "integer" },
                        "enabled": { "type": "boolean" },
                        "apiKey": { "type": "string" },
                        "clearApiKey": { "type": "boolean" }
                    }
                }
            },
            {
                "name": "ai_settings_test",
                "description": "Prueba la conectividad del proveedor LLM configurado (o pasado en parámetros).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "provider": { "type": "string" },
                        "model": { "type": "string" },
                        "url": { "type": "string" },
                        "apiKey": { "type": "string" }
                    }
                }
            },
            {
                "name": "api_request",
                "description": "Depurador HTTP seguro (solo loopback) para probar cualquiera de las 85 rutas REST de MapleVault.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "method": { "type": "string", "enum": ["GET", "POST", "PUT", "PATCH", "DELETE"] },
                        "path": { "type": "string", "description": "Ruta relativa iniciada con '/', ej. /system/health o /anime?limit=5" },
                        "body": { "type": "object" }
                    },
                    "required": ["method", "path"]
                }
            }
        ]
    })
}

fn build_query(args: &Value, keys: &[&str]) -> String {
    let mut serializer = form_urlencoded::Serializer::new(String::new());
    for k in keys {
        if let Some(v) = args.get(*k) {
            if !v.is_null() {
                let s = match v {
                    Value::String(st) => st.clone(),
                    Value::Bool(b) => b.to_string(),
                    Value::Number(n) => n.to_string(),
                    _ => continue,
                };
                if !s.is_empty() {
                    serializer.append_pair(k, &s);
                }
            }
        }
    }
    let qs = serializer.finish();
    if qs.is_empty() {
        String::new()
    } else {
        format!("?{qs}")
    }
}

fn tool_ok(payload: Value, is_error: bool) -> Value {
    let safe = redact_secrets(payload);
    let text = serde_json::to_string_pretty(&safe).unwrap_or_else(|_| safe.to_string());
    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": is_error
    })
}

pub async fn call_tool(client: &MapleVaultClient, name: &str, args: &Value) -> Value {
    match name {
        "system_diagnostics" => {
            let health = client.get("/system/health").await;
            let diag = client.get("/system/diagnostics").await;
            let ai = client.get("/settings/ai").await;
            match (health, diag, ai) {
                (Ok(h), Ok(d), Ok(a)) => tool_ok(
                    json!({
                        "health": h.to_value(),
                        "diagnostics": d.to_value(),
                        "ai": a.to_value()
                    }),
                    !(h.ok && d.ok && a.ok),
                ),
                (h, d, a) => tool_ok(
                    json!({
                        "healthError": h.err(),
                        "diagnosticsError": d.err(),
                        "aiError": a.err()
                    }),
                    true,
                ),
            }
        }
        "library_list" => {
            let qs = build_query(
                args,
                &["q", "genre", "status", "year", "season", "sort", "limit", "offset", "withTotal"],
            );
            match client.get(&format!("/anime{qs}")).await {
                Ok(r) => tool_ok(r.to_value(), !r.ok),
                Err(e) => tool_ok(json!({ "error": e }), true),
            }
        }
        "library_get_anime" => {
            let Some(id) = args.get("id").and_then(Value::as_i64) else {
                return tool_ok(json!({ "error": "Parámetro entero 'id' requerido." }), true);
            };
            let anime = client.get(&format!("/anime/{id}")).await;
            let eps = client.get(&format!("/anime/{id}/episodes")).await;
            match (anime, eps) {
                (Ok(a), Ok(e)) => tool_ok(
                    json!({ "anime": a.to_value(), "episodes": e.to_value() }),
                    !a.ok,
                ),
                (Err(e), _) | (_, Err(e)) => tool_ok(json!({ "error": e }), true),
            }
        }
        "library_import_anime" => {
            let Some(anime) = args.get("anime").filter(|v| v.is_object()).cloned() else {
                return tool_ok(json!({ "error": "Parámetro objeto 'anime' requerido." }), true);
            };
            match client.post("/anime/import", anime).await {
                Ok(r) => tool_ok(r.to_value(), !r.ok),
                Err(e) => tool_ok(json!({ "error": e }), true),
            }
        }
        "user_list_get" => {
            let qs = build_query(args, &["status", "favorite"]);
            match client.get(&format!("/user-list{qs}")).await {
                Ok(r) => tool_ok(r.to_value(), !r.ok),
                Err(e) => tool_ok(json!({ "error": e }), true),
            }
        }
        "manga_list" => {
            let qs = build_query(args, &["q", "status", "withTotal"]);
            match client.get(&format!("/manga{qs}")).await {
                Ok(r) => tool_ok(r.to_value(), !r.ok),
                Err(e) => tool_ok(json!({ "error": e }), true),
            }
        }
        "manga_providers" => match client.get("/manga/sources").await {
            Ok(r) => tool_ok(r.to_value(), !r.ok),
            Err(e) => tool_ok(json!({ "error": e }), true),
        },
        "chat_send" => {
            let Some(msg) = args.get("message").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                return tool_ok(json!({ "error": "Parámetro string 'message' requerido." }), true);
            };
            match client.post("/chat/message", json!({ "message": msg })).await {
                Ok(r) => tool_ok(r.to_value(), !r.ok),
                Err(e) => tool_ok(json!({ "error": e }), true),
            }
        }
        "chat_execute_action" => {
            let Some(action_type) = args.get("type").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                return tool_ok(json!({ "error": "Parámetro string 'type' requerido." }), true);
            };
            let Some(confirm_token) = args.get("confirmToken").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                return tool_ok(json!({ "error": "Parámetro string 'confirmToken' requerido para acciones de escritura." }), true);
            };
            let data = args.get("data").cloned().unwrap_or_else(|| json!({}));
            match client
                .post(
                    "/chat/execute-action",
                    json!({
                        "type": action_type,
                        "confirmToken": confirm_token,
                        "data": data
                    }),
                )
                .await
            {
                Ok(r) => tool_ok(r.to_value(), !r.ok),
                Err(e) => tool_ok(json!({ "error": e }), true),
            }
        }
        "chat_history" => {
            let msgs = client.get("/chat/history").await;
            let actions = client.get("/chat/actions/history").await;
            match (msgs, actions) {
                (Ok(m), Ok(a)) => tool_ok(
                    json!({ "messages": m.to_value(), "actionHistory": a.to_value() }),
                    !(m.ok && a.ok),
                ),
                (Err(e), _) | (_, Err(e)) => tool_ok(json!({ "error": e }), true),
            }
        }
        "backup_list" => match client.get("/backup/list").await {
            Ok(r) => tool_ok(r.to_value(), !r.ok),
            Err(e) => tool_ok(json!({ "error": e }), true),
        },
        "backup_create" => match client.post("/backup/create", json!({})).await {
            Ok(r) => tool_ok(r.to_value(), !r.ok),
            Err(e) => tool_ok(json!({ "error": e }), true),
        },
        "ai_settings_get" => match client.get("/settings/ai").await {
            Ok(r) => tool_ok(r.to_value(), !r.ok),
            Err(e) => tool_ok(json!({ "error": e }), true),
        },
        "ai_settings_update" => match client.post("/settings/ai", args.clone()).await {
            Ok(r) => tool_ok(r.to_value(), !r.ok),
            Err(e) => tool_ok(json!({ "error": e }), true),
        },
        "ai_settings_test" => match client.post("/settings/ai/test", args.clone()).await {
            Ok(r) => tool_ok(r.to_value(), !r.ok),
            Err(e) => tool_ok(json!({ "error": e }), true),
        },
        "api_request" => {
            let Some(method) = args.get("method").and_then(Value::as_str) else {
                return tool_ok(json!({ "error": "Parámetro 'method' requerido." }), true);
            };
            let Some(path) = args.get("path").and_then(Value::as_str) else {
                return tool_ok(json!({ "error": "Parámetro 'path' requerido." }), true);
            };
            let body = args.get("body").cloned();
            match client.request(method, path, body).await {
                Ok(r) => tool_ok(r.to_value(), !r.ok),
                Err(e) => tool_ok(json!({ "error": e }), true),
            }
        }
        other => tool_ok(json!({ "error": format!("Herramienta MCP desconocida: {other}") }), true),
    }
}

pub async fn handle_jsonrpc_message(client: &MapleVaultClient, raw_msg: &Value) -> Option<Value> {
    let id = raw_msg.get("id").cloned();
    let method = raw_msg.get("method").and_then(Value::as_str).unwrap_or("");
    let params = raw_msg.get("params").cloned().unwrap_or_else(|| json!({}));

    // Notifications (no `id`) never emit a JSON-RPC response.
    if id.is_none() || method.starts_with("notifications/") {
        return None;
    }
    let req_id = id.unwrap();

    let result = match method {
        "initialize" => Ok(json!({
            "protocolVersion": MCP_PROTOCOL_VERSION,
            "serverInfo": {
                "name": SERVER_NAME,
                "version": SERVER_VERSION
            },
            "capabilities": {
                "tools": {},
                "resources": {}
            }
        })),
        "ping" => Ok(json!({})),
        "resources/list" => Ok(resources_list()),
        "resources/read" => {
            let uri = params.get("uri").and_then(Value::as_str).unwrap_or("");
            read_resource(client, uri).await
        }
        "tools/list" => Ok(tools_list()),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let arguments = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            Ok(call_tool(client, name, &arguments).await)
        }
        other => {
            return Some(json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "error": {
                    "code": -32601,
                    "message": format!("Method not found: {other}")
                }
            }));
        }
    };

    match result {
        Ok(res) => Some(json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": res
        })),
        Err(msg) => Some(json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "error": {
                "code": -32602,
                "message": msg
            }
        })),
    }
}
