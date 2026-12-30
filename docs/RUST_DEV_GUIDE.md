# MapleVault — Guía Maestra de Desarrollo en Rust

Esta guía concentra la memoria operativa y el orden de todos los hitos, decisiones técnicas, contratos de seguridad y comandos de verificación de **MapleVault** (rama `Dev`), para que tanto tú como cualquier agente futuro puedan retomar el proyecto en Linux o Windows sin perder contexto.

## Documentación relacionada en `docs/`
- [LINUX_BUILD_AND_TEST.md](LINUX_BUILD_AND_TEST.md) — Compilación, ejecución, empaquetado `.rpm`/`.AppImage` y pruebas en Linux (Fedora / Ubuntu / Arch).
- [LINUX_QA_AND_SOURCES_REPORT.md](LINUX_QA_AND_SOURCES_REPORT.md) — QA live en Linux (`maplevault-tauri` sin pantalla blanca), matriz de fuentes de anime/manga sobre series al azar, AdBlock 0 popups y arquitectura manga multi-fuente.
- [WINDOWS_PORT_GUIDE.md](WINDOWS_PORT_GUIDE.md) — Pasos exactos y checklist obligatorio para compilar y validar la versión de Windows x64 WebView2 antes de retirar Electron.
- [RUST_MIGRATION_EVALUATION.md](RUST_MIGRATION_EVALUATION.md) — Evidencia histórica, benchmarks frente a Node.js y resultados de cada fase.

---

## Arquitectura del Workspace Rust (`rust/`)

| Crate | Tipo | Rol |
|---|---|---|
| `rust/maplevault-backend` | lib + bin (`maplevault-backend`) | Backend Axum completo (**85 / 85 rutas HTTP**), SQLite compatible bidireccionalmente (20 tablas, 31 índices), backups automáticos al arranque y cada 24h, rate limiting por ruta, scraping/traducción/manga y chatbot Fase 3. |
| `rust/maplevault-mcp` | lib + bin (`maplevault-mcp`) | Servidor **MCP nativo** (`stdio` JSON-RPC 2.0, protocolo `2024-11-05`) para agentes sin capturas de pantalla. Soporta modo adjunto (`--url`/`--token`) y embebido autónomo (`--embedded-db`). |
| `rust/maplevault-desktop-core` | lib | Núcleo de escritorio independiente de SO: guardia `S8` de rutas/extensiones, lanzador Axum embebido en proceso (`start_embedded_backend`), estado de reproductor y puente `tauri_bridge.js` (**25 / 25 canales `window.electronAPI`**). |
| `rust/maplevault-player-poc` | lib | Motor `adblock-rust` completo (reglas de `filterRules.ts` + CSS/JS con guardias `:not(:has(...))` / `holdsMedia()`), logger acotado y validación de requests del reproductor. |
| `rust/maplevault-tauri` *(en `workspace.exclude`)* | bin (`maplevault-tauri`) | Shell nativo **Tauri v2** (Linux WebKitGTK 4.1 / Windows WebView2) con tray, barra personalizada sin bordes, `CloseBehavior` (`ask`/`minimize`/`quit`), autostart Linux+Windows y protección de reproductor. |

> `maplevault-tauri` se mantiene en `exclude` dentro de `rust/Cargo.toml` para que entornos CI/headless sin headers GTK/WebKitGTK puedan ejecutar `cargo test --workspace` sin errores.

---

## Cronología de Fases Completadas (Rama `Dev`)

1. **Fase 1 (Hitos 1A, 1B, 1C) — Backend Rust 100% (`85 / 85` rutas):**
   - Paridad HTTP completa, compatibilidad bidireccional SQLite con Node, backups `VACUUM INTO` (al arranque y cada 24h), rate limits por bucket (`chat`, `scraping`, `search`, `general`), scraping/episodios/manga/traducción y chatbot modular.
   - Rendimiento release frente a Node: **9.6×** arranque más rápido (`61.08 ms` vs `585.83 ms`), **8.0×** menos RAM en reposo (`11.59 MB` vs `92.74 MB`), **2.56×** más throughput en catálogo (`1,756 RPS` vs `686 RPS`).
2. **Fase 2 — Desktop Core + Shell Tauri v2 + Adblock:**
   - Paridad completa de filtros de anuncios, guardia autoritativa `S8` en Rust, arranque embebido Axum en loopback con token de 32 bytes, puente `window.electronAPI` (25/25) y shell Tauri v2 con hook `#[cfg(windows)]` WebView2 (`ICoreWebView2::AddWebResourceRequested` + `Referer` solo en `subFrame`).
3. **Acceso MCP Nativo (`rust/maplevault-mcp`):**
   - 6 recursos MCP (`health`, `diagnostics`, `chat/capabilities`, `chat/actions/history`, `backups/list`, `settings` redactado) y 16 herramientas (`system_diagnostics`, `library_*`, `user_list_get`, `manga_*`, `chat_send`, `chat_execute_action` con `confirmToken`, `chat_history`, `backup_*`, `ai_settings_*`, `api_request`).
   - Logs de backup movidos a `eprintln!` (`stderr`) para mantener `stdout` como JSON-RPC puro en modo `--embedded-db`.
