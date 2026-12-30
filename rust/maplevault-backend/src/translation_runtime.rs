use chrono::Utc;
use reqwest::Client;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::env;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::Mutex;
use url::Url;

use crate::translation::{
    get_effective_translation_settings, get_libretranslate_api_base_url,
    reset_libretranslate_backoff,
};

const MAX_RUNTIME_LOG_CHARS: usize = 6000;
const MAX_INSTALL_OUTPUT_CHARS: usize = 8000;
const INSTALL_HINT: &str = "LibreTranslate no esta instalado, no esta disponible o no tiene el modelo hacia espanol. Puedes instalar el componente opcional y el modelo translate-en_es desde Ajustes > Traduccion de metadata.";

#[derive(Debug, Clone)]
pub struct RuntimePaths {
    pub runtime_dir: PathBuf,
    pub venv_dir: PathBuf,
    pub packages_dir: PathBuf,
    pub xdg_data_dir: PathBuf,
    pub xdg_cache_dir: PathBuf,
    pub venv_python: PathBuf,
    pub venv_libretranslate: PathBuf,
}

impl RuntimePaths {
    pub fn from_db_dir(db_dir: &Path) -> Self {
        let runtime_dir = db_dir.join("libretranslate");
        let venv_dir = runtime_dir.join(".venv");
        let packages_dir = runtime_dir.join("packages");
        let xdg_data_dir = runtime_dir.join("xdg_data");
        let xdg_cache_dir = runtime_dir.join("xdg_cache");

        #[cfg(windows)]
        let (venv_python, venv_libretranslate) = (
            venv_dir.join("Scripts").join("python.exe"),
            venv_dir.join("Scripts").join("libretranslate.exe"),
        );

        #[cfg(not(windows))]
        let (venv_python, venv_libretranslate) = (
            venv_dir.join("bin").join("python"),
            venv_dir.join("bin").join("libretranslate"),
        );

        Self {
            runtime_dir,
            venv_dir,
            packages_dir,
            xdg_data_dir,
            xdg_cache_dir,
            venv_python,
            venv_libretranslate,
        }
    }

    pub fn ensure_dirs(&self) -> Result<(), String> {
        for dir in [
            &self.runtime_dir,
            &self.packages_dir,
            &self.xdg_data_dir,
            &self.xdg_cache_dir,
        ] {
            std::fs::create_dir_all(dir)
                .map_err(|e| format!("No se pudo crear {}: {e}", dir.display()))?;
        }
        Ok(())
    }

    pub fn apply_env(&self, cmd: &mut Command) {
        cmd.env("ARGOS_PACKAGES_DIR", &self.packages_dir)
            .env("XDG_DATA_HOME", &self.xdg_data_dir)
            .env("XDG_CACHE_HOME", &self.xdg_cache_dir)
            .env("LT_LOAD_ONLY", "en,es")
            .env("LT_DISABLE_FILES_TRANSLATION", "true")
            .env("PYTHONUNBUFFERED", "1")
            .env("UV_PYTHON_DOWNLOADS", "automatic");
    }
}

#[derive(Debug, Clone)]
struct ProbeOutcome {
    healthy: bool,
    error: Option<String>,
}

#[derive(Debug, Default)]
struct ProcessState {
    child: Option<Child>,
    managed_port: Option<u16>,
    active_command: Option<String>,
    starting: bool,
    autostart_failed: bool,
    last_error: Option<String>,
    attempts: Vec<String>,
    logs: String,
}

#[derive(Debug, Clone)]
struct TranslationInstallState {
    state: String,
    message: Option<String>,
    output: String,
    started_at: Option<String>,
    finished_at: Option<String>,
}

impl Default for TranslationInstallState {
    fn default() -> Self {
        Self {
            state: "idle".to_string(),
            message: None,
            output: String::new(),
            started_at: None,
            finished_at: None,
        }
    }
}

