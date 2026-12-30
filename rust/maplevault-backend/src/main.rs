use maplevault_backend::db::Database;
use maplevault_backend::{build_app, AppState};
use rand::RngCore;
use std::env;
use std::net::SocketAddr;
use std::path::PathBuf;

#[tokio::main]
async fn main() {
    let port: u16 = env::var("PORT")
        .ok()
        .and_then(|v| v.parse::<u16>().ok())
        .filter(|&p| p > 0)
        .unwrap_or(5000);
    let host = env::var("MAPLEVAULT_HOST").unwrap_or_else(|_| "127.0.0.1".to_string());
    let instance_id = env::var("MAPLEVAULT_INSTANCE_ID").unwrap_or_default();
    let api_token = env::var("MAPLEVAULT_API_TOKEN").unwrap_or_default();
    let db_path = env::var("DATABASE_PATH")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("data/database.sqlite"));

    let proxy_secret = if !api_token.trim().is_empty() {
        api_token.clone()
    } else {
        let mut bytes = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut bytes);
        hex::encode(bytes)
    };

    let db = match Database::open(&db_path) {
        Ok(db) => db,
        Err(err) => {
            eprintln!("Error abriendo SQLite en {}: {err}", db_path.display());
            std::process::exit(1);
        }
    };

    if let Err(err) = db.init_schema().await {
        eprintln!("Error inicializando esquema SQLite: {err}");
        std::process::exit(1);
    }

    maplevault_backend::backup::ensure_startup_backup(&db).await;
    maplevault_backend::backup::spawn_periodic_backups(db.clone());

    let state = AppState::new(db, instance_id, api_token, proxy_secret);
    state.translation_runtime.maybe_autostart_background(
        state.db.db_dir.clone(),
        state.no_redirect_http_client.clone(),
    );
    let translation_runtime = state.translation_runtime.clone();
    let app = build_app(state);

    let addr: SocketAddr = format!("{host}:{port}")
        .parse()
        .unwrap_or_else(|_| SocketAddr::from(([127, 0, 0, 1], port)));

    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(err) => {
            eprintln!("Error enlazando {addr}: {err}");
            std::process::exit(1);
        }
    };

    println!("Servidor de MapleVault (Rust POC) corriendo en http://{addr}");
    let serve_result = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await;
    translation_runtime.shutdown().await;
    if let Err(err) = serve_result {
        eprintln!("Error en servidor HTTP: {err}");
        std::process::exit(1);
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut sig) => {
                sig.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}
