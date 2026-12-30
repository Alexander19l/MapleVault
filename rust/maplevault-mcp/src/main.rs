use maplevault_desktop_core::config::start_embedded_backend;
use maplevault_mcp::{handle_jsonrpc_message, MapleVaultClient};
use serde_json::{json, Value};
use std::env;
use std::path::PathBuf;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

struct CliArgs {
    url: String,
    token: Option<String>,
    embedded_db: Option<PathBuf>,
    show_help: bool,
}

fn parse_args() -> Result<CliArgs, String> {
    let mut url = env::var("MAPLEVAULT_URL").unwrap_or_else(|_| "http://127.0.0.1:5000".to_string());
    let mut token = env::var("MAPLEVAULT_API_TOKEN").ok().filter(|s| !s.trim().is_empty());
    let mut embedded_db = env::var("MAPLEVAULT_EMBEDDED_DB")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from);
    let mut show_help = false;

    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => show_help = true,
            "--url" => {
                url = args
                    .next()
                    .ok_or_else(|| "Falta valor para --url".to_string())?;
            }
            "--token" => {
                token = Some(
                    args.next()
                        .ok_or_else(|| "Falta valor para --token".to_string())?,
                );
            }
            "--embedded-db" => {
                let p = args
                    .next()
                    .ok_or_else(|| "Falta valor para --embedded-db".to_string())?;
                embedded_db = Some(PathBuf::from(p));
            }
            other => return Err(format!("Argumento no reconocido: {other}")),
        }
    }

    Ok(CliArgs {
        url,
        token,
        embedded_db,
        show_help,
    })
}

#[tokio::main]
async fn main() {
    let args = match parse_args() {
        Ok(a) => a,
        Err(err) => {
            eprintln!("maplevault-mcp error: {err}");
            std::process::exit(2);
        }
    };

    if args.show_help {
        eprintln!(
            "Usage: maplevault-mcp [--url <http://127.0.0.1:5000>] [--token <token>] [--embedded-db <path>]\n\
             Env: MAPLEVAULT_URL, MAPLEVAULT_API_TOKEN, MAPLEVAULT_EMBEDDED_DB"
        );
        return;
    }

    let (client, embedded_handle) = if let Some(db_path) = args.embedded_db {
        let handle = match start_embedded_backend(db_path, None).await {
            Ok(h) => h,
            Err(err) => {
                eprintln!("maplevault-mcp embedded startup error: {err}");
                std::process::exit(1);
            }
        };
        eprintln!(
            "[maplevault-mcp] embedded backend started on {}",
            handle.config.base_url
        );
        let c = match MapleVaultClient::new(
            &handle.config.base_url,
            Some(handle.config.token.clone()),
        ) {
            Ok(c) => c,
            Err(err) => {
                eprintln!("maplevault-mcp client error: {err}");
                handle.shutdown().await;
                std::process::exit(1);
            }
        };
        (c, Some(handle))
    } else {
        let c = match MapleVaultClient::new(&args.url, args.token) {
            Ok(c) => c,
            Err(err) => {
                eprintln!("maplevault-mcp config error: {err}");
                std::process::exit(2);
            }
        };
        eprintln!("[maplevault-mcp] attached to {}", c.base_url());
        (c, None)
    };

    let stdin = BufReader::new(tokio::io::stdin());
    let mut lines = stdin.lines();
    let mut stdout = tokio::io::stdout();

    while let Ok(Some(line)) = lines.next_line().await {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parsed: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(err) => {
                let err_resp = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {err}") }
                });
                let out = format!("{}\n", err_resp);
                let _ = stdout.write_all(out.as_bytes()).await;
                let _ = stdout.flush().await;
                continue;
            }
        };

        if let Some(resp) = handle_jsonrpc_message(&client, &parsed).await {
            let out = format!("{}\n", resp);
            if stdout.write_all(out.as_bytes()).await.is_err() {
                break;
            }
            if stdout.flush().await.is_err() {
                break;
            }
        }
    }

    if let Some(handle) = embedded_handle {
        handle.shutdown().await;
    }
}
