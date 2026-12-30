use maplevault_backend::backup::{ensure_startup_backup, spawn_periodic_backups};
use maplevault_backend::db::Database;
use maplevault_backend::{build_app, AppState};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum CloseBehavior {
    #[default]
    Ask,
    Minimize,
    Quit,
}

impl CloseBehavior {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "ask" => Some(Self::Ask),
            "minimize" => Some(Self::Minimize),
            "quit" => Some(Self::Quit),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Minimize => "minimize",
            Self::Quit => "quit",
        }
    }
}

#[derive(Clone, Default)]
pub struct CloseBehaviorState {
    inner: Arc<Mutex<CloseBehavior>>,
}

impl CloseBehaviorState {
    pub fn new(initial: CloseBehavior) -> Self {
        Self {
            inner: Arc::new(Mutex::new(initial)),
        }
    }

    pub fn get(&self) -> CloseBehavior {
        *self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set(&self, value: &str) -> CloseBehavior {
        if let Some(parsed) = CloseBehavior::parse(value) {
            *self.inner.lock().unwrap_or_else(|e| e.into_inner()) = parsed;
            parsed
        } else {
            self.get()
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StartupSettings {
    pub supported: bool,
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DesktopApiConfig {
    pub base_url: String,
    pub token: String,
    #[serde(skip_serializing)]
    pub instance_id: String,
    #[serde(skip_serializing)]
    pub port: u16,
}

pub struct EmbeddedBackendHandle {
    pub config: DesktopApiConfig,
    pub db_path: PathBuf,
    translation_runtime: maplevault_backend::translation_runtime::TranslationRuntimeManager,
    shutdown_tx: Option<oneshot::Sender<()>>,
    server_task: Option<JoinHandle<()>>,
}

impl EmbeddedBackendHandle {
    pub async fn shutdown(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(task) = self.server_task.take() {
            let _ = task.await;
        }
        self.translation_runtime.shutdown().await;
    }
}

fn random_hex(bytes_len: usize) -> String {
    let mut buf = vec![0u8; bytes_len];
    rand::thread_rng().fill_bytes(&mut buf);
    hex::encode(buf)
}

/// Starts the full 85-route Axum backend in-process on `127.0.0.1:<port_or_0>` with a random
/// session token and instance ID, running schema init + startup backup + periodic 24h backups.
pub async fn start_embedded_backend(
    db_path: PathBuf,
    port: Option<u16>,
) -> Result<EmbeddedBackendHandle, String> {
    let db = Database::open(&db_path).map_err(|e| format!("Error abriendo SQLite: {e}"))?;
    db.init_schema()
        .await
        .map_err(|e| format!("Error inicializando esquema SQLite: {e}"))?;

    ensure_startup_backup(&db).await;
    spawn_periodic_backups(db.clone());

    let token = random_hex(32);
    let instance_id = random_hex(16);
    let proxy_secret = token.clone();
    let bind_port = port.unwrap_or(0);

    let listener = TcpListener::bind(("127.0.0.1", bind_port))
        .await
        .map_err(|e| format!("Error enlazando loopback:{bind_port}: {e}"))?;
    let actual_port = listener
        .local_addr()
        .map_err(|e| e.to_string())?
        .port();

    let state = AppState::new(db, instance_id.clone(), token.clone(), proxy_secret);
    state.translation_runtime.maybe_autostart_background(
        state.db.db_dir.clone(),
        state.no_redirect_http_client.clone(),
    );
    let translation_runtime = state.translation_runtime.clone();
    let app = build_app(state);

    let (tx, rx) = oneshot::channel::<()>();
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = rx.await;
            })
            .await;
    });

    Ok(EmbeddedBackendHandle {
        config: DesktopApiConfig {
            base_url: format!("http://127.0.0.1:{actual_port}"),
            token,
            instance_id,
            port: actual_port,
        },
        db_path,
        translation_runtime,
        shutdown_tx: Some(tx),
        server_task: Some(server_task),
    })
}
