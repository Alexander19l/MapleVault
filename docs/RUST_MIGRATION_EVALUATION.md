# Evaluación técnica: Migración de MapleVault a Rust (POC Ejecutable)

**Rama:** `Dev` · **Fecha:** 2026-12-27 · **Toolchain:** `rustc 1.100.0` / `cargo 1.100.0` · **Entorno:** Fedora Linux 45 x86_64 (Node `v22.23.1`)

## 1. Veredicto Ejecutivo: **GO (Estrategia Incremental en 3 Fases)**

La prueba de concepto (POC) ejecutada sobre código real demuestra que migrar el backend de MapleVault a Rust es **plenamente viable, compatible byte a byte con la base SQLite y contratos actuales, y dramáticamente más ligero y rápido**, sin tocar el proyecto original (`app/backend/`, `app/frontend/`, `app/desktop/` permanecen intactos en este POC).

| Criterio | Resultado POC | Veredicto |
|---|---|---|
| Compatibilidad SQLite bidireccional | Node `sqlite3` leyó la BD creada por Rust (20 tablas, 11 animes, 1 lista) y Rust `rusqlite` leyó la BD creada por Node | **Aprobado** |
| Paridad de contratos HTTP y seguridad | **11 / 11 checks** (401 auth, headers, CORS, cache `miss`/`hit`, filtros, HMAC-SHA256 cruzado Node→Rust) | **Aprobado** |
| TLS puro sin OpenSSL del sistema | `reqwest` con `rustls-tls` compiló limpio (Fedora 45 trae OpenSSL 4.0) | **Aprobado** |
| Motor Adblock + Referer del reproductor | `adblock` v0.14.0 (`Brave`) + reglas propias + aislamiento `View`/`Window` (**0.42 µs/req** en `--release`) | **Aprobado** |
| Migración del shell a Tauri v2 (Fase 2) | Viable en Windows (**WebView2** `ICoreWebView2::AddWebResourceRequested`); requiere POC dedicado en Windows antes de retirar Electron. En Linux (**WebKitGTK 4.1**) hay limitaciones para mutar `Referer` por `subFrame` | **GO condicionado a POC en Windows** |
| Mejora Chatbot (Fase 3: Haiku / Gemini Flash) | Interfaz `LlmProvider` + 11 acciones con token de uso único + auditoría en `assistant_prompt_runs` probada en Rust | **Aprobado** |

---

## 2. Benchmark Real: Rust (`release`) vs. Node (`app/backend/dist/server.js`)

