use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};

#[cfg(any(target_os = "linux", windows))]
use std::io::Write;

pub const SECRET_SERVICE_NAME: &str = "maplevault";
pub const SUPPORTED_SECRET_PROVIDERS: &[&str] = &["anthropic_haiku", "gemini_flash"];

fn memory_store() -> &'static Mutex<HashMap<(String, String), String>> {
    static STORE: OnceLock<Mutex<HashMap<(String, String), String>>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn is_test_mode() -> bool {
    std::env::var("NODE_ENV").as_deref() == Ok("test")
        || std::env::var("MAPLEVAULT_DISABLE_OS_KEYRING").as_deref() == Ok("1")
}

fn scope_key(scope: &Path) -> String {
    scope.to_string_lossy().to_string()
}

pub fn is_supported_secret_provider(provider: &str) -> bool {
    SUPPORTED_SECRET_PROVIDERS.contains(&provider)
}

pub fn validate_api_key(api_key: &str) -> Result<String, String> {
    let trimmed = api_key.trim();
    if trimmed.is_empty() {
        return Err("La API key no puede estar vacía.".to_string());
    }
    if trimmed.len() > 512 {
        return Err("La API key supera el largo máximo permitido (512).".to_string());
    }
    if trimmed
        .chars()
        .any(|c| c == '\r' || c == '\n' || c == '\0' || c.is_control())
    {
        return Err("La API key contiene caracteres de control no permitidos.".to_string());
    }
    Ok(trimmed.to_string())
}

