use reqwest::{redirect::Policy, Client, Method};
use serde_json::{json, Value};
use std::time::Duration;
use url::Url;

#[derive(Debug, Clone)]
pub struct ApiResponse {
    pub status: u16,
    pub ok: bool,
    pub body: Value,
}

impl ApiResponse {
    pub fn to_value(&self) -> Value {
        json!({
            "status": self.status,
            "ok": self.ok,
            "body": self.body
        })
    }
}

#[derive(Clone)]
pub struct MapleVaultClient {
    http: Client,
    base_url: String,
    api_token: Option<String>,
}

/// Restricts MCP client target URLs to local loopback only (prevents SSRF via `--url` / env).
pub fn validate_loopback_base_url(raw_url: &str) -> Result<String, String> {
    let trimmed = raw_url.trim().trim_end_matches('/');
    let parsed = Url::parse(trimmed).map_err(|_| format!("URL inválida: {trimmed}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!("Esquema no permitido: {}", parsed.scheme()));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("No se permiten credenciales embebidas en la URL.".to_string());
    }
    let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    let is_loopback = matches!(host.as_str(), "127.0.0.1" | "localhost" | "::1" | "[::1]");
    if !is_loopback {
        return Err(format!(
            "Por seguridad, maplevault-mcp solo puede conectarse a loopback (127.0.0.1/localhost/::1), no a {host}."
        ));
    }
    Ok(trimmed.to_string())
}

/// Validates an API path passed to `api_request` so it cannot escape the loopback origin or traverse.
pub fn validate_api_path(path: &str) -> Result<String, String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err("La ruta API no puede estar vacía.".to_string());
    }
    if !trimmed.starts_with('/') {
        return Err("La ruta API debe comenzar con '/'.".to_string());
    }
    if trimmed.starts_with("//") {
        return Err("No se permiten rutas protocol-relative ('//').".to_string());
    }
    if trimmed.contains("://") {
        return Err("No se permiten URLs absolutas en 'path'.".to_string());
    }
    if trimmed.contains('\r') || trimmed.contains('\n') || trimmed.contains('\0') {
        return Err("La ruta API contiene caracteres de control no permitidos.".to_string());
    }
    // Check path portion (before any query string) for traversal segments.
    let path_only = trimmed.split('?').next().unwrap_or(trimmed);
    if path_only.contains('\\')
        || path_only
            .split('/')
            .any(|seg| seg == ".." || seg == ".")
    {
        return Err("No se permite path traversal ('..' o '.') en la ruta API.".to_string());
    }
    // Reject encoded traversal attempts like %2e%2e
    let lower_path = path_only.to_ascii_lowercase();
    if lower_path.contains("%2e%2e") || lower_path.contains("%2f") || lower_path.contains("%5c") {
        return Err("No se permiten secuencias codificadas de traversal en la ruta API.".to_string());
    }
    Ok(trimmed.to_string())
}

impl MapleVaultClient {
    pub fn new(base_url: &str, api_token: Option<String>) -> Result<Self, String> {
        let normalized = validate_loopback_base_url(base_url)?;
        let http = Client::builder()
            .redirect(Policy::none())
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|e| format!("Error inicializando cliente HTTP: {e}"))?;
        let token = api_token
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty());
        Ok(Self {
            http,
            base_url: normalized,
            api_token: token,
        })
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub async fn request(
        &self,
        method_str: &str,
        path: &str,
        body: Option<Value>,
    ) -> Result<ApiResponse, String> {
        let safe_path = validate_api_path(path)?;
        let method = match method_str.trim().to_ascii_uppercase().as_str() {
            "GET" => Method::GET,
            "POST" => Method::POST,
            "PUT" => Method::PUT,
            "PATCH" => Method::PATCH,
            "DELETE" => Method::DELETE,
            other => {
                return Err(format!(
                    "Método HTTP no permitido: {other}. Permitidos: GET, POST, PUT, PATCH, DELETE."
                ))
            }
        };

        let url = format!("{}{}", self.base_url, safe_path);
        let mut req = self.http.request(method, &url);
        if let Some(ref token) = self.api_token {
            req = req.header("X-MapleVault-Token", token);
        }
        if let Some(payload) = body {
            req = req.json(&payload);
        }

        let resp = req
            .send()
            .await
            .map_err(|e| format!("No se pudo contactar MapleVault en {url}: {e}"))?;
        let status = resp.status().as_u16();
        let ok = resp.status().is_success();
        let text = resp.text().await.unwrap_or_default();
        let body = if text.trim().is_empty() {
            Value::Null
        } else {
            serde_json::from_str::<Value>(&text).unwrap_or_else(|_| Value::String(text))
        };

        Ok(ApiResponse { status, ok, body })
    }

    pub async fn get(&self, path: &str) -> Result<ApiResponse, String> {
        self.request("GET", path, None).await
    }

    pub async fn post(&self, path: &str, body: Value) -> Result<ApiResponse, String> {
        self.request("POST", path, Some(body)).await
    }
}
