pub mod backup;
pub mod chatbot;
pub mod db;
pub mod episodes;
pub mod manga;
pub mod manga_offline;
pub mod manga_proxy;
pub mod recommender;
pub mod routes;
pub mod scraping;
pub mod security;
pub mod settings;
pub mod translation;
pub mod translation_runtime;
pub mod validators;

use axum::{extract::DefaultBodyLimit, middleware, Router};
use reqwest::{redirect::Policy, Client};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::chatbot::sync_job::SyncJobManager;
use crate::chatbot::ActionConfirmationStore;
use crate::db::Database;
use crate::episodes::external_providers::ExternalEpisodeState;
use crate::manga::MangaProviderState;
use crate::scraping::jobs::ScrapingJobTracker;
use crate::security::{
    cors_middleware, rate_limit_middleware, security_headers_middleware, session_auth_middleware,
    RateLimiter, SecurityState,
};

#[derive(Clone)]
pub struct CachedEntry {
    pub expires_at: Instant,
    pub value: serde_json::Value,
}

#[derive(Clone)]
pub struct AppState {
    pub db: Database,
    pub instance_id: String,
    pub api_token: String,
    pub proxy_secret: String,
    pub started_at: Instant,
    pub cache: Arc<Mutex<HashMap<String, CachedEntry>>>,
    pub http_client: Client,
    pub no_redirect_http_client: Client,
    pub confirmations: ActionConfirmationStore,
    pub chatbot_sync: SyncJobManager,
    pub scraping_jobs: ScrapingJobTracker,
    pub manga_providers: MangaProviderState,
    pub external_episodes: ExternalEpisodeState,
    pub translation_runtime: crate::translation_runtime::TranslationRuntimeManager,
}

impl AppState {
    pub fn new(db: Database, instance_id: String, api_token: String, proxy_secret: String) -> Self {
        let http_client = Client::builder()
            .timeout(Duration::from_secs(15))
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36")
            .build()
            .expect("reqwest rustls client should initialize");

        let no_redirect_http_client = Client::builder()
            .connect_timeout(Duration::from_millis(500))
            .timeout(Duration::from_secs(3))
            .redirect(Policy::none())
            .build()
            .expect("no-redirect rustls client should initialize");

        Self {
            db,
            instance_id,
            api_token,
            proxy_secret,
            started_at: Instant::now(),
            cache: Arc::new(Mutex::new(HashMap::new())),
            http_client,
            no_redirect_http_client,
            confirmations: ActionConfirmationStore::new(),
            chatbot_sync: SyncJobManager::new(),
            scraping_jobs: ScrapingJobTracker::new(),
            manga_providers: MangaProviderState::default(),
            external_episodes: ExternalEpisodeState::default(),
            translation_runtime: crate::translation_runtime::TranslationRuntimeManager::new(),
        }
    }

    pub fn get_cached(&self, key: &str) -> Option<serde_json::Value> {
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = cache.get(key) {
            if entry.expires_at > Instant::now() {
                return Some(entry.value.clone());
            }
            cache.remove(key);
        }
        None
    }

    pub fn set_cached(&self, key: &str, value: serde_json::Value, ttl: Duration) {
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.insert(
            key.to_string(),
            CachedEntry {
                expires_at: Instant::now() + ttl,
                value,
            },
        );
    }

    pub fn invalidate_caches(&self) {
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.clear();
    }
}

pub fn build_app(state: AppState) -> Router {
    let sec_state = SecurityState {
        api_token: state.api_token.clone(),
        rate_limiter: RateLimiter::new(),
    };

    routes::build_router(state)
        .layer(DefaultBodyLimit::max(2 * 1024 * 1024))
        .layer(middleware::from_fn_with_state(
            sec_state.clone(),
            rate_limit_middleware,
        ))
        .layer(middleware::from_fn_with_state(
            sec_state.clone(),
            session_auth_middleware,
        ))
        .layer(middleware::from_fn(security_headers_middleware))
        .layer(middleware::from_fn_with_state(sec_state, cors_middleware))
}
