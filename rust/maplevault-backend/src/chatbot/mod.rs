pub mod actions;
pub mod capabilities;
pub mod commands;
pub mod domain_guard;
pub mod memory;
pub mod nlp;
pub mod providers;
pub mod sanitize;
pub mod secret_store;
pub mod sync_job;

pub use capabilities::capabilities_payload;
pub use domain_guard::{evaluate_domain_guard, OUT_OF_SCOPE_REPLY};
pub use providers::{
    default_tool_definitions, map_tool_decision_to_nlp_result, AnthropicHaikuProvider,
    GeminiFlashProvider, LlmIntentDecision, LlmProvider, LlmProviderConfig, LlmProviderKind,
    LocalRegexProvider, ToolDefinition,
};

use rand::RngCore;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::chatbot::commands::handle_local_intent;
use crate::chatbot::memory::remember_intent_run;
use crate::chatbot::nlp::{parse_intent_regex, NlpResult};
use crate::chatbot::sanitize::{sanitize_chat_input, sanitize_chat_response};
use crate::db::Database;
use crate::settings::{get_ai_settings, validate_ai_provider_url};
use crate::AppState;

pub const CONFIRMATION_TTL_MS: u64 = 5 * 60 * 1000;

/// Exact 11 write actions from `app/backend/src/chatbot/actionPolicies.ts`.
pub const CHATBOT_ALLOWED_ACTIONS: &[&str] = &[
    "add_anime",
    "resolve_duplicates",
    "update_status",
    "update_score",
    "remove_from_list",
    "clear_user_list",
    "mark_watched",
    "mark_all_watched",
    "batch_update_status",
    "delete_anime",
    "sync_all",
];

pub fn is_allowed_chatbot_action(action_type: &str) -> bool {
    CHATBOT_ALLOWED_ACTIONS.contains(&action_type)
}

pub fn requires_chatbot_confirmation(action_type: &str) -> bool {
    is_allowed_chatbot_action(action_type)
}

#[derive(Debug, Clone)]
pub struct PendingAction {
    pub action_type: String,
    pub data: Value,
    pub confirm_message: String,
    pub expires_at_ms: u64,
}

#[derive(Clone, Default)]
pub struct ActionConfirmationStore {
    inner: Arc<Mutex<HashMap<String, PendingAction>>>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

impl ActionConfirmationStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a single-use 16-byte random hex token with a 5-minute TTL.
    pub fn register(&self, action_type: &str, data: Value, confirm_message: &str) -> String {
        let mut bytes = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut bytes);
        let token = hex::encode(bytes);
        let pending = PendingAction {
            action_type: action_type.to_string(),
            data,
            confirm_message: confirm_message.to_string(),
            expires_at_ms: now_ms() + CONFIRMATION_TTL_MS,
        };
        let mut map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        map.insert(token.clone(), pending);
        token
    }

    /// Consumes a pending token once. Enforces action-type match and returns the stored
    /// immutable payload (never trusts caller-mutated `data`).
    pub fn consume(&self, token: &str, expected_action_type: &str) -> Result<PendingAction, &'static str> {
        let mut map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(pending) = map.remove(token) else {
            return Err("Token de confirmación inválido o ya utilizado.");
        };
        if pending.expires_at_ms < now_ms() {
            return Err("El token de confirmación ha expirado.");
        }
        if pending.action_type != expected_action_type {
            return Err("El tipo de acción no coincide con el token confirmado.");
        }
        Ok(pending)
    }

    pub fn clear(&self) {
        let mut map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        map.clear();
    }
}

