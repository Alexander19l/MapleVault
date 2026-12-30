<div align="center">

<img src="app/desktop/assets/icon.png" width="96" alt="MapleVault" />

# MapleVault

**Tu biblioteca personal de anime y manga, 100% local — ahora refactorizada en Rust + Tauri v2.**

[![Versión Linux](https://img.shields.io/badge/Linux-v2.0.0--linux.1-6d28d9?style=for-the-badge&logo=linux&logoColor=white)](https://github.com/Alexander19l/MapleVault/releases)
[![Stack Rust](https://img.shields.io/badge/Rust-Tauri%20v2%20%2B%20Axum-ea580c?style=for-the-badge&logo=rust&logoColor=white)](docs/RUST_DEV_GUIDE.md)

</div>

---

## ¿Qué es MapleVault?

MapleVault es una aplicación de escritorio nativa y privada para organizar, descubrir, seguir, leer y reproducir tu biblioteca de anime y manga desde tu equipo. **Toda la base de datos SQLite vive localmente**, sin cuentas obligatorias, sin anuncios intrusivos y sin depender de Electron ni Node.js en tiempo de ejecución.

---

## Novedades de la refactorización a Rust (`v2.0.0-linux.1`)

- **App nativa 100% Rust (Tauri v2 + Axum + SQLite):** binario único de escritorio (`~38 MB`) con backend HTTP embebido (`85` rutas), autenticación por token de sesión (`X-MapleVault-Token`), backups automáticos con `VACUUM INTO` y soporte nativo Linux (WebKitGTK 4.1) y Windows (WebView2).
- **AdBlock nativo en capítulos (Linux WebKitGTK 4.1):**
  - Filtro C++ nativo **`WebKitUserContentFilter`** (`maplevault-adblock-v2`) compilado al arrancar.
  - Bloqueo nativo de popups (`set_javascript_can_open_windows_automatically(false)` y `on_new_window` en modo `Deny`).
  - Inyección de `ADBLOCK_CSS` + `ADBLOCK_JS` en **todos los iframes**, interceptando `script.src`, `iframe.src`, `fetch`, `XHR`, overlays click-hijacker invisibles y dominios VAST/IMA/spam (`imasdk.googleapis.com`, `connatix.com`, `feafree.org`, `cleargreenvest.com`, `yfdpco8.com`, `mc.yandex.ru`, etc.).
  - Filtrado automático de servidores muertos o spam (`mixdroop.bz`, `luluvdoo.com`, `vgfplay.com`) y prioridad inteligente (`Mega` → `JKPlayer`/`Desu` → `Okru` → `MP4Upload`/`YourUpload`/`PDrain` → `HLS` → `Streamwish`/`Filemoon`/`Vidhide` → `Voe`).
- **Más fuentes de anime y validación estricta de identidad:**
  - Fuentes en español: **`AnimeAV1`**, **`MonosChinos`** (`vww.monoschinos2.net`), **`LatAnime`**, **`TioAnime`**, **`JKAnime`**, **`AnimeFLV`**.
  - Fuentes en inglés (beta): **`Gogoanime`**, **`AnimePahe`**, **`Aniwaves`**, **`Aniwatch`**.
  - Matching mejorado con `MAL ID`, títulos alternativos (`aka`), prefijos de títulos largos de novela ligera (verificado con *Kyouran Reijou Nia Liston*), búsquedas en paralelo y caché de listas de episodios (`5 min`).
  - Cobertura verificada en vivo **40/40 (100%)** en series TV **no famosas** de **2014 a 2026** (combinando `AnimeAV1` + `MonosChinos`, `100%` en cada año).
- **Sección de Manga multi-fuente y lectura offline:**
  - Proveedores aislados: **`MangaDex`** (principal), **`ZonaTMO`** y **`ShadeManga`**.
  - Portadas firmadas mediante proxy HMAC (`/manga/online/page-proxy`) con **9/9 (`naturalWidth > 0`)** verificadas en navegador real, mientras SQLite guarda siempre la URL HTTPS limpia y permanente.
  - Calidad máxima **`data`** por defecto (con fallback seguro a `data-saver` si no existe `data`).
  - Etiqueta de fuente en biblioteca, filtro por proveedor, detección y vinculación de obras similares entre fuentes (`manga_source_links`), acordeones desplegables por fuente y orden global real (`Menor → Mayor` / `Mayor → Menor`) antes de paginar (`48` caps/página).
  - Descargas múltiples secuenciales (máx. `20` caps/lote, pausa de `600 ms`, botón cancelar) y nuevo comando nativo Rust **`manga_download_chapter_offline`** que guarda y extrae ZIPs directo a disco sin congelar la interfaz.
- **Maple Assistant sin Ollama (Capa 0 + Claude Haiku / Gemini Flash):**
  - Eliminado por completo Ollama e IA local.
  - **Capa 0 local (`$0`, `<1 ms`):** comandos claros se resuelven con regex determinista sin llamar a APIs externas.
  - **Doble proveedor API económico:** **Claude Haiku** o **Gemini Flash**, con claves guardadas en el llavero cifrado del SO (`secret-tool` en Linux / DPAPI en Windows — nunca en SQLite, `settings.json` ni logs).
  - Aislamiento estricto al dominio de MapleVault (4 capas) y **token de confirmación de un solo uso** para las **11 acciones de escritura**.
- **Servidor MCP nativo (`maplevault-mcp`):** `23` herramientas y `5` recursos para depurar y operar MapleVault sin capturas de pantalla.
- **Fluidez y rendimiento en escritorio:** eliminado `backdrop-filter`/blur animado bajo WebKitGTK, añadidos `content-visibility: auto`, `decoding="async"`, `React.memo`, `MutationObserver` con desconexión tras el arranque, caché GET en memoria (`30 s`) con invalidación en mutaciones, `connect_timeout(500 ms)` + backoff de `60 s` en traducción y caché por `mtime` en `settings.json`.

---

## Instalación en Linux (`v2.0.0-linux.1`)

Descarga los instaladores desde **[Releases](https://github.com/Alexander19l/MapleVault/releases)**.

### Opción A — Fedora / RHEL (`.rpm`)
```bash
sudo dnf install ./MapleVault-2.0.0-1.x86_64.rpm
maplevault
```

### Opción B — Cualquier distro Linux x86_64 (`.tar.gz`)
Instala las dependencias del sistema si aún no las tienes:
- **Ubuntu / Debian:** `sudo apt install libwebkit2gtk-4.1-0 libgtk-3-0 libsoup-3.0-0 librsvg2-2 libayatana-appindicator3-1`
- **Arch Linux:** `sudo pacman -S webkit2gtk-4.1 gtk3 libsoup3 librsvg libappindicator-gtk3`
- **Fedora:** `sudo dnf install webkit2gtk4.1 gtk3 libsoup3 librsvg2 libappindicator-gtk3`

Luego extrae e instala:
```bash
tar -xzf MapleVault-Linux-x86_64-v2.0.0-linux.1.tar.gz
cd MapleVault-Linux-x86_64-v2.0.0-linux.1
./install.sh
maplevault
```

Para desinstalar la versión portable (conservando tus datos en `~/.local/share/com.maplevault.desktop/`):
```bash
./uninstall.sh
```

> Puedes verificar integridad con `sha256sum -c SHA256SUMS.txt`.

---

## Funcionalidades del programa

| Sección | Qué puedes hacer |
|---|---|
| **Inicio** | Resumen de colección, viendo, pendientes, vistos, favoritos, temporada actual y añadidos recientes. |
| **Catálogo** | Filtros por título, año, temporada, género, estado, tipo, puntuación y ordenamiento. |
| **Temporadas** | Explorar y seguir temporadas de anime. |
| **Mi Lista** | Estados personales (`viendo`, `pendiente`, `completado`, `pausado`, `abandonado`), favoritos, notas y progreso. |
| **Buscar Online** | Importación normalizada desde AniList hacia tu base local. |
| **Panel de Anime** | Seguimiento de episodios vistos, selector de fuente con cambio rápido, **Buscar automáticamente** en cascada y reproductor protegido con AdBlock. |
| **Manga** | Búsqueda online en `MangaDex`, `ZonaTMO` y `ShadeManga`; biblioteca local con etiquetas de fuente; vinculación de fuentes similares; lector modo página/continuo en calidad máxima (`data`); descargas por lote y lectura offline. |
| **Recomendaciones** | Sugerencias locales basadas en tu historial y gustos. |
| **Scraping** | Gestión de trabajos y estado de fuentes. |
| **Ajustes** | Tema, comportamiento al cerrar, inicio automático, proveedor/API key segura (`Claude Haiku` / `Gemini Flash`), historial de acciones, backups y restauración atómica SQLite, traducción opcional. |
| **Maple Assistant** | Chat integrado con consultas `$0` locales, tool calling económico y confirmación por token para cualquier cambio. |

---

## Todas las órdenes de desarrollo, compilación y pruebas

### Requisitos para compilar en Linux
```bash
sudo dnf install -y webkit2gtk4.1-devel gtk3-devel libsoup3-devel librsvg2-devel libappindicator-gtk3-devel openssl-devel patchelf rpm-build
```
*(Requiere `rustc`/`cargo` estable y Node.js `v22+`.)*

### Compilar y ejecutar
```bash
# 1. Construir interfaz React embebida
npm --prefix app/frontend run build

# 2. Compilar backend y servidor MCP en release
cargo build --manifest-path rust/Cargo.toml --release -p maplevault-backend -p maplevault-mcp

# 3. Compilar aplicación de escritorio nativa (Tauri v2)
cargo build --release --manifest-path rust/maplevault-tauri/Cargo.toml

# 4. Ejecutar en entorno aislado (sin tocar tu base real)
MAPLEVAULT_DATA_DIR=/tmp/maplevault-dev ./rust/maplevault-tauri/target/release/maplevault-tauri

# 5. Generar instaladores Linux (.rpm + .tar.gz + SHA256SUMS.txt)
./scripts/build-linux-installer.sh
```

### Variables de entorno útiles
- `MAPLEVAULT_DATA_DIR`: ruta alternativa para `database.sqlite`, `settings.json`, `backups/`, `logs/` y `webkit_filters/`.
- `MAPLEVAULT_PORT`: puerto fijo para el backend loopback (por defecto efímero `0`).
- `MAPLEVAULT_DISABLE_OS_KEYRING=1`: desactiva acceso al llavero del SO en pruebas automatizadas.
- `MAPLEVAULT_ANTHROPIC_API_KEY` / `ANTHROPIC_API_KEY`: clave opcional para Claude Haiku.
- `MAPLEVAULT_GEMINI_API_KEY` / `GEMINI_API_KEY`: clave opcional para Gemini Flash.

### Pruebas y verificación
```bash
# Pruebas unitarias del workspace Rust (57/57)
cargo test --workspace --manifest-path rust/Cargo.toml

# Validación TypeScript, ESLint y build frontend
npm run typecheck && npm run typecheck:frontend && npm run lint:frontend && npm --prefix app/frontend run build

# Suites en vivo y extremo a extremo
node scripts/verify-rust-linux-desktop.mjs
node scripts/verify-rust-phase2-bridge.mjs
node scripts/verify-rust-phase3-and-mcp.mjs
node scripts/verify-rust-fullstack-e2e.mjs
node scripts/verify-rust-anime-multiyear-2014-2026.mjs
node scripts/verify-rust-anime-embeds-adblock.mjs
node scripts/verify-rust-manga-visual-and-offline.mjs
node scripts/verify-rust-manga-live.mjs
```

### Servidor MCP (`maplevault-mcp`)
```bash
./rust/target/release/maplevault-mcp --embedded-db /ruta/a/database.sqlite
```

---

## Estructura del repositorio

```text
MapleVault/
├── rust/
│   ├── maplevault-backend/       # API Axum (85 rutas), SQLite, scraping, manga, asistente
│   ├── maplevault-desktop-core/  # Puente IPC Tauri, seguridad S8, reproductor y offline
│   ├── maplevault-player-poc/    # Motor adblock-rust y generador WebKitUserContentFilter
│   ├── maplevault-mcp/           # Servidor MCP nativo (23 tools + 5 recursos)
│   └── maplevault-tauri/         # Shell de escritorio Tauri v2 (Linux WebKitGTK / Windows WebView2)
├── app/
│   ├── frontend/                 # Interfaz React + Vite + Tailwind
│   ├── backend/                  # Backend Node legado (sin Ollama)
│   └── desktop/                  # Activos y shell legado
├── docs/                         # Guías, reportes QA Linux y hoja de ruta Windows
└── scripts/                      # Empaquetador Linux y scripts de verificación en vivo
```

---

## Documentación técnica

- [Guía de compilación y pruebas en Linux](docs/LINUX_BUILD_AND_TEST.md)
- [Reporte de QA en vivo, fuentes y rendimiento](docs/LINUX_QA_AND_SOURCES_REPORT.md)
- [Guía de desarrollo Rust y MCP](docs/RUST_DEV_GUIDE.md)
- [Evaluación completa de la migración a Rust](docs/RUST_MIGRATION_EVALUATION.md)
- [Guía de portabilidad a Windows WebView2](docs/WINDOWS_PORT_GUIDE.md)