Ejecutado mediante [benchmark-rust-poc.mjs](file:///home/alexander/Proyectos/MapleVault%20PC/scripts/benchmark-rust-poc.mjs) contra dos servidores reales en puertos efímeros con bases SQLite temporales aisladas y token `X-MapleVault-Token` compartido.

| Métrica | Rust (`axum` + `rusqlite`) | Node (`express` + `sqlite3`) | Diferencia |
|---|---:|---:|---:|
| **Arranque en frío** (spawn → `200 /health`) | **64.95 ms** | 730.72 ms | **11.3× más rápido** |
| **Memoria RSS en reposo** | **8.17 MB** | 92.60 MB | **11.3× menos RAM** |
| **Memoria RSS tras 800 reqs concurrentes** | **12.00 MB** | 119.50 MB | **10.0× menos RAM** |
| **Catálogo** (`GET /anime?withTotal=true&limit=20`, 400 req @ c=10) | **1,447 RPS** · p50 **6.25 ms** · p95 **10.68 ms** · p99 **12.55 ms** | 635 RPS · p50 15.39 ms · p95 20.32 ms · p99 24.74 ms | **2.28× throughput** |
| **Dashboard cacheado** (`GET /dashboard/summary`, 400 req @ c=10) | **2,948 RPS** · p50 **3.14 ms** · p95 **5.30 ms** · p99 **7.15 ms** | 2,146 RPS · p50 4.13 ms · p95 7.63 ms · p99 9.13 ms | **1.37× throughput** |
| **Errores bajo carga** | **0 / 800** | 0 / 800 | Paridad |
| **Huella en disco del backend** | **6.40 MB** (binario único con SQLite + TLS + ZIP + scraper) | **97.95 MB** (`dist` 0.68 MB + `node_modules` 97.27 MB, sin incluir binario Node/Electron) | **15.3× más pequeño** |
| **Adblock (`adblock-rust` 0.14.0 `--release`)** | **4.18 ms / 10,000 checks (0.42 µs/req)** | N/A (Ghostery JS en proceso Electron) | Sub-microsegundo |

> Nota: `adblock-rust` en modo debug (sin optimizar) marcó `67.76 ms / 10,000 checks (6.78 µs/req)`; en `--release` bajó a **`4.18 ms` (16× más rápido)**.

---

## 3. Artefactos del POC Creados en `Dev`

- **Workspace Cargo:** [rust/Cargo.toml](file:///home/alexander/Proyectos/MapleVault%20PC/rust/Cargo.toml) (`opt-level = 3`, `lto = "thin"`, `strip = true`, `codegen-units = 1`).
- **Backend Rust (`rust/maplevault-backend/`):**
  - `src/db.rs`: 20 tablas SQLite, 31 índices, pragmas (`WAL`, `NORMAL`, `foreign_keys=ON`, `busy_timeout=10000`), `VACUUM INTO`, y restauración atómica con rollback automático.
  - `src/security.rs`: CORS idéntico a `corsPolicy.ts`, auth `X-MapleVault-Token` en tiempo constante (`subtle`), rate limiter por ruta (`general`/`scraping`/`chat`/`search`), cabeceras de seguridad y límite de 2 MiB.
  - `src/manga_proxy.rs`: Firma/verificación HMAC-SHA256 en base64url **compatible bit a bit con Node**, allowlist de hosts HTTPS, expiración 2 h y revalidación post-decode.
  - `src/manga_offline.rs`: Extracción segura de ZIP (`zip` crate), bloqueo de path traversal, límites 256 MB / 500 páginas y lectura paginada en orden natural.
  - `src/scraping_poc.rs`: Parsing HTML (`scraper` crate) + validación estricta de identidad AnimeAV1 (rechaza temporadas cruzadas).
  - `src/chatbot_poc.rs`: 11 acciones protegidas, token de confirmación de un solo uso (16 bytes hex, TTL 5 min, payload inmutable), auditoría en `assistant_prompt_runs` y trait `LlmProvider` para Capa 0 + Ollama + Claude Haiku + Gemini Flash.
  - `src/routes.rs` / `src/lib.rs` / `src/main.rs`: servidor Axum con paridad de contratos.
- **Reproductor/Adblock Rust (`rust/maplevault-player-poc/`):**
  - `src/playback_mode.rs`: enrutado exacto `inline` / `window` (`voe.sx`, `zilla-networks.com`, fallback `HLS`) / `direct-window` (`pixeldrain.com`).
  - `src/request_context.rs`: registro aislado por superficie (`View` vs `Window`).
  - `src/adblock_engine.rs`: integración de `adblock` v0.14.0 con whitelist de hosts de video, blacklist/patrones de anuncios e inyección de `Referer` **exclusivamente** para `SubFrame`.
- **Script de benchmark:** [scripts/benchmark-rust-poc.mjs](file:///home/alexander/Proyectos/MapleVault%20PC/scripts/benchmark-rust-poc.mjs).
- **Resultados de tests Rust:** **16 / 16 passing** (`13` en `maplevault-backend` en `0.16s` + `3` en `maplevault-player-poc` en `0.08s`, `0` warnings).

---

## 4. Matriz de Cobertura Completa (Estado Real del Repositorio)

### 4.1 Endpoints HTTP (81 rutas: 80 en routers + `GET /health`)

| Módulo Node | Rutas | Estado en POC | Destino Rust (Fase 1) |
|---|---:|---|---|
| `server.ts` (`/health`) | 1 | **Implementado** | `routes::system` |
| `libraryRoutes.ts` | 19 | **11 implementadas** (`/anime`, `/anime/:id` CRUD, `/dashboard/summary`, `/seasons/summary`, `/user-list` CRUD, `/genres`) | `routes::library` + `anime_external` |
| `systemRoutes.ts` | 4 | **1 implementada** (`/system/health`) | `routes::system` |
| `mangaRoutes.ts` | 15 | **1 implementada** (`/manga/online/page-proxy`) | `routes::manga` + `manga::{mangadex,zonatmo,shademanga}` |
| `assistantRoutes.ts` | 9 | **1 implementada** (`/chat/capabilities` + core confirmación/auditoría) | `routes::assistant` + `chatbot` |
| `episodeRoutes.ts` | 6 | Pendiente (playbackMode cubierto en POC) | `routes::episodes` + `episodes` |
| `externalEpisodeRoutes.ts` | 3 | Pendiente | `routes::external_episodes` |
| `scrapingRoutes.ts` | 6 | Pendiente (matching + `scraper` cubierto en POC) | `routes::scraping` + `scraping` |
| `settingsRoutes.ts` | 11 | Pendiente | `routes::settings` + `translation` |
| `backupRoutes.ts` | 5 | Core SQLite cubierto en `db.rs` | `routes::backup` |
| `dataTransferRoutes.ts` | 2 | Pendiente | `routes::data_transfer` |

### 4.2 Tablas SQLite (20 / 20 en POC)
`anime`, `anime_episode_sources`, `genres`, `anime_genres`, `user_list`, `sources`, `scraping_logs`, `chat_messages`, `bot_memory`, `ai_settings`, `assistant_prompt_runs`, `assistant_memory`, `watched_episodes`, `anime_relations`, `anime_translations`, `manga`, `manga_genres`, `manga_user_list`, `manga_chapters`, `manga_sources` — **20/20 tablas y 31/31 índices idénticos**.

### 4.3 Canales IPC de Electron (25 totales: 19 `invoke` + 3 `window` send + 3 `shell` send)

| Grupo | Canales | Equivalente Tauri v2 (Fase 2) |
|---|---:|---|
| Control de ventana (`minimize`, `maximize`, `close`, `isMaximized`) | 4 | `tauri::WebviewWindow` APIs nativas |
| Diálogo y sistema (`show-confirm`, `app-get-api-config`, `startup` get/set, `closeBehavior` get/set) | 6 | `tauri-plugin-dialog`, `tauri-plugin-autostart`, estado Rust |
| Shell (`openExternal`, `openPath`, `showItemInFolder`) | 3 | `tauri-plugin-opener` + validación allowlist en Rust (cierra `S8`) |
| Manga offline (`saveArchive`, `listOfflineChapters`, `readChapter`, `openFolder`) | 4 | Comandos Tauri llamando a `manga_offline.rs` |
| Adblock (`getStats`, `getLog`, `toggle`, `resetStats`) | 4 | Comandos Tauri sobre `maplevault-player-poc` |
| Reproductor (`open`, `attach`, `reposition`, `detach`) | 4 | WebView secundario/hijo + hooks nativos (ver §5) |

---

## 5. Arquitectura Fase 2: Tauri v2 + Reproductor Protegido

### Windows x64 (Objetivo Principal — WebView2)
1. **Ventana principal:** Tauri v2 cargando `app/frontend/dist` (React 19 + Vite sin reescribir). Backend Rust corriendo en el mismo proceso (o sidecar loopback con token) eliminando Node.js y Chromium duplicado.
2. **Adblock + `Referer` quirúrgico:** enganchar `ICoreWebView2::AddWebResourceRequested` (`webview2-com`) sobre la sesión del reproductor:
   - Evaluar `AdblockEngine::should_block(...)` (`0.42 µs/req`, nativo en Rust). Si bloquea → devolver respuesta `403`/vacía.
   - Si `resource_context == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT` (iframe `subFrame`), inyectar `Referer` desde `PlayerRequestRegistry`. **Nunca** sobreescribir `XHR`/`Fetch`/`Media`.
   - Inyectar `ADBLOCK_CSS` / `ADBLOCK_JS` vía `AddScriptToExecuteOnDocumentCreated`.
3. **Tres modos de reproducción intactos:**
   - `inline`: child webview dentro de la ventana principal con `bounds` sincronizados por `ResizeObserver` y fullscreen nativo.
   - `window`: ventana independiente con `player.html` + `<iframe>` (`allow="autoplay *; encrypted-media *; fullscreen *; picture-in-picture *"`) para **Voe** y **HLS (zilla-networks)**.
   - `direct-window`: navegación directa con cabecera `Referer` para **Pixeldrain** (`CSP: frame-ancestors 'self'`).
4. **Requisito duro de salida:** probar reproducción real de **Voe**, **HLS/zilla-networks**, **Pixeldrain** y **MP4Upload** en un Windows limpio antes de eliminar Electron.

### Linux (Desarrollo y Pruebas — WebKitGTK 4.1)
- Para compilar Tauri en este Fedora 45 falta instalar `webkit2gtk4.1-devel`, `gtk3-devel` y `libsoup3-devel`.
- **Limitación conocida de WebKitGTK:** no ofrece un hook tan limpio como `ICoreWebView2::AddWebResourceRequested` para reescribir `Referer` por `subFrame` en HTTPS externo. Mitigación:
  - El **backend Rust + frontend React** corren al 100% en Linux (y durante Fase 1 pueden seguir usando Electron como shell).
  - En Tauri Linux se usa `WebKitContentFilter` (compilación de reglas EasyList JSON) para bloqueo básico de anuncios; la paridad estricta de `Referer` anti-Cloudflare se valida y garantiza en Windows WebView2.

---

## 6. Arquitectura Fase 3: Maple Assistant con API Barata (Claude Haiku / Gemini Flash)

Aprovechando el trait `LlmProvider` ya diseñado en [chatbot_poc.rs](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-backend/src/chatbot_poc.rs):

1. **Capa 0 — Local determinista (\$0, <1 ms):** comandos directos, paginación, ayuda, saludos y búsquedas simples se resuelven localmente sin llamar a la API.
2. **Capa 1 — Tool Calling con modelo barato (Claude Haiku / Gemini Flash o Flash-Lite):**
   - Solo se invoca cuando Capa 0 devuelve `UNKNOWN`.
   - Enviar *prompt caching* (catálogo de tools fijo + instrucciones compactas) y respuestas estrictamente estructuradas vía *Tool Use* (sin texto largo innecesario).
   - El coste típico para cientos de interacciones mensuales de búsqueda/modificación es de **centavos de dólar**.
3. **Capa de seguridad innegociable:**
   - El modelo **nunca** ejecuta SQL ni modifica SQLite directamente.
   - Toda tool de escritura (`11` acciones en `CHATBOT_ALLOWED_ACTIONS`) solo *propone* la acción y genera un **token aleatorio de un solo uso (TTL 5 min)** que exige confirmación del usuario.
   - API keys almacenadas en el llavero nativo del SO (`keyring`: Credential Manager en Windows / Secret Service en Linux), **nunca** en `settings.json`, SQLite ni logs.
   - Auditoría completa en `assistant_prompt_runs` (latencia, engine, tokens/coste estimado, estado).

---

## 7. Hoja de Ruta Recomendada en Rama `Dev`

1. **Hito 1A (Backend Core):** completar rutas restantes de `libraryRoutes`, `backupRoutes`, `dataTransferRoutes` y `settingsRoutes` en `rust/maplevault-backend`, manteniendo compatibilidad con `app/frontend` en vivo.
2. **Hito 1B (Scraping y Media):** portar `scraper.ts` (AniList/Jikan/AnimeAV1/TioAnime/AnimeFLV/JKAnime), `manga/` (MangaDex, ZonaTMO, ShadeManga), `episodes/` y cliente opcional de `LibreTranslate`.
3. **Hito 1C (Paridad E2E):** apuntar Electron/Playwright al binario Rust y pasar la suite `tests/*.spec.ts` en verde (cambiando solo el proceso backend).
4. **Hito 2 (Tauri v2 POC → Switch):** validar el reproductor WebView2 (`Voe`, `HLS`, `PDrain`, `MP4Upload`) en Windows con `adblock-rust`; solo entonces retirar Electron y empaquetar instalador (~12–18 MB vs >100 MB).
5. **Hito 3 (Chatbot API):** implementar `AnthropicHaikuProvider` y `GeminiFlashProvider` con *Tool Calling*, almacenamiento `keyring`, UI de configuración en `Settings.tsx` y métricas de coste/latencia en historial.

---

## 8. Hito 1A Completado (Core Local Backend en Rust)

Implementado y verificado en vivo contra `app/backend/dist/server.js` sin modificar `app/backend/`, `app/frontend/` ni `app/desktop/`:

- **Cobertura HTTP actualizada:** **42 / 81 rutas** (subiendo desde 14/81):
  - `routes/mod.rs`: `GET /health` (1)
  - `routes/library.rs`: 17 rutas (`/anime`, `/anime/clear`, `/anime/import`, `/anime/:id`, `/anime/:id/relations`, `/dashboard/summary`, `/seasons/summary`, `/user-list`, `/user-list/:id`, `/recommendations`, `/genres`, `/maintenance/duplicates`)
  - `routes/backup.rs`: 5 rutas (`/settings/backup`, `/backup/create`, `/backup/list`, `/backup/restore`, `/backup/:name`)
  - `routes/data_transfer.rs`: 2 rutas (`/settings/export`, `/settings/import`)
  - `routes/settings.rs`: 11 rutas (`/settings`, `/settings/window`, `/settings/ai`, `/settings/ai/seed`, `/settings/ai/test`, `/translation/status`, `/translation/install/status`, `/translation/install`)
  - `routes/system.rs`: 4 rutas (`/system/health`, `/system/diagnostics`, `/system/agents`, `/system/source-candidates`)
  - `routes/manga.rs`: 1 ruta (`/manga/online/page-proxy`)
  - `routes/assistant.rs`: 1 ruta (`/chat/capabilities`)
- **Nuevos módulos de dominio:** `validators.rs`, `backup.rs` (con validación `integrity_check` + 19 tablas + `foreign_key_check` + containment canónico), `recommender.rs`, `settings.rs` (`settings.json`, `ai_settings`, LibreTranslate no bloqueante con cliente sin redirecciones, `user_soul_profile`).
- **Tests Rust:** **24 / 24 passing** (`21` en `maplevault-backend` en `0.16s` + `3` en `maplevault-player-poc` en `0.09s`, `0` warnings).
- **Paridad en vivo:**
  - [verify-rust-hito1a-parity.mjs](file:///home/alexander/Proyectos/MapleVault%20PC/scripts/verify-rust-hito1a-parity.mjs): **8 / 8 grupos OK** (importación con relaciones, recomendaciones vacías/personalizadas/cache, duplicados, ciclo backup/restore con rollback, export→wipe→import, validación SSRF de ajustes/IA/ventana, estado LibreTranslate, diagnósticos/agentes/candidatos).
  - [benchmark-rust-poc.mjs](file:///home/alexander/Proyectos/MapleVault%20PC/scripts/benchmark-rust-poc.mjs): **11 / 11 checks OK** + interop SQLite bidireccional.
- **Métricas actualizadas (binario release con 42 rutas):**
  - Tamaño del binario `--release`: **8.39 MB** (vs **97.95 MB** backend Node).
  - Arranque en frío: **64.98 ms** vs `623.64 ms` Node.
  - RAM RSS en reposo: **9.38 MB** vs `92.46 MB` Node (tras carga: **13.99 MB** vs `119.32 MB`).
  - Catálogo (`400 reqs @ c=10`): **1,777 RPS** (p50 `5.13 ms`, p95 `7.94 ms`) vs `701 RPS` Node (**2.53×**).
  - Dashboard cacheado (`400 reqs @ c=10`): **2,712 RPS** (p50 `3.44 ms`, p95 `5.37 ms`) vs `2,301 RPS` Node.
- **Diferencia menor documentada:** Node ejecuta `ensureStartupBackup()` al arrancar (`serverStartup.ts`); Rust todavía no crea backup automático en el arranque (previsto para Hito 1C).
- **Siguiente hito listo:** **Hito 1B** — AniList/Jikan/AnimeAV1/TioAnime/AnimeFLV/JKAnime scraping (`scrapingRoutes` + `episodeRoutes` + `externalEpisodeRoutes`), MangaDex/ZonaTMO/ShadeManga + descarga ZIP (`mangaRoutes`), y cache de traducción LibreTranslate.

---

## 9. Hito 1B Completado (Scraping, Manga, Episodios y Traducción en Rust)

Implementado y verificado en vivo contra `app/backend/dist/server.js` sin modificar `app/backend/`, `app/frontend/` ni `app/desktop/`:

- **Cobertura HTTP actualizada:** **77 / 85 rutas HTTP** (42 de Hito 1A + 35 nuevas en Hito 1B; nota: `episodeRoutes.ts` registra **10** endpoints — 4 de AnimeAV1/vistos más 3×2 generados en bucle para TioAnime/JKAnime/AnimeFLV). Solo quedan las **8 rutas del chatbot** en `assistantRoutes.ts` para Hito 1C:
  - `routes/library.rs`: **+2 rutas** (`GET /search`, `GET /anime/external/anilist/:externalId`) + decoración de traducción española integrada en `GET /anime`, `GET /anime/:id`, `GET /dashboard/summary`, `GET /user-list` y `GET /recommendations`.
  - `routes/scraping.rs`: **6 rutas** (`/scraping/sync-season`, `/scraping/sync-years`, `/scraping/status`, `/scraping/logs`, `/scraping/sources`, `/scraping/sources/:id`).
  - `routes/episodes.rs`: **13 rutas** (4 AnimeAV1/vistos + 6 TioAnime/JKAnime/AnimeFLV + 3 `/episode-sources*`).
  - `routes/manga.rs`: **+14 rutas** (total **15 / 15**: `/manga/online/{providers,search,recent,tags,page-proxy,:mangaId/details,:mangaId/chapters,chapters/:chapterId/pages,chapters/:chapterId/download}`, `/manga/library`, `/manga/sources`, `/manga`, `/manga/:id`, `/manga/:id/user-list`, `/manga/:id/chapters`).
  - `routes/system.rs` y `routes/mod.rs`: helper compartido `manga_source_candidates_json()` con `notes` exactas de `mediaSourceCandidates.ts`, montaje de `episodes::router()` + `scraping::router()` y test de ausencia de conflictos de rutas en Axum.
- **Nuevos módulos de dominio en `rust/maplevault-backend/src/`:**
  - `translation.rs`: etiquetas ES (géneros, estados, tipos), heurística de idioma, caché SQLite SHA-256 en `anime_translations`, *circuit breaker* de 15 s y decoración de listas/fichas.
  - `scraping/{mod,normalization,identity,jobs,anilist,providers}.rs`: AniList GraphQL (reintentos + `Retry-After`), Jikan, `ScrapingJobTracker` para sincronización por temporada y masiva, deserializador SvelteKit `devalue`, parsers de AnimeAV1/TioAnime/AnimeFLV/JKAnime y validación estricta de identidad.
  - `manga/{mod,mangadex,zonatmo,shademanga}.rs`: proveedores aislados con rate limiting (`RequestGate`), validación de IDs/hosts CDN, filtrado adulto (`esMayorDeEdad` / `loli`) y empaquetado ZIP (`build_chapter_zip`).
  - `episodes/{mod,playback,external_providers}.rs`: decoración de modos de reproducción + priorización Mega/1fichier y 4 proveedores en inglés (`gogoanime`, `animepahe`, `aniwaves`, `aniwatch`) con cachés acotadas y políticas de hosts (`UNSUPPORTED_PLAYER_HOSTS`, `DIRECT_WINDOW_PLAYER_HOSTS`).
- **Tests Rust:** **35 / 35 passing** (`32` en `maplevault-backend` en `3.65s` + `3` en `maplevault-player-poc` en `1.44s`, `0` warnings).
- **Paridad en vivo:**
  - [verify-rust-hito1b-parity.mjs](file:///home/alexander/Proyectos/MapleVault%20PC/scripts/verify-rust-hito1b-parity.mjs): **7 / 7 grupos OK** (traducción en `/anime` y `/anime/:id`, `/search` y `/anime/external/anilist/:externalId`, scraping status/sources/logs/validación, toggle de episodios vistos sincronizado con `user_list`, `/episode-sources` y validaciones, proveedores y validaciones de manga online, CRUD de biblioteca manga con contrato `rows`/`total`, `user-list`, capítulos y candidatos con `notes`).
  - [verify-rust-hito1a-parity.mjs](file:///home/alexander/Proyectos/MapleVault%20PC/scripts/verify-rust-hito1a-parity.mjs): **8 / 8 grupos OK**.
  - [benchmark-rust-poc.mjs](file:///home/alexander/Proyectos/MapleVault%20PC/scripts/benchmark-rust-poc.mjs): **11 / 11 checks OK** + interop SQLite bidireccional.
- **Métricas actualizadas (binario release con 77 rutas):**
  - Tamaño del binario `--release`: **11.02 MB** (vs **97.95 MB** backend Node: `0.68 MB` `dist` + `97.27 MB` `node_modules`).
  - Arranque en frío: **65.35 ms** vs `545.45 ms` Node (**8.3× más rápido**).
  - RAM RSS en reposo: **10.94 MB** vs `92.35 MB` Node (**8.4× menos RAM**); tras 800 reqs: **17.78 MB** vs `119.24 MB` Node (**6.7× menos RAM**).
  - Catálogo (`400 reqs @ c=10`): **1,909 RPS** (p50 `4.98 ms`, p95 `7.75 ms`, p99 `9.53 ms`) vs `643 RPS` Node (p50 `13.76 ms`, p95 `24.78 ms`, p99 `45.87 ms`) — **2.97× throughput**.
  - Dashboard cacheado (`400 reqs @ c=10`): **2,782 RPS** (p50 `3.26 ms`, p95 `6.05 ms`, p99 `7.13 ms`) vs `2,340 RPS` Node (p50 `3.85 ms`, p95 `6.56 ms`, p99 `7.70 ms`) — **1.19× throughput**.
  - Errores bajo carga: **0 / 800** en ambos servidores.
- **Siguiente hito listo:** **Hito 1C** — completar las **8 rutas restantes del chatbot** en `assistantRoutes.ts` (`/chat/message`, `/chat/execute-action`, `/chat/history` GET/DELETE, `/chat/memory` DELETE, `/chat/memory/profile` GET/POST, `/chat/actions/history`), añadir `ensureStartupBackup()` al arranque de Rust y conectar Electron/Playwright E2E al binario Rust.

---

## 10. Hito 1C Completado (100% Backend en Rust — 85 / 85 Rutas HTTP + E2E Full-Stack)

El backend de MapleVault en Rust ([rust/maplevault-backend/](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-backend)) alcanza **paridad completa de rutas HTTP (85 / 85 = 100%)**, backup automático al arranque y periódico, rate limiting por ruta y verificación E2E real con el frontend React sin modificar `app/backend/`, `app/frontend/` ni `app/desktop/`:

- **Cobertura HTTP final:** **85 / 85 rutas (100%)** tras añadir las **8 rutas restantes** en [routes/assistant.rs](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-backend/src/routes/assistant.rs) (`GET /chat/capabilities`, `POST /chat/message`, `POST /chat/execute-action`, `GET/DELETE /chat/history`, `DELETE /chat/memory`, `GET/POST /chat/memory/profile`, `GET /chat/actions/history`).
- **Módulos nuevos / actualizados en Hito 1C:**
  - `chatbot/{mod,actions,capabilities,commands,memory,nlp,providers,sanitize,sync_job}.rs` (reemplaza `chatbot_poc.rs`): pipeline NLP regex Capa 0 (ES/EN), `capabilities` completo (27 intents, 4 categorías, 11 acciones), `memory` (`assistant_memory` + `user_soul.json` + TTLs), `sync_job`, sanitización/enmascaramiento de secretos, auditoría en `assistant_prompt_runs` y `bot_actions.log` (rotación 2 MiB × 3), las **11 acciones de escritura protegidas** con token de un solo uso y payload inmutable, y trait `LlmProvider` listo para Fase 3.
  - [backup.rs](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-backend/src/backup.rs) y [main.rs](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-backend/src/main.rs): `ensure_startup_backup()` al iniciar (ventana 24h) + `spawn_periodic_backups()` cada 24h.
  - [security.rs](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-backend/src/security.rs): rate limiting por ruta (`chat`: 30/min, `scraping`: 20/min + bloqueo 2m, `search`: 50/10s, `general`: 500/min).
- **Tests Rust (`cargo test --workspace`):** **40 / 40 passing** (`37` en `maplevault-backend` en `1.30s` + `3` en `maplevault-player-poc` en `0.12s`, `0` warnings).
- **Paridad en vivo y E2E real:**
  - [verify-rust-hito1c-parity.mjs](file:///home/alexander/Proyectos/MapleVault%20PC/scripts/verify-rust-hito1c-parity.mjs): **7 / 7 grupos OK** (backup automático inicial, `capabilities`, validación y prompts conversacionales, ciclo completo de token de confirmación — rechazo sin token, mismatch, tamper de payload, replay y acción desconocida —, historial `GET/DELETE`, perfil de memoria `GET/POST/DELETE`, y esquema de `/chat/actions/history`).
  - [verify-rust-hito1b-parity.mjs](file:///home/alexander/Proyectos/MapleVault%20PC/scripts/verify-rust-hito1b-parity.mjs): **7 / 7 grupos OK**.
  - [verify-rust-hito1a-parity.mjs](file:///home/alexander/Proyectos/MapleVault%20PC/scripts/verify-rust-hito1a-parity.mjs): **8 / 8 grupos OK**.
  - [benchmark-rust-poc.mjs](file:///home/alexander/Proyectos/MapleVault%20PC/scripts/benchmark-rust-poc.mjs): **11 / 11 checks OK** + interop SQLite bidireccional.
  - [verify-rust-fullstack-e2e.mjs](file:///home/alexander/Proyectos/MapleVault%20PC/scripts/verify-rust-fullstack-e2e.mjs) (**React Vite real + binario Rust `--release` + Google Chrome headless**, sin mocks): **OK — `0` errores de página y `0` HTTP `5xx`** (Dashboard con datos reales, Maple Assistant con gate de confirmación y persistencia de `user_score = 9`, historial tras cerrar/reabrir, Ajustes con historial auditado `ACTION_EXECUTION`/`update_score`, backup de arranque visible y creación de backup manual `.sqlite`).
- **Métricas finales (binario `--release` con 85/85 rutas vs Node):**
  - Tamaño del binario `--release`: **11.96 MB** (vs **97.95 MB** backend Node: `0.68 MB` `dist` + `97.27 MB` `node_modules`).
  - Arranque en frío: **61.08 ms** vs `585.83 ms` Node (**9.6× más rápido**).
  - RAM RSS en reposo: **11.59 MB** vs `92.74 MB` Node (**8.0× menos RAM**); tras 800 reqs: **18.27 MB** vs `120.22 MB` Node (**6.6× menos RAM**).
  - Catálogo (`400 reqs @ c=10`): **1,756 RPS** (p50 `5.68 ms`, p95 `7.65 ms`, p99 `8.52 ms`) vs `686 RPS` Node (p50 `14.31 ms`, p95 `18.74 ms`, p99 `20.22 ms`) — **2.56× throughput**.
  - Dashboard cacheado (`400 reqs @ c=10`): **2,901 RPS** (p50 `3.25 ms`, p95 `4.80 ms`, p99 `6.07 ms`) vs `1,865 RPS` Node (p50 `5.09 ms`, p95 `8.60 ms`, p99 `11.41 ms`) — **1.56× throughput**.
  - Errores bajo carga: **0 / 800** en ambos servidores.
- **Cómo probar Electron en dev directamente con el backend Rust (sin tocar `app/desktop/`):**
  ```bash
  PORT=5000 ./rust/target/release/maplevault-backend
  npm run dev:frontend
  npm run dev:electron
  ```
- **Nota de compatibilidad encontrada:** En Node `intentPipeline.ts:445`, `"qué géneros me gustan"` llega correctamente a `RECALL_PREFERENCE`, mientras que `"qué recuerdas"` cae por substring en `recuerda` (`REMEMBER_PREFERENCE`). En Rust `nlp.rs` se evalúa `RECALL_PREFERENCE` primero, corrigiendo ese caso.
- **Siguientes fases listas:** **Fase 2** (shell Tauri v2 + POC de reproductor WebView2 con `adblock-rust` en Windows) y **Fase 3** (proveedores baratos Claude Haiku / Gemini Flash con *Tool Calling* + API keys en llavero del SO vía `keyring`).

---

## 11. Fase 2: Desktop Core en Rust + Shell Tauri v2 + Puente `window.electronAPI`

Implementada y verificada la base completa de escritorio Tauri v2 **sin modificar `app/backend/`, `app/frontend/` ni `app/desktop/`**:

- **Crates creados / ampliados:**
  - [rust/maplevault-player-poc/](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-player-poc): ampliado con las reglas completas de `filterRules.ts` (blacklist deduplicada de redes/trackers/anime-ads, 29 regex de URLs y whitelist de hosts legítimos incluyendo `zilla-networks.com` y `pixeldrain.com`), `PLAYER_USER_AGENT`, `ADBLOCK_CSS`/`ADBLOCK_JS` con guardias `:not(:has(...))` y `holdsMedia()`, [adblock_logger.rs](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-player-poc/src/adblock_logger.rs) (log acotado a 500 eventos + archivo diario + toggle/stats/reset), y [player_request.rs](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-player-poc/src/player_request.rs) (validación de URL/credenciales/modos/bounds).
  - [rust/maplevault-desktop-core/](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-desktop-core) (en `workspace.members` — compila y pasa tests en Linux sin GTK/WebKit2GTK):
    - [security.rs](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-desktop-core/src/security.rs): validación autoritativa `S8` (`validate_safe_local_path` con canonicalización y raíces permitidas + las 28 extensiones peligrosas y allowlist `http`/`https`).
    - [config.rs](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-desktop-core/src/config.rs): arranque embebido en proceso (`start_embedded_backend`) sobre `127.0.0.1:<puerto>`, token de sesión aleatorio de 32 bytes, backup automático + periódico 24h y apagado limpio.
    - [manga_offline.rs](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-desktop-core/src/manga_offline.rs): wrappers de los 4 canales IPC de manga offline.
    - [player_state.rs](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-desktop-core/src/player_state.rs): aislamiento `View`/`Window` de `Referer`, validación obligatoria de `Referer` en modo `direct`, bounds de fullscreen y estado compartido de `AdblockEngine`.
    - [tauri_bridge.js](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-desktop-core/src/tauri_bridge.js) y [bridge.rs](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-desktop-core/src/bridge.rs): fuente única de verdad que expone los **25 / 25 canales de `window.electronAPI`** sobre Tauri v2 `invoke` y añade `data-tauri-drag-region` automático a `.titlebar`.
  - [rust/maplevault-tauri/](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-tauri) (en `workspace.exclude` porque Fedora 45 no tiene `webkit2gtk4.1-devel`/`gtk3-devel`/`libsoup3-devel` instalados):
    - `Cargo.toml`, `build.rs`, `tauri.conf.json`, `capabilities/default.json` (privilegios mínimos), `resources/{player.html,player-renderer.js}` idénticos a Electron y [README.md](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-tauri/README.md).
    - `src/{main,lib,commands,player_webview}.rs`: 25 `#[tauri::command]`, tray del sistema, `CloseRequested` (`ask`/`minimize`/`quit`), hook **Windows WebView2** (`ICoreWebView2::AddWebResourceRequested` + `AddScriptToExecuteOnDocumentCreated` + `NewWindowRequested` + `SetUserAgent`) con `Referer` quirúrgico **solo** en `DOCUMENT` (`subFrame`), y degradación segura en Linux WebKitGTK.
- **Verificación ejecutada:**
  - **Tests Rust (`cargo test --workspace`):** **47 / 47 passing** (`37` `maplevault-backend` + `5` `maplevault-desktop-core` + `5` `maplevault-player-poc`, `0` warnings).
  - **Configs JSON Tauri (`tauri.conf.json` y `capabilities/default.json`):** válidas.
  - **E2E del puente real en Chrome headless** ([verify-rust-phase2-bridge.mjs](file:///home/alexander/Proyectos/MapleVault%20PC/scripts/verify-rust-phase2-bridge.mjs)): **OK — `0` `pageerror` y `0` HTTP `5xx`** (autenticación real de `api.ts` con `X-MapleVault-Token` vía `backend.getConfig()`, `TitleBar` + `data-tauri-drag-region`, `Ajustes` → `app_get_startup_settings`, conversión `Uint8Array` → array en `manga.saveArchive`, `player.open`/`attach`, `adblock.getStats`, y bloqueo cliente de `javascript:` y `.exe`/`.sh`).
- **Estado honesto de plataforma (requerimiento de salida antes de retirar Electron):**
  - En este Fedora Linux faltan `webkit2gtk4.1-devel`, `gtk3-devel`, `libsoup3-devel` y `libappindicator-gtk3-devel` para enlazar el binario `maplevault-tauri`.
  - La validación obligatoria en **Windows x64 WebView2** (`Voe`, `HLS/zilla-networks`, `Pixeldrain`, `MP4Upload`) sigue siendo el paso de cierre antes de retirar Electron.

---

## 12. Servidor MCP Nativo para Agentes + Fase 3 (Solo Claude Haiku / Gemini Flash, Sin Ollama, Aislamiento Estricto de Dominio)

### 12.1 Acceso MCP nativo sin capturas de pantalla (`rust/maplevault-mcp`)
Antes de esta fase, MapleVault solo exponía su API REST loopback (`127.0.0.1:5000`). Ahora incluye un **servidor MCP nativo en Rust** (`stdio` JSON-RPC 2.0, protocolo `2024-11-05`) en [rust/maplevault-mcp/](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-mcp), binario `--release` de **13 MB**, **cero dependencias Cargo nuevas**:

- **Dos modos de operación:**
  - **Adjunto a instancia viva:** `--url http://127.0.0.1:5000` + `MAPLEVAULT_API_TOKEN` (solo acepta loopback `127.0.0.1` / `localhost` / `::1`).
  - **Embebido autónomo:** `--embedded-db /ruta/a/database.sqlite` (levanta el backend Axum de 85 rutas en puerto loopback efímero y se apaga limpio al cerrar `stdin`). Se corrigieron 2 `println!` en [backup.rs](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-backend/src/backup.rs#L290-L310) a `eprintln!` para mantener `stdout` como JSON-RPC puro.
- **6 recursos MCP (`resources/read`):** `maplevault://system/health`, `maplevault://system/diagnostics`, `maplevault://chat/capabilities`, `maplevault://chat/actions/history`, `maplevault://backups/list`, `maplevault://settings` (redactado).
- **16 herramientas MCP (`tools/call`):** `system_diagnostics`, `library_list`, `library_get_anime`, `library_import_anime`, `user_list_get`, `manga_list`, `manga_providers`, `chat_send`, `chat_execute_action` (exige `confirmToken` de un solo uso), `chat_history`, `backup_list`, `backup_create`, `ai_settings_get`, `ai_settings_update`, `ai_settings_test` y `api_request` (bloquea `..`, `//`, URLs absolutas, `%2e%2e`/`%2f`/`%5c` y caracteres de control).
- **Redacción defensiva:** enmascara campos `apiKey`, `api_key`, `token` y `secret` en todas las salidas MCP. Ver [README.md](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-mcp/README.md) para snippets de configuración (Antigravity, Claude Code, Codex, Cursor).

### 12.2 Eliminación total de Ollama / IA local y configuración dual segura
Se eliminó por completo Ollama, `llama3.2` y los modelos locales en **Rust, React y el backend Node legacy** (cualquier intento de enviar `provider: "ollama"` devuelve HTTP `400`).

- **Solo 2 proveedores API económicos permitidos:**
  - `gemini_flash` (`gemini-2.5-flash-lite` recomendado / `gemini-2.5-flash`; endpoint fijo `https://generativelanguage.googleapis.com`; API key en header `x-goog-api-key`, nunca en query string).
  - `anthropic_haiku` (`claude-haiku-4-5` recomendado / `claude-3-5-haiku-latest`; endpoint fijo `https://api.anthropic.com`; API key en header `x-api-key` + `anthropic-version: 2023-06-01`, `cache_control: ephemeral` en `system` y última herramienta).
- **Almacenamiento seguro de claves ([secret_store.rs](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-backend/src/chatbot/secret_store.rs)):**
  - **Nunca** se persisten API keys en `database.sqlite`, `database.sqlite-wal`, `settings.json`, logs ni respuestas HTTP/MCP.
  - Linux: llavero cifrado del SO vía `secret-tool` (por `stdin`, nunca en `argv`).
  - Windows: cifrado DPAPI `CurrentUser` vía PowerShell (`ProtectedData::Protect/Unprotect` por `stdin` → `.ai_secrets_<provider>.dpapi`).
  - Respaldo: variables de entorno (`MAPLEVAULT_ANTHROPIC_API_KEY`/`ANTHROPIC_API_KEY`, `MAPLEVAULT_GEMINI_API_KEY`/`GEMINI_API_KEY`) o memoria acotada por directorio (modo test/headless).
- **UI actualizada:** [Settings.tsx](file:///home/alexander/Proyectos/MapleVault%20PC/app/frontend/src/pages/Settings.tsx) permite elegir proveedor/modelo, guardar/reemplazar/mostrar/eliminar la API key, ver el backend de almacenamiento (`hasApiKey`, `apiKeySource`, `configuredProviders`) y probar conectividad antes o después de guardar. [Sidebar.tsx](file:///home/alexander/Proyectos/MapleVault%20PC/app/frontend/src/components/layout/Sidebar.tsx) y [ChatPanel.tsx](file:///home/alexander/Proyectos/MapleVault%20PC/app/frontend/src/components/chatbot/ChatPanel.tsx) muestran dinámicamente el proveedor activo.

### 12.3 Aislamiento estricto de dominio MapleVault (4 capas)
1. **Capa 0 (`$0`, `<1 ms`):** regex determinista local ([nlp.rs](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-backend/src/chatbot/nlp.rs)) resuelve comandos claros sin llamar a APIs externas.
2. **Guardia determinista ([domain_guard.rs](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-backend/src/chatbot/domain_guard.rs), `$0`):** bloquea antes de cualquier llamada LLM los intentos de *prompt injection*, comandos de SO/archivos/shell/correo/SQL y temas claramente ajenos a MapleVault (`OUT_OF_SCOPE`, estado `REJECTED`).
3. **Tool calling obligatorio en API:** `tool_choice: { type: "any" }` en Claude Haiku y `toolConfig.functionCallingConfig.mode: "ANY"` en Gemini Flash con herramienta explícita `out_of_scope` y prompt estricto.
4. **Allow-list post-LLM + tokens de confirmación:** se rechaza cualquier texto libre del modelo (sin *passthrough* de `reply_hint`); solo se ejecutan herramientas de MapleVault vía `commands::handle_local_intent`, y las **11 acciones de escritura** siguen exigiendo `confirmToken` de un solo uso con payload inmutable. Auditoría y costo estimado USD se registran en `assistant_prompt_runs.model_response_parsed`.

### 12.4 Matriz de verificación ejecutada
| Suite | Resultado | Detalle clave |
|---|---|---|
| `cargo test --workspace` | **55 / 55 OK** (`0` warnings) | `43` backend + `5` desktop-core + `2` mcp + `5` player-poc |
| `cargo build --release -p maplevault-backend -p maplevault-mcp` | **OK** (`0` warnings) | `13M` `maplevault-backend`, `13M` `maplevault-mcp` |
| [verify-rust-phase3-and-mcp.mjs](file:///home/alexander/Proyectos/MapleVault%20PC/scripts/verify-rust-phase3-and-mcp.mjs) | **8 / 8 OK** | MCP stdio + `--embedded-db`, rechazo de `ollama`, Capa 0 `$0`, Haiku caching+`tool_choice`, Gemini header+`ANY`, bloqueo de inyección/off-topic/texto libre, 0 fugas en SQLite/WAL/logs |
| [verify-rust-hito1a-parity.mjs](file:///home/alexander/Proyectos/MapleVault%20PC/scripts/verify-rust-hito1a-parity.mjs) | **8 / 8 OK** | Incluye contrato `gemini_flash` y rechazo HTTP `400` de `ollama` |
| [verify-rust-hito1b-parity.mjs](file:///home/alexander/Proyectos/MapleVault%20PC/scripts/verify-rust-hito1b-parity.mjs) | **7 / 7 OK** | Sin regresiones |
| [verify-rust-hito1c-parity.mjs](file:///home/alexander/Proyectos/MapleVault%20PC/scripts/verify-rust-hito1c-parity.mjs) | **7 / 7 OK** | Sin regresiones |
| [verify-rust-fullstack-e2e.mjs](file:///home/alexander/Proyectos/MapleVault%20PC/scripts/verify-rust-fullstack-e2e.mjs) | **OK (`0` errores)** | Chrome headless + React Vite + Rust `--release`: UI Haiku/Gemini, cero Ollama, guardado seguro de clave y confirmación de chat |
| [verify-rust-phase2-bridge.mjs](file:///home/alexander/Proyectos/MapleVault%20PC/scripts/verify-rust-phase2-bridge.mjs) | **OK (`0` errores)** | Sin regresiones |
| `npm run typecheck && typecheck:frontend && lint:frontend` | **OK (exit `0`)** | 0 errores en desktop, backend y frontend |
| `npm run test:backend` (Node legacy) | **691 / 692 OK** | Único fallo preexistente en Linux: `translationRuntime.test.ts:122` (mock Windows `C:\tools\fake-libretranslate.cmd`) |

---

## 13. Compilación y Verificación Nativa Linux (`maplevault-tauri` en Fedora 45)

Tras instalar las librerías de desarrollo de sistema (`webkit2gtk4.1-devel`, `gtk3-devel`, `libsoup3-devel`, `librsvg2-devel`, `libappindicator-gtk3-devel`, `openssl-devel`, `patchelf`), la aplicación de escritorio **100% Rust (Tauri v2)** quedó compilada y verificada en vivo en Linux:

- **Cambios aplicados para soporte dual Linux + Windows:**
  - [security.rs](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-backend/src/security.rs#L17-L26): añadidos los orígenes nativos de Tauri (`tauri://localhost`, `http://tauri.localhost`, `https://tauri.localhost`) a `TRUSTED_HTTP_ORIGINS` + tests unitarios.
  - [Cargo.toml](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-tauri/Cargo.toml#L20): habilitadas features `image-png` e `image-ico` para icono de ventana y tray AppIndicator.
  - [tauri.conf.json](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-tauri/tauri.conf.json), [tauri.linux.conf.json](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-tauri/tauri.linux.conf.json) (`rpm`, `appimage`) y [tauri.windows.conf.json](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-tauri/tauri.windows.conf.json) (`nsis`, `msi`).
  - [commands.rs](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-tauri/src/commands.rs#L81-L103): `autostart` habilitado tanto en Linux (XDG) como en Windows.
  - [lib.rs](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-tauri/src/lib.rs#L84-L105): soporte opcional para `MAPLEVAULT_DATA_DIR` y `MAPLEVAULT_PORT` + log seguro en `stderr` (sin exponer token).
  - [player_webview.rs](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-tauri/src/player_webview.rs): resolución de `player.html` robusta en bundle y binario suelto, filtro `on_navigation` con `adblock-rust` + esquemas (`http`/`https`/`file`) en ambos SO, y corrección de `app.get_window("main")` para `add_child` en Tauri v2.
- **Binarios `--release` verificados (`0` errores, `0` warnings):**
  - `rust/maplevault-tauri/target/release/maplevault-tauri`: **35 MB** (compilado en `4m 31s`).

---

## 14. QA Live Linux (`maplevault-tauri`), Fuentes de Anime/Manga y Manga Multi-Fuente

Detalle completo y matrices en [LINUX_QA_AND_SOURCES_REPORT.md](LINUX_QA_AND_SOURCES_REPORT.md).

- **App nativa Linux verificada visualmente (0 pantalla blanca):** habilitado `custom-protocol` por defecto en `rust/maplevault-tauri/Cargo.toml`, `WEBKIT_DISABLE_DMABUF_RENDERER=1` en Linux y fondo oscuro inicial. Capturas reales vía `spectacle` inspeccionadas con `read_file` (`/tmp/mv-linux-phase1-active.png`, `/tmp/mv-linux-qa-active.png`, `/tmp/mv-linux-qa-fixed.png`), incluyendo corrección de contraste en badges (`Badge.tsx` / `AnimeCard.tsx`).
- **Anime (15 series variadas/al azar, 2010–2023):** **15 / 15 (100%)** cobertura combinada (`JKAnime` 15/15, `TioAnime` 14/15, `AnimeAV1` 12/15, `LatAnime` 5/15 en `627 ms` — nueva fuente ES Latino/Sub/Castellano —, `Gogoanime` 1/15, `AnimePahe` 0/15). Reproductor WebKitGTK endurecido con `initialization_script_for_all_frames` + `on_new_window(... Deny)` + 28 dominios nuevos; `4/4` embeds reales verificados con **0 popups**.
- **Manga multi-fuente:** corregido `403` de MangaDex (`User-Agent: MapleVault/1.0`), calidad máxima `data` por defecto en las 3 fuentes (`MangaDex` 697 KB PNG, `ZonaTMO` 359 KB WebP, `ShadeManga` 99 KB WebP), nueva tabla `manga_source_links` (21 tablas / 32 índices) y 5 endpoints (`/similar-sources`, `/link-source`, `/primary-source`, `DELETE /link-source/:source`, `/sync-chapters`). UI actualizada con filtro/etiquetas de fuente, acordeones desplegables por fuente, orden global real antes de paginar (`48`/página), lectura offline reparada y descarga por lotes secuencial (máx. 20 caps, pausa 600 ms, cancelar).
- **Verificación:** `55/55` tests Rust, `typecheck`/`typecheck:frontend`/`lint:frontend`/`build` exit `0`, y **todas** las suites live (`verify-rust-anime-sources-live`, `verify-rust-anime-embeds-adblock`, `verify-rust-manga-live`, `verify-rust-phase3-and-mcp`, `verify-rust-phase2-bridge`, `verify-rust-fullstack-e2e`, `verify-rust-linux-desktop`) en verde.
  - `rust/target/release/maplevault-backend`: **13 MB**.
  - `rust/target/release/maplevault-mcp`: **13 MB**.
- **Verificación en vivo:**
  - `cargo test --manifest-path rust/Cargo.toml --workspace`: **55 / 55 OK** (`0` warnings, incluyendo CORS Tauri).
  - `cargo check --manifest-path rust/maplevault-tauri/Cargo.toml`: **OK (`1.27s`, `0` warnings)**.
  - [verify-rust-linux-desktop.mjs](file:///home/alexander/Proyectos/MapleVault%20PC/scripts/verify-rust-linux-desktop.mjs): **4 / 4 OK** (ventana nativa viva + backend Axum embebido + HTTP `401` sin token + CORS Tauri `tauri://localhost` y `http://tauri.localhost` permitidos / `https://evil.example` bloqueado `403` + SQLite y backup automático creados + apagado limpio `SIGTERM`).
  - [verify-rust-phase3-and-mcp.mjs](file:///home/alexander/Proyectos/MapleVault%20PC/scripts/verify-rust-phase3-and-mcp.mjs): **8 / 8 OK** y [verify-rust-fullstack-e2e.mjs](file:///home/alexander/Proyectos/MapleVault%20PC/scripts/verify-rust-fullstack-e2e.mjs): **OK (`0` errores)**.
- **Documentación permanente creada en `docs/`:**
  - [RUST_DEV_GUIDE.md](file:///home/alexander/Proyectos/MapleVault%20PC/docs/RUST_DEV_GUIDE.md) — Memoria maestra de arquitectura, hitos, invariantes de seguridad y MCP.
  - [LINUX_BUILD_AND_TEST.md](file:///home/alexander/Proyectos/MapleVault%20PC/docs/LINUX_BUILD_AND_TEST.md) — Guía completa de compilación, ejecución y empaquetado Linux.
  - [WINDOWS_PORT_GUIDE.md](file:///home/alexander/Proyectos/MapleVault%20PC/docs/WINDOWS_PORT_GUIDE.md) — Guía y checklist obligatorio para cuando retomes la versión de Windows x64 WebView2 + DPAPI.

### 14.1 Actualización Ronda 2 (`2026-12-29`)
- **AdBlock nativo WebKitGTK:** `WebKitUserContentFilter` (`maplevault-adblock-v2`, regex compatible sin disyunciones `|`) + `set_javascript_can_open_windows_automatically(false)` + lista ampliada (`imasdk.googleapis.com`, `connatix.com`, `feafree.org`, `cleargreenvest.com`, `yfdpco8.com`, `mc.yandex.ru`, etc.) + bloqueo de hosts spam/muertos (`mixdroop.bz`, `luluvdoo.com`, `vgfplay.com`).
- **Anime 2014–2026 (no famosos) + *Nia Liston*:** matching seguro de títulos largos de novela ligera/`aka` en `identity.rs` + búsquedas paralelas en `providers.rs` + nueva fuente española **`MonosChinos`** (`vww.monoschinos2.net`). Resultado: **40 / 40 (100%)** combinado (**100% en cada año de 2014 a 2026**; *Nia Liston* PASS en AnimeAV1 y MonosChinos).
- **Portadas de manga y offline nativo:** todas las portadas firmadas vía `/manga/online/page-proxy` (almacenando URL HTTPS limpia en SQLite), **9 / 9 (`naturalWidth > 0`)**, **3 / 3** páginas `quality=data` y **3 / 3** descargas ZIP offline, más comando nativo `manga_download_chapter_offline` (26 comandos IPC).
- **Fluidez:** `MutationObserver` desconectado tras arranque, sin `backdrop-blur` animado, `content-visibility: auto`, `React.memo`, caché GET 30 s en `api.ts`, `connect_timeout(500 ms)` + backoff 60 s en LibreTranslate y caché `mtime` en `settings.json`. Detalles completos en [LINUX_QA_AND_SOURCES_REPORT.md](LINUX_QA_AND_SOURCES_REPORT.md#7-ronda-2--adblock-nativo-webkitgtk-fix-nia-liston-barrida-20142026-no-famosos-monoschinos-portadas-de-manga-y-fluidez).
