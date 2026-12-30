use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use url::Url;

pub const MAX_SESSION_LOG: usize = 500;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum BlockEventType {
    BlockedPopup,
    BlockedRedirect,
    BlockedAdRequest,
    BlockedTracker,
    BlockedIframe,
    BlockedScript,
    BlockedOverlay,
    BlockedNavigation,
    BlockedTab,
    BlockedGhostery,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BlockEvent {
    pub timestamp: String,
    #[serde(rename = "type")]
    pub event_type: BlockEventType,
    pub url: String,
    pub source_domain: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_type: Option<String>,
    pub action: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AdblockStats {
    pub enabled: bool,
    pub blocked_count: u64,
    pub blacklist_domains: usize,
    pub whitelist_domains: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AdblockToggleResponse {
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AdblockResetResponse {
    pub success: bool,
}

struct Inner {
    enabled: bool,
    blocked_count: u64,
    session_log: Vec<BlockEvent>,
    log_dir: Option<PathBuf>,
}

/// Thread-safe AdBlock session logger and toggle state matching `adblockLogger.ts`.
#[derive(Clone)]
pub struct AdblockSessionState {
    inner: Arc<Mutex<Inner>>,
}

impl Default for AdblockSessionState {
    fn default() -> Self {
        Self::new(None)
    }
}

fn extract_domain(url: &str) -> String {
    Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_else(|| "unknown".to_string())
}

impl AdblockSessionState {
    pub fn new(log_dir: Option<PathBuf>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                enabled: true,
                blocked_count: 0,
                session_log: Vec::new(),
                log_dir,
            })),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .enabled
    }

    pub fn toggle(&self, enabled: bool) -> AdblockToggleResponse {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.enabled = enabled;
        AdblockToggleResponse { enabled }
    }

    pub fn record_block(
        &self,
        event_type: BlockEventType,
        url: &str,
        resource_type: Option<&str>,
        source_domain: Option<&str>,
    ) {
        let now = Utc::now();
        let timestamp = now.format("%Y-%m-%d %H:%M:%S").to_string();
        let day = now.format("%Y-%m-%d").to_string();
        let domain = source_domain
            .map(str::to_string)
            .unwrap_or_else(|| extract_domain(url));
        let url_trunc: String = url.chars().take(200).collect();
        let url_file: String = url.chars().take(150).collect();

        let event = BlockEvent {
            timestamp: timestamp.clone(),
            event_type,
            url: url_trunc,
            source_domain: domain.clone(),
            resource_type: resource_type.map(str::to_string),
            action: "DENIED".to_string(),
        };

        let log_dir_opt = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.blocked_count += 1;
            inner.session_log.push(event);
            if inner.session_log.len() > MAX_SESSION_LOG {
                let excess = inner.session_log.len() - MAX_SESSION_LOG;
                inner.session_log.drain(0..excess);
            }
            inner.log_dir.clone()
        };

        if let Some(dir) = log_dir_opt {
            if fs::create_dir_all(&dir).is_ok() {
                let file_path = dir.join(format!("adblock-{day}.log"));
                if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(file_path) {
                    let rt_suffix = resource_type
                        .map(|r| format!(" type={r}"))
                        .unwrap_or_default();
                    let type_str = serde_json::to_value(event_type)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_string))
                        .unwrap_or_else(|| "BLOCKED_AD_REQUEST".to_string());
                    let _ = writeln!(
                        file,
                        "[{timestamp}] {type_str} source={domain} target={url_file}{rt_suffix}"
                    );
                }
            }
        }
    }

    pub fn get_stats(&self, blacklist_domains: usize, whitelist_domains: usize) -> AdblockStats {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        AdblockStats {
            enabled: inner.enabled,
            blocked_count: inner.blocked_count,
            blacklist_domains,
            whitelist_domains,
        }
    }

    pub fn get_log(&self) -> Vec<BlockEvent> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .session_log
            .clone()
    }

    pub fn reset_stats(&self) -> AdblockResetResponse {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.blocked_count = 0;
        inner.session_log.clear();
        AdblockResetResponse { success: true }
    }
}
