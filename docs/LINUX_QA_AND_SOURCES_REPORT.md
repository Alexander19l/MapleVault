# MapleVault — Informe de QA Live en Linux, Fuentes de Anime/Manga y Arquitectura Multi-Fuente

Fecha: `2026-12-28`  
Rama: `Dev`  
Plataforma probada: **Fedora Linux 45 x86_64 (KDE Plasma Wayland)** — Binario nativo Tauri v2 (`rust/maplevault-tauri/target/release/maplevault-tauri`) + Backend Rust (`maplevault-backend`).

---

## 1. Solución de la Pantalla Blanca en la App Nativa Linux (`maplevault-tauri`)

### Causa raíz verificada
1. **`custom-protocol` ausente en `rust/maplevault-tauri/Cargo.toml`**: Al compilar directamente con `cargo build --release` (sin `cargo tauri build`), Tauri v2 no activaba la feature `tauri/custom-protocol`, por lo que ignoraba `app/frontend/dist/` e intentaba conectar a `devUrl` (`http://127.0.0.1:5173`), mostrando una pantalla blanca.
2. **Compositing DMA-BUF en WebKitGTK 4.1 + Wayland**: Algunos drivers GPU/Wayland renderizan superficies en blanco sin `WEBKIT_DISABLE_DMABUF_RENDERER=1`.