4. **Fase 3 — Chatbot Dual-API (Solo Claude Haiku / Gemini Flash, Sin Ollama) + Aislamiento de Dominio:**
   - **Eliminado por completo Ollama / `llama3.2` / modelos locales** en Rust, React y Node legacy (`provider: "ollama"` devuelve HTTP `400`).
   - Únicamente 2 proveedores API permitidos:
     - `gemini_flash` (`gemini-2.5-flash-lite` / `gemini-2.5-flash`, `https://generativelanguage.googleapis.com`, header `x-goog-api-key`).
     - `anthropic_haiku` (`claude-haiku-4-5` / `claude-3-5-haiku-latest`, `https://api.anthropic.com`, `x-api-key` + `anthropic-version: 2023-06-01` + `cache_control: ephemeral`).
   - **Almacenamiento seguro de claves (`secret_store.rs`):** Linux (`secret-tool` por `stdin`), Windows (DPAPI `CurrentUser` → `.ai_secrets_<provider>.dpapi`), env vars (`ANTHROPIC_API_KEY` / `GEMINI_API_KEY`) o memoria acotada en tests. **Nunca** se guardan claves en SQLite, `settings.json`, logs ni respuestas HTTP/MCP.
   - **Aislamiento estricto de dominio (4 capas):** Capa 0 regex (`$0`) → `domain_guard.rs` (`$0`, bloquea prompt injection / SO / SQL / off-topic antes de llamar a cualquier API) → `tool_choice: any` / `mode: ANY` con herramienta `out_of_scope` → allow-list post-LLM sin texto libre + **11 escrituras protegidas por `confirmToken` de un solo uso**.
5. **Compilación y validación nativa Linux (`maplevault-tauri`):**
   - Orígenes CORS de Tauri (`tauri://localhost`, `http://tauri.localhost`, `https://tauri.localhost`) habilitados en `rust/maplevault-backend/src/security.rs`.
   - `tauri.conf.json` configurado para build dual (`targets: "all"`), más overrides explícitos `tauri.linux.conf.json` (`rpm`, `appimage`) y `tauri.windows.conf.json` (`nsis`, `msi`).
   - `autostart` habilitado en Linux (XDG) y Windows; `on_navigation` con `adblock-rust` + filtro de esquemas activo en ambos SO; resolución de `player.html` robusta tanto en bundle como en binario suelto.

---

## Invariantes de Seguridad (Reglas de `AGENTS.md`)
- Nunca romper rutas, acciones ni contratos existentes.
- Todas las acciones de escritura del chatbot (11) exigen `confirmToken` de un solo uso (TTL 5 min, payload inmutable).
- Nunca insertar datos demo en instalaciones normales.
- Nunca guardar API keys en SQLite, `settings.json`, logs ni query strings.
- No exponer `api_request` ni MCP fuera de loopback (`127.0.0.1` / `localhost` / `::1`).
- No hacer `git commit` ni `git push` sin autorización explícita.

---

## Conectar cualquier Agente por MCP (sin capturas de pantalla)
```json
{
  "mcpServers": {
    "maplevault": {
      "command": "/ruta/a/MapleVault PC/rust/target/release/maplevault-mcp",
      "args": ["--embedded-db", "/ruta/a/database.sqlite"]
    }
  }
}
```
Ver `rust/maplevault-mcp/README.md` para modo adjunto (`--url` + `MAPLEVAULT_API_TOKEN`).

---

## Scripts de Verificación Reproducibles
- `scripts/verify-rust-hito1a-parity.mjs` — Paridad núcleo, backups, exportación, `gemini_flash` y rechazo de `ollama`.
- `scripts/verify-rust-hito1b-parity.mjs` — Paridad scraping, episodios, manga y traducción.
- `scripts/verify-rust-hito1c-parity.mjs` — Paridad chatbot, tokens de confirmación, memoria y auditoría.
- `scripts/verify-rust-phase2-bridge.mjs` — Puente `window.electronAPI` (25 canales) en Chrome headless.
- `scripts/verify-rust-phase3-and-mcp.mjs` — MCP stdio + `--embedded-db`, Haiku, Gemini Flash, aislamiento de 4 capas y auditoría anti-fugas en disco/WAL.
- `scripts/verify-rust-fullstack-e2e.mjs` — React Vite + backend Rust `--release` + Chrome headless (incluye Ajustes dual-API sin Ollama).
- `scripts/verify-rust-linux-desktop.mjs` — Binario nativo Linux `maplevault-tauri` en vivo (arranque, token 401, CORS Tauri, backup automático y apagado limpio `SIGTERM`).