fn lookup_env_key(provider: &str) -> Option<String> {
    let vars: &[&str] = match provider {
        "anthropic_haiku" => &["MAPLEVAULT_ANTHROPIC_API_KEY", "ANTHROPIC_API_KEY"],
        "gemini_flash" => &["MAPLEVAULT_GEMINI_API_KEY", "GEMINI_API_KEY"],
        _ => return None,
    };
    for name in vars {
        if let Ok(val) = std::env::var(name) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn os_lookup(scope: &Path, provider: &str) -> Option<(&'static str, String)> {
    let _ = scope;
    let output = Command::new("secret-tool")
        .args([
            "lookup",
            "service",
            SECRET_SERVICE_NAME,
            "provider",
            provider,
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let val = String::from_utf8(output.stdout).ok()?;
    let trimmed = val.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(("keyring", trimmed.to_string()))
    }
}

#[cfg(target_os = "linux")]
fn os_store(scope: &Path, provider: &str, api_key: &str) -> Option<&'static str> {
    let _ = scope;
    let label = format!("MapleVault {provider}");
    let Ok(mut child) = Command::new("secret-tool")
        .args([
            "store",
            "--label",
            &label,
            "service",
            SECRET_SERVICE_NAME,
            "provider",
            provider,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return None;
    };

    if let Some(mut stdin) = child.stdin.take() {
        if stdin.write_all(api_key.as_bytes()).is_err() {
            let _ = child.kill();
            return None;
        }
    } else {
        let _ = child.kill();
        return None;
    }

    if child.wait().map(|s| s.success()).unwrap_or(false) {
        Some("keyring")
    } else {
        None
    }
}

#[cfg(target_os = "linux")]
fn os_clear(scope: &Path, provider: &str) {
    let _ = scope;
    let _ = Command::new("secret-tool")
        .args([
            "clear",
            "service",
            SECRET_SERVICE_NAME,
            "provider",
            provider,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(windows)]
fn dpapi_path(scope: &Path, provider: &str) -> std::path::PathBuf {
    scope.join(format!(".ai_secrets_{provider}.dpapi"))
}

#[cfg(windows)]
fn os_lookup(scope: &Path, provider: &str) -> Option<(&'static str, String)> {
    let file = dpapi_path(scope, provider);
    let cipher_b64 = std::fs::read_to_string(&file).ok()?;
    let trimmed_b64 = cipher_b64.trim();
    if trimmed_b64.is_empty() {
        return None;
    }
    let script = "Add-Type -AssemblyName System.Security; \
        $b64 = [Console]::In.ReadToEnd().Trim(); \
        $enc = [Convert]::FromBase64String($b64); \
        $dec = [System.Security.Cryptography.ProtectedData]::Unprotect($enc, $null, [System.Security.Cryptography.DataProtectionScope]::CurrentUser); \
        [Console]::Out.Write([System.Text.Encoding]::UTF8.GetString($dec))";
    let mut child = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    if let Some(mut stdin) = child.stdin.take() {
        if stdin.write_all(trimmed_b64.as_bytes()).is_err() {
            let _ = child.kill();
            return None;
        }
    }
    let output = child.wait_with_output().ok()?;
    if !output.status.success() {
        return None;
    }
    let plain = String::from_utf8(output.stdout).ok()?;
    let trimmed = plain.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(("dpapi", trimmed.to_string()))
    }
}

#[cfg(windows)]
fn os_store(scope: &Path, provider: &str, api_key: &str) -> Option<&'static str> {
    let script = "Add-Type -AssemblyName System.Security; \
        $plain = [Console]::In.ReadToEnd(); \
        $bytes = [System.Text.Encoding]::UTF8.GetBytes($plain); \
        $enc = [System.Security.Cryptography.ProtectedData]::Protect($bytes, $null, [System.Security.Cryptography.DataProtectionScope]::CurrentUser); \
        [Console]::Out.Write([Convert]::ToBase64String($enc))";
    let mut child = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    if let Some(mut stdin) = child.stdin.take() {
        if stdin.write_all(api_key.as_bytes()).is_err() {
            let _ = child.kill();
            return None;
        }
    }
    let output = child.wait_with_output().ok()?;
    if !output.status.success() {
        return None;
    }
    let b64 = String::from_utf8(output.stdout).ok()?;
    let trimmed = b64.trim();
    if trimmed.is_empty() {
        return None;
    }
    if !scope.exists() {
        let _ = std::fs::create_dir_all(scope);
    }
    if std::fs::write(dpapi_path(scope, provider), trimmed).is_ok() {
        Some("dpapi")
    } else {
        None
    }
}

#[cfg(windows)]
fn os_clear(scope: &Path, provider: &str) {
    let _ = std::fs::remove_file(dpapi_path(scope, provider));
}

#[cfg(not(any(target_os = "linux", windows)))]
fn os_lookup(_scope: &Path, _provider: &str) -> Option<(&'static str, String)> {
    None
}

#[cfg(not(any(target_os = "linux", windows)))]
fn os_store(_scope: &Path, _provider: &str, _api_key: &str) -> Option<&'static str> {
    None
}

#[cfg(not(any(target_os = "linux", windows)))]
fn os_clear(_scope: &Path, _provider: &str) {}

/// Resolves an API key for `provider` scoped to `scope` (database directory).
/// Priority: scoped in-process memory -> OS secure storage (keyring / Windows DPAPI) -> env var.
/// Never persists raw secrets in SQLite, settings.json, or logs.
pub fn resolve_api_key(scope: &Path, provider: &str) -> (Option<String>, &'static str) {
    if !is_supported_secret_provider(provider) {
        return (None, "none");
    }

    let s_key = scope_key(scope);
    if let Ok(guard) = memory_store().lock() {
        if let Some(val) = guard.get(&(s_key.clone(), provider.to_string())) {
            return (Some(val.clone()), "memory");
        }
    }

    if !is_test_mode() {
        if let Some((source, val)) = os_lookup(scope, provider) {
            return (Some(val), source);
        }
    }

    if let Some(val) = lookup_env_key(provider) {
        return (Some(val), "env");
    }

    (None, "none")
}

/// Validates and stores an API key for `provider` without touching SQLite or settings.json.
/// Returns `"keyring"` (Linux), `"dpapi"` (Windows), or `"memory"` (fallback / test mode).
pub fn store_api_key(scope: &Path, provider: &str, api_key: &str) -> Result<&'static str, String> {
    if !is_supported_secret_provider(provider) {
        return Err(format!("Proveedor no soportado para API key: {provider}"));
    }
    let validated = validate_api_key(api_key)?;
    let s_key = scope_key(scope);
    {
        let mut guard = memory_store().lock().unwrap_or_else(|e| e.into_inner());
        guard.insert((s_key, provider.to_string()), validated.clone());
    }

    if !is_test_mode() {
        if let Some(backend) = os_store(scope, provider, &validated) {
            return Ok(backend);
        }
    }
    Ok("memory")
}

/// Removes a single provider API key for `scope`.
pub fn clear_api_key(scope: &Path, provider: &str) {
    let s_key = scope_key(scope);
    {
        let mut guard = memory_store().lock().unwrap_or_else(|e| e.into_inner());
        guard.remove(&(s_key, provider.to_string()));
    }
    if !is_test_mode() && is_supported_secret_provider(provider) {
        os_clear(scope, provider);
    }
}

/// Clears all provider API keys for `scope` (and best-effort OS secure store outside test mode).
pub fn clear_api_keys(scope: &Path) {
    let s_key = scope_key(scope);
    {
        let mut guard = memory_store().lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|(k, _), _| k != &s_key);
    }
    if !is_test_mode() {
        for provider in SUPPORTED_SECRET_PROVIDERS {
            os_clear(scope, provider);
        }
    }
}