impl TranslationInstallState {
    fn to_json(&self) -> Value {
        let mut obj = serde_json::Map::new();
        obj.insert("state".to_string(), Value::String(self.state.clone()));
        if let Some(ref msg) = self.message {
            obj.insert("message".to_string(), Value::String(msg.clone()));
        }
        if !self.output.is_empty() {
            obj.insert("output".to_string(), Value::String(self.output.clone()));
        }
        if let Some(ref ts) = self.started_at {
            obj.insert("startedAt".to_string(), Value::String(ts.clone()));
        }
        if let Some(ref ts) = self.finished_at {
            obj.insert("finishedAt".to_string(), Value::String(ts.clone()));
        }
        Value::Object(obj)
    }
}

#[derive(Default)]
struct RuntimeInner {
    process: Mutex<ProcessState>,
    install: Mutex<TranslationInstallState>,
}

#[derive(Clone, Default)]
pub struct TranslationRuntimeManager {
    inner: Arc<RuntimeInner>,
}

pub fn append_bounded_output(buf: &mut String, chunk: &str, max_chars: usize) {
    if chunk.is_empty() || max_chars == 0 {
        return;
    }
    buf.push_str(chunk);
    let char_count = buf.chars().count();
    if char_count > max_chars {
        let drop_chars = char_count - max_chars;
        if let Some((byte_idx, _)) = buf.char_indices().nth(drop_chars) {
            buf.drain(..byte_idx);
        }
    }
}

fn push_line_bounded(buf: &mut String, line: &str, max_chars: usize) {
    if !buf.is_empty() && !buf.ends_with('\n') {
        append_bounded_output(buf, "\n", max_chars);
    }
    append_bounded_output(buf, line, max_chars);
    if !line.ends_with('\n') {
        append_bounded_output(buf, "\n", max_chars);
    }
}

fn tail_lines(text: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.is_empty() {
        return String::new();
    }
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join(" | ")
}

pub fn parse_loopback_port(url: &str) -> Option<u16> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Some(5001);
    }
    let parsed = Url::parse(trimmed).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    if host != "localhost" && host != "127.0.0.1" {
        return None;
    }
    match parsed.port() {
        Some(p) if p > 0 => Some(p),
        Some(_) => None,
        None => Some(match parsed.scheme() {
            "https" => 443,
            _ => 80,
        }),
    }
}

fn find_executable_in_path(name: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
        #[cfg(windows)]
        {
            if !name.to_ascii_lowercase().ends_with(".exe") {
                let exe = dir.join(format!("{name}.exe"));
                if exe.is_file() {
                    return Some(exe);
                }
            }
        }
    }
    None
}

pub fn find_libretranslate_candidates(db_dir: &Path) -> Vec<String> {
    let mut candidates = Vec::new();
    let mut seen = HashSet::new();

    let mut push_unique = |val: String| {
        let trimmed = val.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
            candidates.push(trimmed.to_string());
        }
    };

    if let Ok(custom) = env::var("LIBRETRANSLATE_AUTOSTART_COMMAND") {
        if !custom.trim().is_empty() {
            push_unique(custom);
        }
    }

    let paths = RuntimePaths::from_db_dir(db_dir);
    if paths.venv_libretranslate.is_file() {
        push_unique(paths.venv_libretranslate.to_string_lossy().to_string());
    }

    if let Some(found) = find_executable_in_path("libretranslate") {
        push_unique(found.to_string_lossy().to_string());
    }

    candidates
}

async fn probe_libretranslate(url: &str, client: &Client) -> ProbeOutcome {
    let base = get_libretranslate_api_base_url(url);
    let probe_url = format!("{base}/languages");
    let res = match client
        .get(&probe_url)
        .timeout(Duration::from_millis(700))
        .send()
        .await
    {
        Ok(r) => r,
        Err(err) => {
            return ProbeOutcome {
                healthy: false,
                error: Some(err.to_string()),
            };
        }
    };

    if !res.status().is_success() {
        return ProbeOutcome {
            healthy: false,
            error: Some(format!(
                "LibreTranslate respondio con estado {}",
                res.status().as_u16()
            )),
        };
    }

    let data: Value = res.json().await.unwrap_or(Value::Null);
    let languages = if let Some(arr) = data.as_array() {
        arr.clone()
    } else if let Some(arr) = data.get("languages").and_then(Value::as_array) {
        arr.clone()
    } else {
        Vec::new()
    };

    let supports_es = languages.iter().any(|lang| {
        lang.get("targets")
            .and_then(Value::as_array)
            .map(|targets| targets.iter().any(|t| t.as_str() == Some("es")))
            .unwrap_or(false)
    });

    if !supports_es {
        return ProbeOutcome {
            healthy: false,
            error: Some(
                "LibreTranslate esta activo, pero no tiene instalado un modelo hacia \"es\""
                    .to_string(),
            ),
        };
    }

    reset_libretranslate_backoff();
    ProbeOutcome {
        healthy: true,
        error: None,
    }
}