### Correcciones aplicadas
- [`rust/maplevault-tauri/Cargo.toml`](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-tauri/Cargo.toml): añadido `[features] default = ["custom-protocol"]` y `custom-protocol = ["tauri/custom-protocol"]`.
- [`rust/maplevault-tauri/src/main.rs`](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-tauri/src/main.rs): se fija `WEBKIT_DISABLE_DMABUF_RENDERER=1` en Linux antes de inicializar GTK/Tauri si la variable no está definida.
- [`rust/maplevault-tauri/src/lib.rs`](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-tauri/src/lib.rs): fondo oscuro inicial `.background_color(Color(13, 15, 20, 255))` y traza `[MapleVault Desktop] Main window loaded: tauri://localhost/`.
- [`app/frontend/index.html`](file:///home/alexander/Proyectos/MapleVault%20PC/app/frontend/index.html) y [`rust/maplevault-tauri/tauri.conf.json`](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-tauri/tauri.conf.json): CSP alineada (`font-src 'self' data: https://fonts.gstatic.com`, `img-src 'self' data: blob: https: http:`).

### Evidencia visual real (capturas de escritorio Linux vía `spectacle`)
- Arranque limpio: `[MapleVault Desktop] Backend embebido listo` → `[MapleVault Desktop] Main window loaded: tauri://localhost/`.
- Dashboard inicial vacío: `/tmp/mv-linux-phase1-active.png` (UI oscura completa, `SQLite DB CONECTADO`).
- Dashboard poblado con datos reales de AniList (Frieren, Attack on Titan, ONE PIECE) y manga multi-fuente: `/tmp/mv-linux-qa-active.png` → tras corregir contraste de badges: **`/tmp/mv-linux-qa-fixed.png`**.

---

## 2. Fuentes de Anime — Matriz Live sobre 15 Series Variadas/al Azar

Se consultó AniList en vivo por **15 series variadas** (años **2010–2023**, distintos rangos de popularidad y géneros: *Mystery, Comedy, Action, Sci-Fi, Slice of Life*, incluyendo títulos menos populares como *Psychic Detective Yakumo* y *Detective Opera Milky Holmes*) mediante [`scripts/verify-rust-anime-sources-live.mjs`](file:///home/alexander/Proyectos/MapleVault%20PC/scripts/verify-rust-anime-sources-live.mjs).

### Cobertura combinada: **15 / 15 (100%)** con servidores reproducibles desde ≥ 1 fuente

| Fuente | Idioma | Tipo | Episodios | Servidores | Latencia media | Estabilidad | Notas y riesgos |
|---|---|---|---|---|---|---|---|
| **JKAnime** | ES (Sub) | HTML + AJAX + iframes `jkplayer` | **15 / 15 (100%)** | **15 / 15 (10–12/ep)** | `1195 ms` | **Alta** | Corregido `/buscar/{encoded}/`, matching estricto por título (`parse_jkanime_candidates`), conserva `mega.nz/embed/`, omite `mediafire.com/file/` y extrae `video[N]` (`JKPlayer`, `Desu`). |
| **TioAnime** | ES (Sub) | HTML + `var videos` | **14 / 15 (93%)** | **14 / 15 (6–9/ep)** | `1482 ms` | **Alta** | Añadido matching estricto `parse_tioanime_candidates` para evitar falsos positivos. |
| **AnimeAV1** | ES (Sub/Dub) | SvelteKit `__data.json` + HTML | **12 / 15 (80%)** | **12 / 15 (5–10/ep)** | `2483 ms` | **Alta** | Validación estricta de identidad (MAL ID/título/año). |
| **LatAnime** *(NUEVA)* | ES (Lat/Sub/Cast) | HTML + `data-player` base64 | **5 / 15 (33%)** | **5 / 15 (4–6/ep)** | **`627 ms`** | **Media** | Corregido selector `h3, h2` (antes `.seriedetails` duplicaba la etiqueta `"Latino"`) y `clean_latanime_title`. Cubre doblaje Latino y rescató *SK8 the Infinity* donde TioAnime falló. |
| **Gogoanime** | EN (Sub) | WordPress (`/?s=`) | `1 / 15 (7%)` | `1 / 15 (6/ep)` | `4366 ms` | **Baja (beta)** | Catálogo reducido en el espejo `gogoanime.by`. Se añadió búsqueda real y filtrado de trackers. |
| **AnimePahe** | EN (Sub) | WordPress + Sitemap | `0 / 15 (0%)` | `0 / 15 (0/ep)` | `8216 ms` | **Baja (beta)** | Sitemap pequeño (~745 entradas). Se limpiaron URLs de trackers (`googletagmanager.com`) en embeds `megaplay.buzz`. |

### Fuentes evaluadas y descartadas/marcadas (sin evadir Cloudflare/CAPTCHA)
| Fuente | Estado real verificado | Motivo |
|---|---|---|
| `animeonline.ninja` (`ww1`/`ww2`/`ww3`) | **Inaccesible (`ENOTFOUND`)** | Dominio DNS muerto. |
| `www3.animeflv.net` / `animeflv.net` | **Timeout (>9s)** | Sin respuesta confiable desde Linux; ruta conservada sin romper contratos. |
| `ww1.animeflv.vc` | **Parked / redirección** | Respuesta no contiene fichas reales de anime. |
| `www.anime-jl.net` | **Cloudflare / plantilla vacía** | Búsqueda devuelve filtros sin resultados útiles / `cf: true`. |
| `hianime.to` / `hianime.do` / `hianime.sx` / `hianime.mn` | **Timeout / dominio aparcado** | Sin listado real de episodios. |
| `vww.monoschinos2.net` | **Sin embeds extraíbles** | HTML `/ver/` no expone `data-player` ni iframes estáticos (encapsulado con `data-encrypt`). |
| `aniwaves.ru` | **Error TLS (`degraded`)** | Certificado TLS inválido (`UNABLE_TO_GET_ISSUER_CERT_LOCALLY`). |
| `aniwatch.co.at` | **404 (`degraded`)** | Ruta de búsqueda devuelve 404. |
| `animelatinohd.com` / `api.allanime.day` | **403 Cloudflare** | Reto anti-bot; no se evade. |

### Mejora UX en Anime
- Añadido **`LatAnime`** a [`EpisodeProviderSelect.tsx`](file:///home/alexander/Proyectos/MapleVault%20PC/app/frontend/src/components/anime/EpisodeProviderSelect.tsx).
- Añadidos botones de cambio rápido por fuente y **"Buscar automáticamente"** (cascada sobre fuentes activas) en [`AnimeDetailModal.tsx`](file:///home/alexander/Proyectos/MapleVault%20PC/app/frontend/src/components/AnimeDetailModal.tsx).
- Indicador visible `AdBlock · 0 Popups` en la barra del reproductor.

---

## 3. Reproductor Linux WebKitGTK — 0 Publicidad Intrusiva y 0 Popups

### Endurecimiento aplicado
- [`rust/maplevault-tauri/src/player_webview.rs`](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-tauri/src/player_webview.rs):
  - Migrado a `.initialization_script_for_all_frames(&script)` para inyectar `ADBLOCK_CSS` + `ADBLOCK_JS` dentro de **todos los iframes anidados de video**.
  - Añadido `.on_new_window(... NewWindowResponse::Deny)` en tanto ventana dedicada como vista embebida (bloqueo nativo de popups/popunders en WebKitGTK y WebView2).
- [`rust/maplevault-player-poc/src/adblock_engine.rs`](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-player-poc/src/adblock_engine.rs):
  - Añadidos 28 dominios publicitarios/popunder frecuentes en embeds de anime (`monetag`, `acscdn`, `dtscout`, `onclickalgo`, `highperformanceformat`, `profitablecpmrate`, `alwingulla`, `mgid`, `adskeeper`, etc.).
  - `ADBLOCK_JS` bloquea `window.open`, silencia `alert`/`confirm`/`prompt`, intercepta clics en `<a target="_blank">` externos/publicitarios y limpia overlays transparentes vía `MutationObserver` conservando el guard `!holdsMedia(el)` para nunca ocultar controles `<video>`.

### Verificación live en Chrome headless + CDP ([`scripts/verify-rust-anime-embeds-adblock.mjs`](file:///home/alexander/Proyectos/MapleVault%20PC/scripts/verify-rust-anime-embeds-adblock.mjs))
| Proveedor | Servidor | Anime | Popups | `window.open` bloqueado | Ads interceptados | Medio cargado |
|---|---|---|---|---|---|---|
| `animeav1` | `Voe` | *Tomo-chan Is a Girl!* | **0** | `true` | `1` | `true` (`172 KB`) |
| `tioanime` | `Mega` | *SPY x FAMILY Season 2* | **0** | `true` | `0` | `true` (`10.9 KB`) |
| `jkanime` | `Mega` | *SPY x FAMILY Season 2* | **0** | `true` | `0` | `true` (`10.9 KB`) |
| `latanime` | `filemoon` | *Tomo-chan Is a Girl!* | **0** | `true` | `0` | `true` (`1.1 KB`) |

---

## 4. Rediseño Completo de la Sección de Manga (Multi-Fuente + Calidad Máxima + Descargas por Lote)

### Correcciones críticas y pruebas en vivo ([`scripts/verify-rust-manga-live.mjs`](file:///home/alexander/Proyectos/MapleVault%20PC/scripts/verify-rust-manga-live.mjs))
- **MangaDex `403 Forbidden` resuelto**: se fijó `User-Agent: MapleVault/1.0` en las 6 peticiones de [`mangadex.rs`](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-backend/src/manga/mangadex.rs).
- **Calidad máxima (`data`) por defecto** en `mangadex.rs` (con fallback transparente a `data-saver` solo si no existe `data`), `zonatmo.rs`, `shademanga.rs`, `routes/manga.rs`, `api.ts` y `Manga.tsx`. Badge `Calidad máxima` visible en `MangaReader.tsx`.
- **Tope de capítulos subido** de `2,000` a `10,000` en `zonatmo.rs`, `shademanga.rs` y `save_manga_library` (antes ShadeManga devolvía lista vacía al superar 2,000).

| Fuente | Búsquedas probadas | Capítulos muestra | Calidad default | Proxy HMAC imagen real |
|---|---|---|---|---|
| **MangaDex** | *Berserk* (5), *Vinland Saga* (3), *Dungeon Meshi* (5) | `186` (*Boushoku no Berserk*) | **`data`** | `200 image/png` (**697 KB**) |
| **ZonaTMO** | *Frieren* (5), *Chainsaw Man* (3) | `148` (*Sousou no Frieren*) | **`data`** | `200 image/webp` (**359 KB**) |
| **ShadeManga** | *Solo* (5), *Frieren* (5) | `52` (*Futari Solo Camp*) / `147` (*Frieren*) | **`data`** | `200 image/webp` (**99 KB**) |

### Nuevas capacidades multi-fuente (SQLite + API + UI)
- **Nueva tabla SQLite idempotente** `manga_source_links` (+ índice `idx_manga_source_links_manga`): 21 tablas / 32 índices.
- **5 endpoints nuevos en [`routes/manga.rs`](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-backend/src/routes/manga.rs)**:
  - `GET /manga/:id/similar-sources` — detecta obras similares en otras fuentes (`shademanga: Sousou no Frieren` detectada al **85%** de similitud).
  - `POST /manga/:id/link-source` — asocia una fuente secundaria a la misma entrada de biblioteca y añade sus capítulos sin borrar los existentes (`+147 capítulos` verificados).
  - `PUT /manga/:id/primary-source` — prioriza qué fuente es principal.
  - `DELETE /manga/:id/link-source/:source` — desvincula una fuente secundaria (protege la última fuente).
  - `POST /manga/:id/sync-chapters` — sincroniza capítulos de todas las fuentes vinculadas.
- **Etiqueta de fuente** visible en cada tarjeta local (`MangaDex`, `ZonaTMO`, `ShadeManga`, más píldora `+N`) y selector/filtro por fuente directamente en la cabecera de Manga.
- **Acordeones desplegables por fuente** dentro de la ficha local (fuente principal primero y expandida por defecto; secundarias desplegables con acciones *Priorizar* y *Quitar*). Cada capítulo abre y descarga desde su propia fuente (`chapter.source`).
- **Corrección definitiva del orden Menor → Mayor / Mayor → Menor**: `sortChaptersGlobally` ordena **el arreglo completo antes de paginar** (`48` caps/página), dejando capítulos sin número (`S/N`) siempre al final para que en descendente el último capítulo real aparezca siempre primero. Incluye botones *Inicio / Anterior / Siguiente / Final* y rango real (`Mostrando 1–48 de N · Cap. X → Y`).
- **Lectura offline y descarga múltiple con límites seguros**:
  - Corregido `loadOfflinePage` (`offlineReaderSeries`) para funcionar tanto desde la pestaña Online como Local.
  - Refresco inmediato del badge `Descargado` tras `saveArchive`.
  - Descarga por lote con checkboxes (`Sel. página`, `Sel. pendientes`, `Limpiar`), **máximo 20 capítulos/lote**, ejecución **secuencial (1 a la vez)** + **pausa de 600 ms** entre capítulos, barra de progreso y botón **Cancelar**.
  - Descarga real verificada de capítulo completo en calidad `data`: **ZIP válido de `76,807,797 bytes`** (~73 MB).

---

## 5. Registro de Errores Encontrados por Sección y Correcciones

| Sección | Error detectado | Corrección aplicada y verificada |
|---|---|---|
| **Escritorio Linux (`maplevault-tauri`)** | Pantalla blanca al abrir el binario compilado con `cargo build --release` | Habilitada feature `custom-protocol` por defecto + `WEBKIT_DISABLE_DMABUF_RENDERER=1` + fondo oscuro. Verificado visualmente con `spectacle`. |
| **Inicio / Tarjetas (`Home.tsx`, `AnimeCard.tsx`, `Badge.tsx`)** | Warning `src=""` en `rec.cover_image` vacío; badges `VIENDO` / `COMPLETADO` con poco contraste sobre portadas claras | Guard condicional para `<img>` en `Home.tsx`; fondos oscuros `bg-*-950/90` con bordes definidos y `backdrop-blur-md` en `Badge.tsx` y `AnimeCard.tsx`. Verificado en `/tmp/mv-linux-qa-fixed.png`. |
| **Anime (`providers.rs`, `external_providers.rs`)** | `JKAnime` usaba `/buscar?q=` roto y convertía `mega.nz/embed/` a `/file/`; `LatAnime` capturaba `.seriedetails` duplicando `"Latino"` (`0/15`); `TioAnime` devolvía el primer link sin validar título; `parse_wordpress_servers` incluía `googletagmanager.com` | Corregidos todos los selectores/URLs y validaciones de identidad. Resultado: **15/15 (100%) cobertura combinada**, `LatAnime` subió de `0/15` a `5/15` (`627 ms`). |
| **Reproductor (`player_webview.rs`, `adblock_engine.rs`)** | El script AdBlock solo se inyectaba en el documento raíz y faltaba `on_new_window` nativo en Linux WebKitGTK | Migrado a `initialization_script_for_all_frames` + `on_new_window(... Deny)` + 28 dominios nuevos y `MutationObserver`. `4/4` embeds con **0 popups**. |
| **Manga (`mangadex.rs`, `routes/manga.rs`, `Manga.tsx`)** | MangaDex devolvía `403` con UA Chrome; calidad fija en `data-saver`; `loadOfflinePage` fallaba desde tab Online; badge offline no se refrescaba; `ShadeManga` devolvía `[]` si >2,000 caps; orden descendente confundía paginación/`S/N`; sin vinculación multi-fuente ni descarga por lote | Corregidos todos los puntos y verificados en vivo con `verify-rust-manga-live.mjs` (**6/6 checks OK**). |

---

## 6. Suites de Verificación Ejecutadas

| Suite | Resultado |
|---|---|
| `cargo test --workspace --manifest-path rust/Cargo.toml` | **PASS** (`43` backend + `5` desktop-core + `2` mcp + `5` player-poc = **55/55**) |
| `npm run typecheck && npm run typecheck:frontend && npm run lint:frontend` | **PASS** (exit `0`) |
| `npm --prefix app/frontend run build` | **PASS** (`dist/` construido en `955 ms`) |
| `cargo build --release` (`maplevault-backend`, `maplevault-mcp`, `maplevault-tauri`) | **PASS** (`0` errores) |
| `scripts/verify-rust-anime-sources-live.mjs` (15 animes variados) | **PASS** (**15/15 = 100%** cobertura combinada) |
| `scripts/verify-rust-anime-embeds-adblock.mjs` (4 embeds reales) | **PASS** (**0 popups**, `window.open` bloqueado, `media=true`) |
| `scripts/verify-rust-manga-live.mjs` (MangaDex + ZonaTMO + ShadeManga) | **PASS** (**6/6 checks**, `quality=data`, proxy `image/*`, multi-fuente, ZIP 76.8 MB) |
| `scripts/verify-rust-phase3-and-mcp.mjs` | **PASS** (**8/8 checks**) |
| `scripts/verify-rust-phase2-bridge.mjs` | **PASS** (`0` errores) |
| `scripts/verify-rust-fullstack-e2e.mjs` (Chrome real + React + Rust) | **PASS** (`0` errores) |
| `scripts/verify-rust-linux-desktop.mjs` (`maplevault-tauri` nativo) | **PASS** (**4/4 checks**) |
| Captura real de ventana nativa Linux (`spectacle` + `read_file`) | **PASS** (`/tmp/mv-linux-phase1-active.png`, `/tmp/mv-linux-qa-active.png`, `/tmp/mv-linux-qa-fixed.png`) |

---

## 7. Ronda 2 — AdBlock Nativo WebKitGTK, Fix Nia Liston, Barrida 2014–2026 (No Famosos), MonosChinos, Portadas de Manga y Fluidez

Fecha: `2026-12-29`

### 7.1 AdBlock nativo a nivel de red en Linux (`WebKitUserContentFilter`)
- **Causa raíz encontrada:** en Linux WebKitGTK 4.1, `install_platform_protection` era un *no-op* y faltaban dominios reales de anuncios de video/VAST/spam detectados en embeds (`imasdk.googleapis.com`, `connatix.com`, `feafree.org`, `ad.turn.com`, `static.ads-twitter.com`, `cleargreenvest.com`, `yfdpco8.com`, `mc.yandex.ru`, `top-fwz1.mail.ru`, `outbrain.com`, `pubfuture.com`, `vdo.ai`, `anyclip.com`, `jwpltx.com`, `2mdn.net`, `fundingchoicesmessages.google.com`, `adsco.re`, etc.).
- **Solución aplicada:**
  - [`rust/maplevault-player-poc/src/adblock_engine.rs`](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-player-poc/src/adblock_engine.rs): lista `AD_DOMAIN_BLACKLIST` ampliada (sin bloquear el mirror de video `brittanytotalunder.com`), `ADBLOCK_JS` endurecido (`HTMLScriptElement.src`, `HTMLIFrameElement.src`, `fetch`, `XMLHttpRequest`, eliminación de overlays click-hijacker invisibles con guard `!holdsMedia` y `MutationObserver` con debounce), y nueva función `build_webkit_content_blocker_json()` compatible con el compilador de reglas de WebKitGTK (sin `(?i)` ni disyunciones `|`).
  - [`rust/maplevault-tauri/src/player_webview.rs`](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-tauri/src/player_webview.rs) + [`lib.rs`](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-tauri/src/lib.rs): `set_javascript_can_open_windows_automatically(false)` + compilación/carga nativa de `WebKitUserContentFilter` (`maplevault-adblock-v2`) vía `webkit2gtk-sys 3.1.0` + `glib`/`gio-sys 0.22`, precompilado al iniciar la app bajo `<data_dir>/webkit_filters`.
  - [`rust/maplevault-backend/src/episodes/playback.rs`](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-backend/src/episodes/playback.rs) y [`external_providers.rs`](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-backend/src/episodes/external_providers.rs): filtrados hosts muertos/spam (`mixdroop.bz`, `luluvdoo.com`, `vgfplay.com`, `gn1r5n.org`, `myvidplay.com`) y reordenada prioridad (`Mega` → `JKPlayer`/`Desu` → `Okru` → `MP4Upload`/`YourUpload`/`PDrain` → `HLS` → `Streamwish`/`Filemoon`/`Vidhide` → `Voe` → `1fichier`).
  - **Verificación live (`verify-rust-anime-embeds-adblock.mjs`):** `animeav1 (MP4Upload)` y `monoschinos (mp4upload)` sobre *Kyouran Reijou Nia Liston* → **`popups=0`, `openBlocked=true`, `adReqBlocked=0`, `media=true`**.

### 7.2 Fix de *Nia Liston* y cobertura 2014–2026 con series NO famosas (**40 / 40 = 100%**)
- **Causa raíz de *Nia Liston* (`AniList 206949`, `MAL 63382`, 2026):** en AnimeAV1 el título completo de novela ligera tiene 14 palabras frente a 4 en AniList, por lo que `identity.rs` devolvía `0.0` (`candidate_coverage < 0.95`) antes de consultar `malId` o `aka`.
- **Correcciones:**
  - [`identity.rs`](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-backend/src/scraping/identity.rs): añadido `alt_titles` a `ProviderMediaIdentity`, matching seguro por prefijo de título/dos puntos (manteniendo rechazo estricto de temporadas distintas, OVAs, películas, especiales y spin-offs).
  - [`providers.rs`](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-backend/src/scraping/providers.rs): extracción de `aka`, búsquedas en paralelo (`JoinSet`), consultas por prefijo corto y fallback de `≥ 2` tokens para verificación exacta por `malId`.
  - [`routes/episodes.rs`](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-backend/src/routes/episodes.rs): caché en memoria de 5 min para listas de episodios.
  - **Nueva fuente ES — `MonosChinos` (`https://vww.monoschinos2.net`)**: implementada en [`external_providers.rs`](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-backend/src/episodes/external_providers.rs) (`POST /ajax_pagination` con `Origin`/`Referer`/`data-encrypt`), expuesta en [`EpisodeProviderSelect.tsx`](file:///home/alexander/Proyectos/MapleVault%20PC/app/frontend/src/components/anime/EpisodeProviderSelect.tsx) y [`AnimeDetailModal.tsx`](file:///home/alexander/Proyectos/MapleVault%20PC/app/frontend/src/components/AnimeDetailModal.tsx). Rescató los **5 / 5** títulos que AnimeAV1 no tenía (*Isuca*, *Prince of Stride: Alternative*, *Shichisei no Subaru*, *Gunjou no Magmell*, *Kabukichou Sherlock*) y **Nia Liston** (6 embeds).
  - **Nota DNS local:** durante la barrida, `jkanime.net`, `tioanime.com`, `latanime.org` y `www3.animeflv.net` devolvieron `ENOTFOUND` en este entorno Linux; se mantienen sin romper contratos.

Resultados de [`scripts/verify-rust-anime-multiyear-2014-2026.mjs`](file:///home/alexander/Proyectos/MapleVault%20PC/scripts/verify-rust-anime-multiyear-2014-2026.mjs) (3 series TV **no famosas** fuera del Top 50 por cada año `2014..=2026` + **Nia Liston** = **40 títulos**):

| Año / Objetivo | Hits combinados | Cobertura |
|---|---|---|
| **Nia Liston (2026)** | `animeav1(12)`, `monoschinos(12)` | **PASS (ambas)** |
| 2014 | 3 / 3 | **100%** |
| 2015 | 3 / 3 | **100%** |
| 2016 | 3 / 3 | **100%** |
| 2017 | 3 / 3 | **100%** |
| 2018 | 3 / 3 | **100%** |
| 2019 | 3 / 3 | **100%** |
| 2020 | 3 / 3 | **100%** |
| 2021 | 3 / 3 | **100%** |
| 2022 | 3 / 3 | **100%** |
| 2023 | 3 / 3 | **100%** |
| 2024 | 3 / 3 | **100%** |
| 2025 | 3 / 3 | **100%** |
| 2026 | 4 / 4 | **100%** |
| **Total combinado** | **40 / 40** (`animeav1` 35/40 `1210 ms`, `monoschinos` 35/40 `1258 ms`) | **100%** |

### 7.3 Portadas de Manga visibles (`9 / 9`) y descarga offline nativa en Rust
- **Causa raíz de portadas invisibles:** `uploads.mangadex.org` devuelve `403 Bot challenge` al `User-Agent` de navegador y `200 OK` a `MapleVault/1.0`.
- **Correcciones:**
  - [`manga_proxy.rs`](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-backend/src/manga_proxy.rs): `PROXY_TTL_MS` ampliado a 12 h y `extract_original_url_from_proxy()` para que `save_manga_library` guarde siempre la URL HTTPS limpia y permanente en SQLite (verificado en `/tmp/mv-linux-qa-v2/database.sqlite`).
  - [`routes/manga.rs`](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-backend/src/routes/manga.rs): todas las portadas (`online_search`, `online_recent`, `online_details`, `list_local_manga`, `get_local_manga`, `get_similar_sources`) se firman vía `/manga/online/page-proxy` con `Cache-Control: private, max-age=3600`, además de caché de 5 min para `online_recent` y `online_tags`.
  - [`zonatmo.rs`](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-backend/src/manga/zonatmo.rs): extracción de portadas desde `img[src]`, `img[data-src]`, `img[data-original]` y `.thumbnail[data-bg]`/`style`.
  - **Descarga offline sin congelar la UI:** nuevo comando Tauri `manga_download_chapter_offline` (26 comandos IPC totales) que descarga el ZIP directo en Rust (`spawn_blocking`) evitando serializar decenas de MB con `Array.from(uint8Array)` por JSON IPC.
- **Verificación live ([`scripts/verify-rust-manga-visual-and-offline.mjs`](file:///home/alexander/Proyectos/MapleVault%20PC/scripts/verify-rust-manga-visual-and-offline.mjs), Chrome headless real):**
  - Portadas cargadas (`complete && naturalWidth > 0`): **9 / 9 (100%)** (`3` MangaDex, `3` ZonaTMO, `3` ShadeManga).
  - Páginas en calidad máxima (`quality=data`): **3 / 3** (`1128×1600`, `850×1174`, `885×1250`).
  - Descarga y extracción real ZIP offline: **3 / 3** (MangaDex `27 MB` / `53` imgs, ZonaTMO `6 MB` / `32` imgs, ShadeManga `2.7 MB` / `50` imgs).

### 7.4 Optimizaciones de fluidez y rendimiento (Linux WebKitGTK)
- [`tauri_bridge.js`](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-desktop-core/src/tauri_bridge.js): `MutationObserver` con debounce que marca ambas barras (`.titlebar`: `TitleBar` y `Topbar`) y se desconecta tras el arranque (4 s).
- [`index.css`](file:///home/alexander/Proyectos/MapleVault%20PC/app/frontend/src/index.css), [`Modal.tsx`](file:///home/alexander/Proyectos/MapleVault%20PC/app/frontend/src/components/ui/Modal.tsx), [`TitleBar.tsx`](file:///home/alexander/Proyectos/MapleVault%20PC/app/frontend/src/components/TitleBar.tsx), [`AnimeCard.tsx`](file:///home/alexander/Proyectos/MapleVault%20PC/app/frontend/src/components/anime/AnimeCard.tsx), [`ChapterListItem.tsx`](file:///home/alexander/Proyectos/MapleVault%20PC/app/frontend/src/components/manga/ChapterListItem.tsx): eliminado `backdrop-filter`/blur animado en compositing por software, añadidas `.maple-card-virt` (`content-visibility: auto`), `decoding="async"`, transiciones `140 ms` y `React.memo`.
- [`api.ts`](file:///home/alexander/Proyectos/MapleVault%20PC/app/frontend/src/services/api.ts): caché GET en memoria de 30 s con invalidación automática en mutaciones (`POST`/`PUT`/`DELETE`).
- [`lib.rs`](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-backend/src/lib.rs), [`translation.rs`](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-backend/src/translation.rs), [`settings.rs`](file:///home/alexander/Proyectos/MapleVault%20PC/rust/maplevault-backend/src/settings.rs): `connect_timeout(500 ms)` en `no_redirect_http_client`, backoff de 60 s en LibreTranslate tanto en errores como timeouts, y caché por `mtime` en `load_settings`.

### 7.5 Captura visual nativa y suite de verificación Ronda 2
- Captura real `/tmp/mv-linux-qa-v2-desktop.png` inspeccionada con `read_file`: UI oscura nítida, **Nia Liston**, **Sousou no Frieren** y **Shingeki no Kyojin** renderizados correctamente con portadas reales y badges de alto contraste.
- `cargo test --workspace`: **57/57 OK** (`44` backend + `5` desktop-core + `2` mcp + `6` player-poc).
- `typecheck`, `typecheck:frontend`, `lint:frontend`, `build` (`610 ms`): exit `0`.
- `verify-rust-anime-multiyear-2014-2026.mjs`: **40 / 40 (100%)**, **Nia Liston PASS en AnimeAV1 y MonosChinos**.
- `verify-rust-anime-embeds-adblock.mjs`: **PASS (0 popups)**.
- `verify-rust-manga-visual-and-offline.mjs`: **9 / 9 portadas, 3 / 3 páginas `data`, 3 / 3 ZIP offline**.
- `verify-rust-manga-live.mjs` (**6/6**), `verify-rust-phase2-bridge.mjs` (**0 errores**), `verify-rust-phase3-and-mcp.mjs` (**8/8**), `verify-rust-fullstack-e2e.mjs` (**0 errores**), `verify-rust-linux-desktop.mjs` (**4/4**).
