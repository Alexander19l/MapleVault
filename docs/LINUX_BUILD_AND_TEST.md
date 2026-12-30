# MapleVault — Guía de Compilación y Pruebas en Linux

Manual paso a paso para compilar, ejecutar y empaquetar **MapleVault 100% en Rust (Tauri v2)** en Linux. Probado primero en **Fedora 45 x86_64**.

---

## 1. Requisitos del Sistema

### Fedora (validado en Fedora 45)
```bash
sudo dnf install -y \
  webkit2gtk4.1-devel \
  gtk3-devel \
  libsoup3-devel \
  librsvg2-devel \
  libappindicator-gtk3-devel \
  openssl-devel \
  patchelf
```

### Ubuntu / Debian (equivalente)
```bash
sudo apt update && sudo apt install -y \
  libwebkit2gtk-4.1-dev \
  libgtk-3-dev \
  libsoup-3.0-dev \
  librsvg2-dev \
  libayatana-appindicator3-dev \
  libssl-dev \
  patchelf \
  build-essential
```

### Arch Linux (equivalente)
```bash
sudo pacman -S --needed \
  webkit2gtk-4.1 \
  gtk3 \
  libsoup3 \
  librsvg \
  libappindicator-gtk3 \
  openssl \
  patchelf
```

Herramientas base:
- `rustc` / `cargo` (toolchain estable; verificado con `1.100.0`).
- Node.js `v22+` y `npm`.
- Opcional (solo para generar instaladores `.rpm` / `.AppImage`): `cargo install tauri-cli --version "^2" --locked`.
- Opcional para guardar API keys en el llavero cifrado del escritorio Linux: `secret-tool` (paquete `libsecret`).

---

## 2. Compilar Todo para Linux (Paso a Paso)

### 2.1 Construir el frontend React actualizado (sin Ollama, UI Haiku/Gemini)
```bash
npm --prefix app/frontend run build
```
Esto genera `app/frontend/dist/`, que `maplevault-tauri` embebe en el binario final.

### 2.2 Ejecutar tests del workspace Rust (backend, desktop-core, mcp, player-poc)
```bash
cargo test --manifest-path rust/Cargo.toml --workspace
```

### 2.3 Compilar binarios de soporte en `--release` (`maplevault-backend` y `maplevault-mcp`)
```bash
cargo build --manifest-path rust/Cargo.toml --release -p maplevault-backend -p maplevault-mcp
```

### 2.4 Compilar la app de escritorio nativa Linux (`maplevault-tauri`)
```bash
# Verificación rápida
cargo check --manifest-path rust/maplevault-tauri/Cargo.toml

# Binario release nativo Linux
cargo build --release --manifest-path rust/maplevault-tauri/Cargo.toml
```
Salida: `rust/maplevault-tauri/target/release/maplevault-tauri` (**35 MB** verificados en Fedora 45 x86_64; incluye backend Axum de 85 rutas + SQLite + `adblock-rust` + UI React embebida, sin Node.js ni Electron).

### 2.5 (Opcional) Generar paquetes `.rpm` y `.AppImage`
Si instalaste `tauri-cli`:
```bash
cd rust/maplevault-tauri
cargo tauri build --config tauri.linux.conf.json
```

---

## 3. Cómo Ejecutar la App Nativa en Linux

### Uso normal
```bash
./rust/maplevault-tauri/target/release/maplevault-tauri
```
- `custom-protocol` está habilitado por defecto en `rust/maplevault-tauri/Cargo.toml` para embeber `app/frontend/dist/` directamente (evitando pantalla blanca al compilar con `cargo build --release`).
- En Linux, `main.rs` fija automáticamente `WEBKIT_DISABLE_DMABUF_RENDERER=1` (si no se definió antes) para evitar superficies en blanco bajo Wayland/KDE.
- Guarda `database.sqlite`, `settings.json`, `backups/` y `logs/` en el directorio de datos de usuario XDG (`~/.local/share/com.maplevault.desktop/`).

### Pruebas aisladas (sin tocar tu base real)
Variables soportadas por `maplevault-tauri`:
- `MAPLEVAULT_DATA_DIR=/tmp/mi-prueba-mv` — redirige SQLite, backups y logs.
- `MAPLEVAULT_PORT=5055` — fija puerto loopback del backend embebido (por defecto efímero `0`).
- `MAPLEVAULT_DISABLE_OS_KEYRING=1` — evita tocar el llavero del sistema durante tests automatizados.

---

## 4. Verificación Automatizada Completa en Linux

```bash
node scripts/verify-rust-linux-desktop.mjs
node scripts/verify-rust-anime-sources-live.mjs
node scripts/verify-rust-anime-embeds-adblock.mjs
node scripts/verify-rust-manga-live.mjs
node scripts/verify-rust-phase3-and-mcp.mjs
node scripts/verify-rust-hito1a-parity.mjs
node scripts/verify-rust-hito1b-parity.mjs
node scripts/verify-rust-hito1c-parity.mjs
node scripts/verify-rust-fullstack-e2e.mjs
node scripts/verify-rust-phase2-bridge.mjs
```

---

## 5. Diferencia Conocida Linux vs Windows (Reproductor WebKitGTK)
- En **Linux (WebKitGTK 4.1)**: el reproductor activa `set_javascript_can_open_windows_automatically(false)`, filtro nativo C++ **`WebKitUserContentFilter` (`maplevault-adblock-v2`)** precompilado al inicio bajo `<data_dir>/webkit_filters` (sin disyunciones `|` ni `(?i)`), `on_new_window(... Deny)`, bloqueo `adblock-rust` en navegación (`on_navigation`), filtro de esquemas (`http`/`https`/`file`), `ADBLOCK_CSS`/`ADBLOCK_JS` en todos los iframes (`fetch`/`XHR`/`script.src`/`iframe.src`/click-hijackers) y `PLAYER_USER_AGENT`. Solo la reescritura quirúrgica de `Referer` por `subFrame` queda exclusiva de Windows WebView2.
- En **Windows (WebView2)**: se activa el hook nativo completo (`ICoreWebView2::AddWebResourceRequested` + `NewWindowRequested` + `Referer` solo en `subFrame`). Ver [WINDOWS_PORT_GUIDE.md](WINDOWS_PORT_GUIDE.md).