fn spawn_stream_drain<R>(inner: Arc<RuntimeInner>, reader: R)
where
    R: AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut lines = BufReader::new(reader).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let mut proc = inner.process.lock().await;
            push_line_bounded(&mut proc.logs, &line, MAX_RUNTIME_LOG_CHARS);
        }
    });
}

async fn check_child_alive(proc: &mut ProcessState) -> Option<String> {
    let child = proc.child.as_mut()?;
    match child.try_wait() {
        Ok(Some(status)) => {
            proc.child = None;
            proc.managed_port = None;
            let tail = tail_lines(&proc.logs, 4);
            let msg = if tail.is_empty() {
                format!("LibreTranslate termino inesperadamente ({status}).")
            } else {
                format!("LibreTranslate termino inesperadamente ({status}): {tail}")
            };
            proc.last_error = Some(msg.clone());
            Some(msg)
        }
        Ok(None) => None,
        Err(err) => {
            proc.child = None;
            proc.managed_port = None;
            let msg = format!("No se pudo consultar el proceso de LibreTranslate: {err}");
            proc.last_error = Some(msg.clone());
            Some(msg)
        }
    }
}

impl TranslationRuntimeManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn reset_failure_flag(&self) {
        let mut proc = self.inner.process.lock().await;
        proc.autostart_failed = false;
        proc.last_error = None;
    }

    pub fn maybe_autostart_background(&self, db_dir: PathBuf, client: Client) {
        let settings = get_effective_translation_settings(&db_dir);
        if !settings.enabled || !settings.auto_start {
            return;
        }
        if parse_loopback_port(&settings.url).is_none() {
            return;
        }
        if find_libretranslate_candidates(&db_dir).is_empty() {
            return;
        }
        let mgr = self.clone();
        tokio::spawn(async move {
            let _ = mgr
                .ensure_running_and_wait(&db_dir, &client, Duration::from_secs(45))
                .await;
        });
    }

    pub async fn ensure_running_and_wait(
        &self,
        db_dir: &Path,
        client: &Client,
        wait_timeout: Duration,
    ) -> Result<Value, String> {
        let settings = get_effective_translation_settings(db_dir);
        let url = settings.url.trim_end_matches('/').to_string();

        if !settings.enabled {
            return Ok(json!({ "state": "disabled", "url": url }));
        }

        let probe = probe_libretranslate(&url, client).await;
        if probe.healthy {
            let mut proc = self.inner.process.lock().await;
            let _ = check_child_alive(&mut proc).await;
            let port = parse_loopback_port(&url);
            let is_managed = proc.child.is_some() && proc.managed_port == port;
            proc.autostart_failed = false;
            proc.last_error = None;
            return Ok(json!({
                "state": if is_managed { "running" } else { "already_running" },
                "url": url,
                "command": proc.active_command
            }));
        }

        let Some(port) = parse_loopback_port(&url) else {
            let msg = format!(
                "El inicio automatico solo aplica a URLs locales (localhost / 127.0.0.1): {url}"
            );
            return Err(msg);
        };

        let candidates = find_libretranslate_candidates(db_dir);
        if candidates.is_empty() {
            let mut proc = self.inner.process.lock().await;
            proc.autostart_failed = true;
            proc.last_error = probe.error.clone();
            return Err(probe.error.unwrap_or_else(|| {
                "No se encontro el ejecutable de LibreTranslate.".to_string()
            }));
        }

        let mut already_starting = false;
        let mut already_running_child = false;
        {
            let mut proc = self.inner.process.lock().await;
            let _ = check_child_alive(&mut proc).await;
            if proc.starting {
                already_starting = true;
            } else if proc.child.is_some() && proc.managed_port == Some(port) {
                already_running_child = true;
            } else {
                // Stop stale child if bound to another port
                if let Some(mut old) = proc.child.take() {
                    let _ = old.start_kill();
                    let _ = tokio::time::timeout(Duration::from_secs(2), old.wait()).await;
                    proc.managed_port = None;
                }
                proc.starting = true;
                proc.autostart_failed = false;
                proc.attempts.clear();
                proc.logs.clear();
            }
        }

        if already_starting || already_running_child {
            let deadline = Instant::now() + wait_timeout;
            while Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(750)).await;
                let p = probe_libretranslate(&url, client).await;
                if p.healthy {
                    let mut proc = self.inner.process.lock().await;
                    let is_managed = proc.child.is_some() && proc.managed_port == Some(port);
                    proc.autostart_failed = false;
                    proc.last_error = None;
                    return Ok(json!({
                        "state": if is_managed { "running" } else { "already_running" },
                        "url": url,
                        "command": proc.active_command
                    }));
                }
                let mut proc = self.inner.process.lock().await;
                if !proc.starting && proc.child.is_none() {
                    return Err(proc.last_error.clone().unwrap_or_else(|| {
                        "LibreTranslate no pudo iniciarse.".to_string()
                    }));
                }
                if let Some(exit_err) = check_child_alive(&mut proc).await {
                    return Err(exit_err);
                }
            }
            return Err("Tiempo de espera agotado esperando a LibreTranslate.".to_string());
        }

        let paths = RuntimePaths::from_db_dir(db_dir);
        if let Err(e) = paths.ensure_dirs() {
            let mut proc = self.inner.process.lock().await;
            proc.starting = false;
            proc.autostart_failed = true;
            proc.last_error = Some(e.clone());
            return Err(e);
        }

        let mut last_err = String::from("No se pudo iniciar LibreTranslate.");
        let mut spawned_ok = false;

        for candidate in &candidates {
            {
                let mut proc = self.inner.process.lock().await;
                proc.attempts.push(candidate.clone());
            }

            let mut cmd = Command::new(candidate);
            cmd.args([
                "--host",
                "127.0.0.1",
                "--port",
                &port.to_string(),
                "--load-only",
                "en,es",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
            paths.apply_env(&mut cmd);

            match cmd.spawn() {
                Ok(mut child) => {
                    if let Some(stdout) = child.stdout.take() {
                        spawn_stream_drain(self.inner.clone(), stdout);
                    }
                    if let Some(stderr) = child.stderr.take() {
                        spawn_stream_drain(self.inner.clone(), stderr);
                    }
                    {
                        let mut proc = self.inner.process.lock().await;
                        proc.child = Some(child);
                        proc.managed_port = Some(port);
                        proc.active_command = Some(candidate.clone());
                        proc.last_error = None;
                    }
                    spawned_ok = true;
                    break;
                }
                Err(err) => {
                    last_err = format!("Fallo ejecutando {candidate}: {err}");
                }
            }
        }

        if !spawned_ok {
            let mut proc = self.inner.process.lock().await;
            proc.starting = false;
            proc.autostart_failed = true;
            proc.last_error = Some(last_err.clone());
            return Err(last_err);
        }

        let deadline = Instant::now() + wait_timeout;
        let result = loop {
            if Instant::now() >= deadline {
                let tail = {
                    let proc = self.inner.process.lock().await;
                    tail_lines(&proc.logs, 4)
                };
                let msg = if tail.is_empty() {
                    format!(
                        "LibreTranslate no respondio en {url} dentro de {}s.",
                        wait_timeout.as_secs()
                    )
                } else {
                    format!(
                        "LibreTranslate no respondio en {url} dentro de {}s: {tail}",
                        wait_timeout.as_secs()
                    )
                };
                break Err(msg);
            }

            {
                let mut proc = self.inner.process.lock().await;
                if let Some(exit_err) = check_child_alive(&mut proc).await {
                    break Err(exit_err);
                }
            }

            let probe = probe_libretranslate(&url, client).await;
            if probe.healthy {
                let cmd_used = {
                    let mut proc = self.inner.process.lock().await;
                    proc.autostart_failed = false;
                    proc.last_error = None;
                    proc.active_command.clone()
                };
                break Ok(json!({
                    "state": "running",
                    "url": url,
                    "command": cmd_used
                }));
            }

            tokio::time::sleep(Duration::from_millis(750)).await;
        };

        let mut proc = self.inner.process.lock().await;
        proc.starting = false;
        if let Err(ref err) = result {
            proc.autostart_failed = true;
            proc.last_error = Some(err.clone());
        }
        result
    }

    pub async fn get_status(&self, db_dir: &Path, client: &Client) -> Value {
        let settings = get_effective_translation_settings(db_dir);
        let url = settings.url.trim_end_matches('/').to_string();

        if !settings.enabled {
            return json!({
                "state": "disabled",
                "url": url
            });
        }

        let probe = probe_libretranslate(&url, client).await;
        if probe.healthy {
            let mut proc = self.inner.process.lock().await;
            let _ = check_child_alive(&mut proc).await;
            let port = parse_loopback_port(&url);
            let is_managed = proc.child.is_some() && proc.managed_port == port;
            proc.autostart_failed = false;
            proc.last_error = None;
            let mut obj = json!({
                "state": if is_managed { "running" } else { "already_running" },
                "url": url
            });
            if let Some(ref cmd) = proc.active_command {
                obj["command"] = Value::String(cmd.clone());
            }
            return obj;
        }

        let candidates = find_libretranslate_candidates(db_dir);
        let should_autostart;
        let snapshot_starting;
        let snapshot_command;
        let snapshot_attempts;
        let snapshot_last_error;

        {
            let mut proc = self.inner.process.lock().await;
            let _ = check_child_alive(&mut proc).await;
            snapshot_starting = proc.starting;
            should_autostart = settings.auto_start
                && parse_loopback_port(&url).is_some()
                && !candidates.is_empty()
                && !proc.starting
                && !proc.autostart_failed
                && proc.child.is_none();
            snapshot_command = proc
                .active_command
                .clone()
                .or_else(|| candidates.first().cloned());
            snapshot_attempts = proc.attempts.clone();
            snapshot_last_error = proc.last_error.clone();
        }

        if snapshot_starting || should_autostart {
            if should_autostart {
                self.maybe_autostart_background(db_dir.to_path_buf(), client.clone());
            }
            let mut obj = json!({
                "state": "starting",
                "url": url,
                "attempts": snapshot_attempts
            });
            if let Some(cmd) = snapshot_command {
                obj["command"] = Value::String(cmd);
            }
            return obj;
        }

        let mut obj = json!({
            "state": "unavailable",
            "url": url,
            "lastError": snapshot_last_error.or(probe.error),
            "installHint": INSTALL_HINT
        });
        if !snapshot_attempts.is_empty() {
            obj["attempts"] = json!(snapshot_attempts);
        }
        if let Some(cmd) = snapshot_command {
            obj["command"] = Value::String(cmd);
        }
        obj
    }

    pub async fn stop(&self) {
        let mut child_opt = {
            let mut proc = self.inner.process.lock().await;
            proc.starting = false;
            proc.managed_port = None;
            proc.child.take()
        };
        if let Some(mut child) = child_opt.take() {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(3), child.wait()).await;
        }
    }

    pub async fn shutdown(&self) {
        self.stop().await;
    }

    pub async fn install_status(&self) -> Value {
        let install = self.inner.install.lock().await;
        install.to_json()
    }

    pub async fn start_install(&self, db_dir: PathBuf, client: Client) -> Value {
        {
            let mut install = self.inner.install.lock().await;
            if install.state == "installing" || install.state == "verifying" {
                return install.to_json();
            }
            *install = TranslationInstallState {
                state: "installing".to_string(),
                message: Some("Preparando entorno local de LibreTranslate...".to_string()),
                output: String::new(),
                started_at: Some(Utc::now().to_rfc3339()),
                finished_at: None,
            };
        }

        self.reset_failure_flag().await;
        let snapshot = self.install_status().await;

        let mgr = self.clone();
        tokio::spawn(async move {
            mgr.run_install_task(db_dir, client).await;
        });

        snapshot
    }

    async fn update_install_message(&self, state: &str, message: String) {
        let mut install = self.inner.install.lock().await;
        install.state = state.to_string();
        install.message = Some(message);
    }

    async fn append_install_log(&self, text: &str) {
        let mut install = self.inner.install.lock().await;
        append_bounded_output(&mut install.output, text, MAX_INSTALL_OUTPUT_CHARS);
    }

    async fn finish_install(&self, state: &str, message: String) {
        let mut install = self.inner.install.lock().await;
        install.state = state.to_string();
        install.message = Some(message);
        install.finished_at = Some(Utc::now().to_rfc3339());
    }

    async fn run_command_logged(
        &self,
        program: &str,
        args: &[&str],
        paths: &RuntimePaths,
        label: &str,
    ) -> Result<(), String> {
        self.append_install_log(&format!("\n> {label}\n")).await;

        let mut cmd = Command::new(program);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        paths.apply_env(&mut cmd);

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("No se pudo ejecutar {program}: {e}"))?;

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let inner_out = self.inner.clone();
        let inner_err = self.inner.clone();

        let out_task = tokio::spawn(async move {
            if let Some(stream) = stdout {
                let mut lines = BufReader::new(stream).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let mut install = inner_out.install.lock().await;
                    push_line_bounded(&mut install.output, &line, MAX_INSTALL_OUTPUT_CHARS);
                }
            }
        });

        let err_task = tokio::spawn(async move {
            if let Some(stream) = stderr {
                let mut lines = BufReader::new(stream).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let mut install = inner_err.install.lock().await;
                    push_line_bounded(&mut install.output, &line, MAX_INSTALL_OUTPUT_CHARS);
                }
            }
        });

        let status = child
            .wait()
            .await
            .map_err(|e| format!("Error esperando a {program}: {e}"))?;
        let _ = out_task.await;
        let _ = err_task.await;

        if !status.success() {
            return Err(format!("{label} fallo (codigo {status})."));
        }
        Ok(())
    }

    async fn probe_python_supported(program: &str, prefix_args: &[&str]) -> Option<String> {
        let mut cmd = Command::new(program);
        cmd.args(prefix_args)
            .args([
                "-c",
                "import sys; print(f'{sys.version_info.major}.{sys.version_info.minor}.{sys.version_info.micro}')",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());

        let output = cmd.output().await.ok()?;
        if !output.status.success() {
            return None;
        }
        let version = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let mut parts = version.split('.');
        let major: u32 = parts.next()?.parse().ok()?;
        let minor: u32 = parts.next()?.parse().ok()?;
        if major == 3 && (9..=13).contains(&minor) {
            Some(version)
        } else {
            None
        }
    }

    async fn run_install_task(&self, db_dir: PathBuf, client: Client) {
        let paths = RuntimePaths::from_db_dir(&db_dir);
        if let Err(err) = paths.ensure_dirs() {
            self.finish_install("error", err).await;
            return;
        }

        let venv_python_str = paths.venv_python.to_string_lossy().to_string();
        let venv_dir_str = paths.venv_dir.to_string_lossy().to_string();

        // Step 1: Create venv and install LibreTranslate (prefer `uv` with Python 3.12)
        if let Some(uv_bin) = find_executable_in_path("uv") {
            let uv_str = uv_bin.to_string_lossy().to_string();
            let existing_ok = if paths.venv_python.is_file() {
                Self::probe_python_supported(&venv_python_str, &[]).await
            } else {
                None
            };

            if let Some(ver) = existing_ok {
                self.append_install_log(&format!(
                    "[LibreTranslate] Reutilizando entorno virtual existente (Python {ver}).\n"
                ))
                .await;
            } else {
                self.update_install_message(
                    "installing",
                    "Creando entorno virtual Python 3.12 con uv...".to_string(),
                )
                .await;
                if let Err(err) = self
                    .run_command_logged(
                        &uv_str,
                        &["venv", "--python", "3.12", "--clear", &venv_dir_str],
                        &paths,
                        "uv venv --python 3.12",
                    )
                    .await
                {
                    self.finish_install(
                        "error",
                        format!("No se pudo crear el entorno virtual con uv: {err}"),
                    )
                    .await;
                    return;
                }
            }

            self.update_install_message(
                "installing",
                "Instalando LibreTranslate y dependencias (puede tardar unos minutos)..."
                    .to_string(),
            )
            .await;
            if let Err(err) = self
                .run_command_logged(
                    &uv_str,
                    &[
                        "pip",
                        "install",
                        "--python",
                        &venv_python_str,
                        "--upgrade",
                        "libretranslate",
                        "chardet>=3.0.2,<6",
                    ],
                    &paths,
                    "uv pip install libretranslate",
                )
                .await
            {
                self.finish_install(
                    "error",
                    format!("No se pudo instalar LibreTranslate: {err}"),
                )
                .await;
                return;
            }
        } else {
            // Fallback without uv: find compatible system Python 3.9-3.13
            #[cfg(windows)]
            let py_candidates: Vec<(&str, Vec<&str>)> =
                vec![("py", vec!["-3"]), ("python", vec![])];
            #[cfg(not(windows))]
            let py_candidates: Vec<(&str, Vec<&str>)> = vec![
                ("python3.12", vec![]),
                ("python3.11", vec![]),
                ("python3.10", vec![]),
                ("python3", vec![]),
            ];

            let mut selected_python: Option<(String, Vec<String>, String)> = None;
            for (cmd, prefix) in py_candidates {
                if let Some(found) = find_executable_in_path(cmd) {
                    let found_str = found.to_string_lossy().to_string();
                    if let Some(ver) = Self::probe_python_supported(&found_str, &prefix).await {
                        selected_python = Some((
                            found_str,
                            prefix.into_iter().map(str::to_string).collect(),
                            ver,
                        ));
                        break;
                    }
                }
            }

            let Some((py_bin, py_prefix, py_ver)) = selected_python else {
                self.finish_install(
                    "error",
                    "No se encontro Python 3.9-3.13 ni uv. Instala uv o Python 3.12 y vuelve a intentarlo.".to_string(),
                )
                .await;
                return;
            };

            self.append_install_log(&format!(
                "[LibreTranslate] Usando {py_bin} (Python {py_ver}).\n"
            ))
            .await;

            if !paths.venv_python.is_file() {
                self.update_install_message(
                    "installing",
                    format!("Creando entorno virtual con Python {py_ver}..."),
                )
                .await;
                let mut args: Vec<&str> = py_prefix.iter().map(String::as_str).collect();
                args.extend(["-m", "venv", &venv_dir_str]);
                if let Err(err) = self
                    .run_command_logged(&py_bin, &args, &paths, "python -m venv")
                    .await
                {
                    self.finish_install(
                        "error",
                        format!("No se pudo crear el entorno virtual: {err}"),
                    )
                    .await;
                    return;
                }
            }

            self.update_install_message(
                "installing",
                "Actualizando pip e instalando LibreTranslate...".to_string(),
            )
            .await;
            if let Err(err) = self
                .run_command_logged(
                    &venv_python_str,
                    &["-m", "pip", "install", "--upgrade", "pip"],
                    &paths,
                    "pip install --upgrade pip",
                )
                .await
            {
                self.finish_install("error", format!("No se pudo actualizar pip: {err}"))
                    .await;
                return;
            }

            if let Err(err) = self
                .run_command_logged(
                    &venv_python_str,
                    &[
                        "-m",
                        "pip",
                        "install",
                        "--upgrade",
                        "libretranslate",
                        "chardet>=3.0.2,<6",
                    ],
                    &paths,
                    "pip install libretranslate",
                )
                .await
            {
                self.finish_install(
                    "error",
                    format!("No se pudo instalar LibreTranslate: {err}"),
                )
                .await;
                return;
            }
        }

        // Step 2: Verify core imports
        self.update_install_message(
            "installing",
            "Verificando modulos de LibreTranslate...".to_string(),
        )
        .await;
        if let Err(err) = self
            .run_command_logged(
                &venv_python_str,
                &[
                    "-c",
                    "import ctranslate2, argostranslate, libretranslate; print('OK', ctranslate2.__version__)",
                ],
                &paths,
                "Verificar imports (ctranslate2, argostranslate, libretranslate)",
            )
            .await
        {
            self.finish_install(
                "error",
                format!("La instalacion no pudo importar LibreTranslate: {err}"),
            )
            .await;
            return;
        }

        // Step 3: Install/verify Argos Translate en->es model inside ARGOS_PACKAGES_DIR
        self.update_install_message(
            "installing",
            "Descargando modelo de traduccion ingles -> espanol...".to_string(),
        )
        .await;
        let model_script = r#"
import argostranslate.package as pkg
installed = pkg.get_installed_packages()
if any(p.from_code == 'en' and p.to_code == 'es' for p in installed):
    print('Modelo en->es ya instalado.')
else:
    pkg.update_package_index()
    available = pkg.get_available_packages()
    match = next((p for p in available if p.from_code == 'en' and p.to_code == 'es'), None)
    if match is None:
        raise RuntimeError('No se encontro el paquete en->es en el indice de Argos Translate')
    path = match.download()
    pkg.install_from_path(path)
    print('Modelo en->es instalado:', path)
"#;
        if let Err(err) = self
            .run_command_logged(
                &venv_python_str,
                &["-c", model_script],
                &paths,
                "Instalar modelo Argos translate-en_es",
            )
            .await
        {
            self.finish_install(
                "error",
                format!("No se pudo descargar el modelo ingles-espanol: {err}"),
            )
            .await;
            return;
        }

        // Step 4: Launch and verify HTTP health
        self.update_install_message(
            "verifying",
            "Iniciando LibreTranslate y verificando soporte en espanol...".to_string(),
        )
        .await;
        self.stop().await;
        self.reset_failure_flag().await;
        reset_libretranslate_backoff();

        match self
            .ensure_running_and_wait(&db_dir, &client, Duration::from_secs(60))
            .await
        {
            Ok(_) => {
                self.finish_install(
                    "success",
                    "LibreTranslate y el modelo ingles-espanol quedaron instalados y activos."
                        .to_string(),
                )
                .await;
            }
            Err(err) => {
                let logs = {
                    let proc = self.inner.process.lock().await;
                    proc.logs.clone()
                };
                if !logs.is_empty() {
                    self.append_install_log(&format!("\n[Salida LibreTranslate]\n{logs}\n"))
                        .await;
                }
                self.finish_install(
                    "error",
                    format!(
                        "LibreTranslate se instalo pero no respondio correctamente al iniciar: {err}"
                    ),
                )
                .await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn parse_loopback_port_handles_local_and_rejects_remote() {
        assert_eq!(parse_loopback_port("http://localhost:5001"), Some(5001));
        assert_eq!(parse_loopback_port("http://127.0.0.1:5091/"), Some(5091));
        assert_eq!(parse_loopback_port("http://localhost"), Some(80));
        assert_eq!(parse_loopback_port("https://127.0.0.1"), Some(443));
        assert_eq!(parse_loopback_port(""), Some(5001));
        assert_eq!(parse_loopback_port("http://example.com:5001"), None);
        assert_eq!(parse_loopback_port("http://192.168.1.50:5001"), None);
    }

    #[test]
    fn append_bounded_output_truncates_from_front() {
        let mut buf = String::new();
        append_bounded_output(&mut buf, "abcdef", 5);
        assert_eq!(buf, "bcdef");
        append_bounded_output(&mut buf, "123", 5);
        assert_eq!(buf, "ef123");
        append_bounded_output(&mut buf, "ñáé", 4);
        assert_eq!(buf, "3ñáé");
    }

    #[test]
    fn find_libretranslate_candidates_detects_local_venv_binary() {
        let dir = tempdir().unwrap();
        let paths = RuntimePaths::from_db_dir(dir.path());
        std::fs::create_dir_all(paths.venv_libretranslate.parent().unwrap()).unwrap();
        std::fs::write(&paths.venv_libretranslate, "#!/bin/sh\n").unwrap();

        let candidates = find_libretranslate_candidates(dir.path());
        let expected = paths.venv_libretranslate.to_string_lossy().to_string();
        assert!(candidates.contains(&expected));
    }
}