/// Redacted per-provider key configuration status for `GET /settings/ai` (never exposes secrets).
pub fn provider_secret_status(scope: &Path) -> Value {
    let (h_key, h_src) = resolve_api_key(scope, "anthropic_haiku");
    let (g_key, g_src) = resolve_api_key(scope, "gemini_flash");
    json!({
        "anthropic_haiku": {
            "hasApiKey": h_key.is_some(),
            "source": h_src
        },
        "gemini_flash": {
            "hasApiKey": g_key.is_some(),
            "source": g_src
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn validates_and_rejects_malformed_keys() {
        assert!(validate_api_key("").is_err());
        assert!(validate_api_key("   ").is_err());
        assert!(validate_api_key("sk-abc\nnewline").is_err());
        assert!(validate_api_key("sk-abc\0null").is_err());
        assert!(validate_api_key(&"a".repeat(513)).is_err());
        assert_eq!(validate_api_key("  sk-valid-123  ").unwrap(), "sk-valid-123");
    }

    #[test]
    fn store_resolve_status_and_clear_are_scoped_per_directory() {
        std::env::set_var("MAPLEVAULT_DISABLE_OS_KEYRING", "1");
        let d1 = tempdir().unwrap();
        let d2 = tempdir().unwrap();

        let source = store_api_key(d1.path(), "anthropic_haiku", "sk-ant-scope1").unwrap();
        assert_eq!(source, "memory");

        let (k1, s1) = resolve_api_key(d1.path(), "anthropic_haiku");
        assert_eq!(k1.as_deref(), Some("sk-ant-scope1"));
        assert_eq!(s1, "memory");

        let status = provider_secret_status(d1.path());
        assert_eq!(status["anthropic_haiku"]["hasApiKey"], true);
        assert_eq!(status["anthropic_haiku"]["source"], "memory");
        assert!(!status.to_string().contains("sk-ant-scope1"));

        let (k2, s2) = resolve_api_key(d2.path(), "anthropic_haiku");
        assert!(k2.is_none() || s2 == "env");

        assert!(store_api_key(d1.path(), "unknown_provider", "sk-nope").is_err());
        let (ku, su) = resolve_api_key(d1.path(), "unknown_provider");
        assert!(ku.is_none());
        assert_eq!(su, "none");

        clear_api_keys(d1.path());
        let (k_after, s_after) = resolve_api_key(d1.path(), "anthropic_haiku");
        assert!(k_after.is_none() || s_after == "env");
    }
}
