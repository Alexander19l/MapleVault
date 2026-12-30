use axum::{
    extract::{Request, State},
    http::{header, HeaderValue, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use subtle::ConstantTimeEq;
use url::Url;

pub const SESSION_TOKEN_HEADER: &str = "x-maplevault-token";

const TRUSTED_HTTP_ORIGINS: &[&str] = &[
    "http://localhost:5173",
    "http://127.0.0.1:5173",
    "http://localhost:5000",
    "http://127.0.0.1:5000",
    "tauri://localhost",
    "http://tauri.localhost",
    "https://tauri.localhost",
];

/// Mirrors `isAllowedCorsOrigin` in `app/backend/src/security/corsPolicy.ts`.
pub fn is_allowed_cors_origin(origin: Option<&str>, has_session_token: bool) -> bool {
    let Some(origin) = origin else {
        return true;
    };
    if TRUSTED_HTTP_ORIGINS.contains(&origin) || is_trusted_loopback_dev_origin(origin) {
        return true;
    }
    if origin.starts_with("file://") || origin.starts_with("vscode-webview://") {
        return true;
    }
    origin == "null" && has_session_token
}

fn is_trusted_loopback_dev_origin(origin: &str) -> bool {
    let Ok(parsed) = Url::parse(origin) else {
        return false;
    };
    let is_loopback = parsed.scheme() == "http"
        && matches!(parsed.host_str(), Some("localhost") | Some("127.0.0.1"));
    let port_ok = parsed
        .port()
        .map(|p| (5173..=5179).contains(&p))
        .unwrap_or(false);
    is_loopback && port_ok
}

pub fn tokens_match(expected: &str, supplied: &str) -> bool {
    let a = expected.as_bytes();
    let b = supplied.as_bytes();
    a.len() == b.len() && bool::from(a.ct_eq(b))
}

#[derive(Clone, Copy, Debug)]
pub struct RateLimitConfig {
    pub window_ms: u64,
    pub max_requests: u32,
    pub block_duration_ms: Option<u64>,
}

pub const RATE_LIMIT_GENERAL: RateLimitConfig = RateLimitConfig {
    window_ms: 60_000,
    max_requests: 500,
    block_duration_ms: None,
};
pub const RATE_LIMIT_SCRAPING: RateLimitConfig = RateLimitConfig {
    window_ms: 60_000,
    max_requests: 20,
    block_duration_ms: Some(120_000),
};
pub const RATE_LIMIT_CHAT: RateLimitConfig = RateLimitConfig {
    window_ms: 60_000,
    max_requests: 30,
    block_duration_ms: None,
};
pub const RATE_LIMIT_SEARCH: RateLimitConfig = RateLimitConfig {
    window_ms: 10_000,
    max_requests: 50,
    block_duration_ms: None,
};

#[derive(Clone, Debug)]
struct RequestRecord {
    count: u32,
    reset_at_ms: u64,
    blocked: bool,
}

#[derive(Clone, Debug)]
pub struct RateLimitResult {
    pub allowed: bool,
    pub remaining: u32,
    pub reset_at_ms: u64,
    pub limit: u32,
}

#[derive(Clone, Default)]
pub struct RateLimiter {
    store: Arc<Mutex<HashMap<String, RequestRecord>>>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

impl RateLimiter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn check(&self, key: &str, config: RateLimitConfig) -> RateLimitResult {
        self.check_at(key, config, now_ms())
    }

    pub fn check_at(&self, key: &str, config: RateLimitConfig, now: u64) -> RateLimitResult {
        let mut store = self.store.lock().unwrap_or_else(|e| e.into_inner());
        let entry = store.get_mut(key);

        match entry {
            None => {
                let reset_at_ms = now + config.window_ms;
                store.insert(
                    key.to_string(),
                    RequestRecord {
                        count: 1,
                        reset_at_ms,
                        blocked: false,
                    },
                );
                RateLimitResult {
                    allowed: true,
                    remaining: config.max_requests.saturating_sub(1),
                    reset_at_ms,
                    limit: config.max_requests,
                }
            }
            Some(record) if record.reset_at_ms <= now && !record.blocked => {
                record.count = 1;
                record.reset_at_ms = now + config.window_ms;
                RateLimitResult {
                    allowed: true,
                    remaining: config.max_requests.saturating_sub(1),
                    reset_at_ms: record.reset_at_ms,
                    limit: config.max_requests,
                }
            }
            Some(record) if record.blocked => {
                let block_dur = config.block_duration_ms.unwrap_or(config.window_ms);
                if now < record.reset_at_ms + block_dur {
                    RateLimitResult {
                        allowed: false,
                        remaining: 0,
                        reset_at_ms: record.reset_at_ms,
                        limit: config.max_requests,
                    }
                } else {
                    record.blocked = false;
                    record.count = 1;
                    record.reset_at_ms = now + config.window_ms;
                    RateLimitResult {
                        allowed: true,
                        remaining: config.max_requests.saturating_sub(1),
                        reset_at_ms: record.reset_at_ms,
                        limit: config.max_requests,
                    }
                }
            }
            Some(record) => {
                record.count += 1;
                if record.count > config.max_requests {
                    if config.block_duration_ms.is_some() {
                        record.blocked = true;
                    }
                    RateLimitResult {
                        allowed: false,
                        remaining: 0,
                        reset_at_ms: record.reset_at_ms,
                        limit: config.max_requests,
                    }
                } else {
                    RateLimitResult {
                        allowed: true,
                        remaining: config.max_requests - record.count,
                        reset_at_ms: record.reset_at_ms,
                        limit: config.max_requests,
                    }
                }
            }
        }
    }
}

#[derive(Clone)]
pub struct SecurityState {
    pub api_token: String,
    pub rate_limiter: RateLimiter,
}

pub async fn security_headers_middleware(req: Request, next: Next) -> Response {
    let mut res = next.run(req).await;
    let headers = res.headers_mut();
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        "x-xss-protection",
        HeaderValue::from_static("1; mode=block"),
    );
    res
}

pub async fn cors_middleware(
    State(state): State<SecurityState>,
    req: Request,
    next: Next,
) -> Response {
    let origin = req
        .headers()
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let has_token = !state.api_token.trim().is_empty();

    if !is_allowed_cors_origin(origin.as_deref(), has_token) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({
                "error": "Bloqueado por la poltica de seguridad CORS de MapleVault (Origen no permitido)"
            })),
        )
            .into_response();
    }

    if req.method() == Method::OPTIONS {
        let mut res = StatusCode::NO_CONTENT.into_response();
        apply_cors_headers(res.headers_mut(), origin.as_deref());
        return res;
    }

    let mut res = next.run(req).await;
    apply_cors_headers(res.headers_mut(), origin.as_deref());
    res
}