pub async fn record_prompt_run_audit(
    db: &Database,
    user_prompt: &str,
    detected_intent: &str,
    nlp_engine: &str,
    selected_tool: &str,
    tool_params: &Value,
    requires_confirmation: bool,
    status: &str,
    result_text: &str,
    latency_ms: i64,
    error_message: &str,
) -> Result<(), crate::db::DbError> {
    record_prompt_run_audit_with_telemetry(
        db,
        user_prompt,
        detected_intent,
        nlp_engine,
        selected_tool,
        tool_params,
        requires_confirmation,
        status,
        result_text,
        latency_ms,
        error_message,
        "",
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn record_prompt_run_audit_with_telemetry(
    db: &Database,
    user_prompt: &str,
    detected_intent: &str,
    nlp_engine: &str,
    selected_tool: &str,
    tool_params: &Value,
    requires_confirmation: bool,
    status: &str,
    result_text: &str,
    latency_ms: i64,
    error_message: &str,
    model_response_parsed: &str,
) -> Result<(), crate::db::DbError> {
    let prompt = user_prompt.to_string();
    let intent = detected_intent.to_string();
    let engine = nlp_engine.to_string();
    let tool = selected_tool.to_string();
    let params_json = serde_json::to_string(tool_params).unwrap_or_else(|_| "{}".to_string());
    let req_conf = if requires_confirmation { 1i64 } else { 0i64 };
    let st = status.to_string();
    let res = result_text.to_string();
    let err = error_message.to_string();
    let parsed = model_response_parsed.to_string();

    db.run(move |conn| {
        conn.execute(
            "INSERT INTO assistant_prompt_runs (
                user_prompt, model_response_raw, model_response_parsed,
                detected_intent, nlp_engine, selected_tool, tool_params,
                requires_confirmation, execution_status, execution_result,
                latency_ms, error_message
             ) VALUES (?1, '', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            rusqlite::params![prompt, parsed, intent, engine, tool, params_json, req_conf, st, res, latency_ms, err],
        )?;
        Ok(())
    })
    .await
}

/// Layer 1 escalation: invoked ONLY when Layer 0 regex returns `UNKNOWN` and AI settings are enabled.
async fn try_escalate_to_llm(
    state: &AppState,
    sanitized: &str,
    language: &str,
) -> Result<Option<(LlmIntentDecision, Option<NlpResult>)>, String> {
    let ai = get_ai_settings(&state.db)
        .await
        .map_err(|e| format!("Error leyendo ajustes de IA: {e}"))?;
    if !ai.enabled {
        return Ok(None);
    }

    let validated = validate_ai_provider_url(&ai.provider, &ai.url);
    if !validated.valid {
        return Err(validated
            .reason
            .unwrap_or_else(|| "URL de proveedor IA inválida.".to_string()));
    }

    let tools = default_tool_definitions();
    let max_tokens = ai.max_tokens.clamp(64, 1024) as u32;
    let temperature = ai.temperature.clamp(0.0, 1.0) as f32;

    let decision = match ai.provider.as_str() {
        "anthropic_haiku" => {
            let (maybe_key, _) = secret_store::resolve_api_key(&state.db.db_dir, "anthropic_haiku");
            let Some(api_key) = maybe_key else {
                return Err("Falta API key para anthropic_haiku.".to_string());
            };
            let provider = AnthropicHaikuProvider::new(
                state.no_redirect_http_client.clone(),
                validated.url,
                ai.model,
                api_key,
                max_tokens,
                temperature,
            );
            provider.classify_and_propose_tool(sanitized, &tools).await?
        }
        "gemini_flash" => {
            let (maybe_key, _) = secret_store::resolve_api_key(&state.db.db_dir, "gemini_flash");
            let Some(api_key) = maybe_key else {
                return Err("Falta API key para gemini_flash.".to_string());
            };
            let provider = GeminiFlashProvider::new(
                state.no_redirect_http_client.clone(),
                validated.url,
                ai.model,
                api_key,
                max_tokens,
                temperature,
            );
            provider.classify_and_propose_tool(sanitized, &tools).await?
        }
        other => return Err(format!("Proveedor IA no soportado: {other}")),
    };

    let mapped = map_tool_decision_to_nlp_result(&decision, language);
    Ok(Some((decision, mapped)))
}

pub async fn handle_chat_message(state: &AppState, raw_message: &str) -> Value {
    let sanitized = sanitize_chat_input(raw_message);
    if sanitized.is_empty() {
        return json!({ "text": "" });
    }

    let start = Instant::now();
    let mut nlp = parse_intent_regex(&sanitized);
    let mut telemetry_json = String::new();
    let mut llm_error = String::new();
    let mut exec_status = "SUCCESS";
    let mut meta_obj = json!({
        "engine": nlp.engine,
        "model": "local-regex",
        "estimatedCostUsd": 0.0
    });

    let mut response = if nlp.intent == "UNKNOWN" {
        let verdict = evaluate_domain_guard(&sanitized);
        if !verdict.allowed {
            exec_status = "REJECTED";
            llm_error = verdict.reason.unwrap_or("out_of_scope").to_string();
            nlp.intent = "OUT_OF_SCOPE".to_string();
            nlp.engine = "domain_guard".to_string();
            meta_obj = json!({
                "engine": "domain_guard",
                "model": "local-domain-guard",
                "blockedReason": llm_error,
                "estimatedCostUsd": 0.0
            });
            json!({ "text": OUT_OF_SCOPE_REPLY })
        } else {
            match try_escalate_to_llm(state, &sanitized, &nlp.language).await {
                Ok(Some((decision, Some(mapped_nlp)))) => {
                    telemetry_json = decision.telemetry_json();
                    meta_obj = json!({
                        "engine": decision.engine,
                        "model": decision.model,
                        "toolName": decision.tool_name,
                        "inputTokens": decision.input_tokens,
                        "outputTokens": decision.output_tokens,
                        "cacheReadTokens": decision.cache_read_tokens,
                        "cacheCreationTokens": decision.cache_creation_tokens,
                        "estimatedCostUsd": decision.estimated_cost_usd
                    });
                    nlp = mapped_nlp;
                    handle_local_intent(state, &nlp).await
                }
                Ok(Some((decision, None))) => {
                    // Strict MapleVault-only tool allow-list: NEVER pass raw free-form LLM text through.
                    telemetry_json = decision.telemetry_json();
                    exec_status = "REJECTED";
                    llm_error = if decision.tool_name.as_deref() == Some("out_of_scope") {
                        "out_of_scope".to_string()
                    } else {
                        "non_tool_or_disallowed_response".to_string()
                    };
                    meta_obj = json!({
                        "engine": decision.engine,
                        "model": decision.model,
                        "toolName": decision.tool_name,
                        "blockedReason": llm_error,
                        "inputTokens": decision.input_tokens,
                        "outputTokens": decision.output_tokens,
                        "cacheReadTokens": decision.cache_read_tokens,
                        "cacheCreationTokens": decision.cache_creation_tokens,
                        "estimatedCostUsd": decision.estimated_cost_usd
                    });
                    nlp.engine = decision.engine.clone();
                    nlp.intent = "OUT_OF_SCOPE".to_string();
                    json!({ "text": OUT_OF_SCOPE_REPLY })
                }
                Ok(None) => handle_local_intent(state, &nlp).await,
                Err(err) => {
                    exec_status = "DEGRADED";
                    llm_error = err;
                    handle_local_intent(state, &nlp).await
                }
            }
        }
    } else {
        handle_local_intent(state, &nlp).await
    };
    remember_intent_run(&state.db, &nlp.intent, &Value::Object(nlp.entities.clone())).await;

    let raw_text = response
        .get("text")
        .or_else(|| response.get("message"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let safe_text = sanitize_chat_response(&raw_text);

    if let Some(obj) = response.as_object_mut() {
        obj.insert("text".to_string(), Value::String(safe_text.clone()));
        obj.insert("message".to_string(), Value::String(safe_text.clone()));
        obj.insert("meta".to_string(), meta_obj);
    }

    // Register single-use confirmation token for protected actions.
    let mut selected_tool = "none".to_string();
    let mut req_conf = false;
    if let Some(action_obj) = response.get_mut("action").and_then(Value::as_object_mut) {
        if let Some(action_type) = action_obj.get("type").and_then(Value::as_str).map(str::to_string) {
            selected_tool = action_type.clone();
            if requires_chatbot_confirmation(&action_type) {
                let data = action_obj.get("data").cloned().unwrap_or_else(|| json!({}));
                let msg = action_obj
                    .get("confirmMessage")
                    .and_then(Value::as_str)
                    .unwrap_or("Acción requerida")
                    .to_string();
                let token = state.confirmations.register(&action_type, data, &msg);
                action_obj.insert("confirmToken".to_string(), Value::String(token));
                req_conf = true;
            }
        }
    }

    let user_msg_db: String = sanitized.chars().take(1000).collect();
    let assistant_msg_db: String = safe_text.chars().take(1000).collect();
    let visual_json = response
        .get("visualData")
        .and_then(|v| if v.is_null() { None } else { serde_json::to_string(v).ok() });
    let action_json = response
        .get("action")
        .and_then(|v| if v.is_null() { None } else { serde_json::to_string(v).ok() });

    let _ = state
        .db
        .run(move |conn| {
            conn.execute(
                "INSERT INTO chat_messages (role, content) VALUES ('user', ?1)",
                rusqlite::params![user_msg_db],
            )?;
            conn.execute(
                "INSERT INTO chat_messages (role, content, visual_data, action) VALUES ('assistant', ?1, ?2, ?3)",
                rusqlite::params![assistant_msg_db, visual_json, action_json],
            )?;
            Ok(())
        })
        .await;

    let latency_ms = start.elapsed().as_millis() as i64;
    let entities_val = Value::Object(nlp.entities.clone());
    let _ = record_prompt_run_audit_with_telemetry(
        &state.db,
        &sanitized,
        &nlp.intent,
        &nlp.engine,
        &selected_tool,
        &entities_val,
        req_conf,
        exec_status,
        &safe_text,
        latency_ms,
        &llm_error,
        &telemetry_json,
    )
    .await;

    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chatbot::actions::execute_chatbot_action;
    use tempfile::tempdir;

    #[test]
    fn confirmation_token_is_single_use_and_locks_payload_and_type() {
        let store = ActionConfirmationStore::new();
        assert_eq!(CHATBOT_ALLOWED_ACTIONS.len(), 11);
        for action in CHATBOT_ALLOWED_ACTIONS {
            assert!(requires_chatbot_confirmation(action));
        }
        assert!(!requires_chatbot_confirmation("drop_database"));

        let token = store.register("update_score", json!({"anime_id": 7, "score": 9}), "Calificar");
        assert!(store.consume(&token, "delete_anime").is_err(), "Consumed token must match action type");
        assert!(store.consume(&token, "update_score").is_err());

        let token2 = store.register("update_score", json!({"anime_id": 7, "score": 9}), "Calificar");
        let consumed = store.consume(&token2, "update_score").unwrap();
        assert_eq!(consumed.data["score"], 9);
        assert!(store.consume(&token2, "update_score").is_err(), "Single use only");
    }

    #[tokio::test]
    async fn full_chat_confirmation_immutable_payload_and_audit_flow() {
        let dir = tempdir().unwrap();
        let db = Database::open(dir.path().join("database.sqlite")).unwrap();
        db.init_schema().await.unwrap();
        let anime_id: i64 = db
            .run(|conn| {
                conn.execute("INSERT INTO anime (title, year, type) VALUES ('Frieren', 2023, 'tv')", [])?;
                Ok(conn.last_insert_rowid())
            })
            .await
            .unwrap();

        let state = AppState::new(db, "test".to_string(), "".to_string(), "secret".to_string());

        // Propose score update via chat
        let resp = handle_chat_message(&state, "le doy un 9 de 10 a Frieren").await;
        assert_eq!(resp["action"]["type"], "update_score");
        let token = resp["action"]["confirmToken"].as_str().unwrap().to_string();

        // Missing token rejected
        let rej1 = execute_chatbot_action(&state, "update_score", json!({"animeId": anime_id, "userScore": 10}), None).await;
        assert!(rej1.contains("confirmación"));

        // Mismatched type rejected (and consumes token)
        let rej2 = execute_chatbot_action(&state, "delete_anime", json!({"animeId": anime_id}), Some(&token)).await;
        assert!(rej2.contains("no coincide"));
        let rej3 = execute_chatbot_action(&state, "update_score", json!({"animeId": anime_id, "userScore": 9}), Some(&token)).await;
        assert!(rej3.contains("no es válido"));

        // Re-propose, attempt caller payload tamper (score=1 instead of 9), verify stored payload (9) wins
        let resp2 = handle_chat_message(&state, "le doy un 9 de 10 a Frieren").await;
        let token2 = resp2["action"]["confirmToken"].as_str().unwrap().to_string();
        let ok_msg = execute_chatbot_action(&state, "update_score", json!({"animeId": anime_id, "userScore": 1}), Some(&token2)).await;
        assert!(ok_msg.contains("9/10"));

        let saved_score: i64 = state
            .db
            .run(move |conn| Ok(conn.query_row("SELECT user_score FROM user_list WHERE anime_id = ?1", rusqlite::params![anime_id], |r| r.get(0))?))
            .await
            .unwrap();
        assert_eq!(saved_score, 9);

        // Single-use replay rejected
        let replay = execute_chatbot_action(&state, "update_score", json!({}), Some(&token2)).await;
        assert!(replay.contains("no es válido"));

        // Verify audit trail recorded both prompts and executions
        let audit_count: i64 = state
            .db
            .run(|conn| Ok(conn.query_row("SELECT COUNT(*) FROM assistant_prompt_runs", [], |r| r.get(0))?))
            .await
            .unwrap();
        assert!(audit_count >= 5);
    }

    #[tokio::test]
    async fn layer0_provider_costs_zero() {
        let provider = LocalRegexProvider;
        let decision = provider
            .classify_and_propose_tool("busca frieren", &default_tool_definitions())
            .await
            .unwrap();
        assert_eq!(decision.estimated_cost_usd, 0.0);
        assert_eq!(decision.tool_name.as_deref(), Some("search_anime"));
    }
}