fn apply_cors_headers(headers: &mut axum::http::HeaderMap, origin: Option<&str>) {
    if let Some(o) = origin {
        if let Ok(val) = HeaderValue::from_str(o) {
            headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, val);
            headers.insert(header::VARY, HeaderValue::from_static("Origin"));
        }
    }
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET,POST,PUT,PATCH,DELETE,OPTIONS"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("Content-Type, X-MapleVault-Token"),
    );
}

pub async fn session_auth_middleware(
    State(state): State<SecurityState>,
    req: Request,
    next: Next,
) -> Response {
    let expected = state.api_token.trim();
    let path = req.uri().path();
    if expected.is_empty()
        || req.method() == Method::OPTIONS
        || path == "/health"
        || path == "/manga/online/page-proxy"
    {
        return next.run(req).await;
    }

    let supplied = req
        .headers()
        .get(SESSION_TOKEN_HEADER)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    if tokens_match(expected, supplied) {
        return next.run(req).await;
    }

    (
        StatusCode::UNAUTHORIZED,
        Json(json!({ "error": "Sesión local no autorizada." })),
    )
        .into_response()
}

pub async fn rate_limit_middleware(
    State(state): State<SecurityState>,
    req: Request,
    next: Next,
) -> Response {
    let path = req.uri().path();
    let (bucket, config) = match path {
        "/chat/message" | "/chat/execute-action" => ("chat", RATE_LIMIT_CHAT),
        "/scraping/sync-season" | "/scraping/sync-years" => ("scraping", RATE_LIMIT_SCRAPING),
        "/search" => ("search", RATE_LIMIT_SEARCH),
        _ => ("general", RATE_LIMIT_GENERAL),
    };
    let key = format!("{bucket}:{path}");
    let result = state.rate_limiter.check(&key, config);

    let mut res = if !result.allowed {
        let retry_after = result.reset_at_ms.saturating_sub(now_ms()).div_ceil(1000);
        (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({
                "error": "Demasiadas solicitudes. Por favor, espera un momento antes de continuar.",
                "retryAfter": retry_after
            })),
        )
            .into_response()
    } else {
        next.run(req).await
    };

    let headers = res.headers_mut();
    if let Ok(v) = HeaderValue::from_str(&result.limit.to_string()) {
        headers.insert("x-ratelimit-limit", v);
    }
    if let Ok(v) = HeaderValue::from_str(&result.remaining.to_string()) {
        headers.insert("x-ratelimit-remaining", v);
    }
    if let Ok(v) = HeaderValue::from_str(&result.reset_at_ms.div_ceil(1000).to_string()) {
        headers.insert("x-ratelimit-reset", v);
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cors_policy_matches_node_rules() {
        assert!(is_allowed_cors_origin(None, false));
        assert!(is_allowed_cors_origin(Some("http://localhost:5173"), false));
        assert!(is_allowed_cors_origin(Some("http://127.0.0.1:5179"), false));
        assert!(is_allowed_cors_origin(Some("http://localhost:5000"), false));
        assert!(is_allowed_cors_origin(Some("tauri://localhost"), false));
        assert!(is_allowed_cors_origin(Some("http://tauri.localhost"), false));
        assert!(is_allowed_cors_origin(Some("https://tauri.localhost"), false));
        assert!(is_allowed_cors_origin(Some("file:///app/index.html"), false));
        assert!(is_allowed_cors_origin(Some("vscode-webview://abc"), false));
        assert!(!is_allowed_cors_origin(Some("https://evil.example"), false));
        assert!(!is_allowed_cors_origin(Some("http://localhost:5180"), false));
        assert!(!is_allowed_cors_origin(Some("null"), false));
        assert!(is_allowed_cors_origin(Some("null"), true));
    }

    #[test]
    fn constant_time_token_check() {
        assert!(tokens_match("secret-123", "secret-123"));
        assert!(!tokens_match("secret-123", "secret-124"));
        assert!(!tokens_match("secret-123", "secret-12"));
    }

    #[test]
    fn rate_limiter_enforces_window_and_block() {
        let limiter = RateLimiter::new();
        let cfg = RateLimitConfig {
            window_ms: 1000,
            max_requests: 2,
            block_duration_ms: Some(5000),
        };
        assert!(limiter.check_at("k", cfg, 100).allowed);
        assert!(limiter.check_at("k", cfg, 200).allowed);
        assert!(!limiter.check_at("k", cfg, 300).allowed);
        // Still blocked even after window ends (1100 < 1100 + 5000)
        assert!(!limiter.check_at("k", cfg, 2000).allowed);
        // Unblocked after reset + block_duration
        assert!(limiter.check_at("k", cfg, 6200).allowed);
    }
}
