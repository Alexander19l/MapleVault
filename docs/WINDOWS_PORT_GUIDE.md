# MapleVault — Guía de Port y Validación en Windows x64

Esta guía guarda exactamente qué hacer cuando cambies a **Windows** para compilar y certificar la versión de Windows (`.exe` / NSIS / MSI) con **WebView2** y **DPAPI**, dejando listas ambas versiones (Linux y Windows).

---

## 1. Requisitos en Windows x64

1. **Microsoft Visual Studio Build Tools** (carga *"Desarrollo para el escritorio con C++"* / MSVC + Windows SDK).
2. **Rust toolchain MSVC** (`rustup default stable-x86_64-pc-windows-msvc`).
3. **Node.js v22+** y `npm`.
4. **WebView2 Runtime** (preinstalado en Windows 11; disponible en Windows 10 desde Microsoft).
5. **Tauri CLI v2** (para generar instaladores `.exe` NSIS y `.msi`):
   ```powershell
   cargo install tauri-cli --version "^2" --locked
   ```

---

## 2. Pasos de Compilación en Windows (PowerShell)

Desde la raíz del repo (rama `Dev`):

```powershell
# 1. Instalar dependencias y compilar frontend actualizado
npm install
npm --prefix app/frontend run build

# 2. Verificar tests del workspace Rust (backend, desktop-core, mcp, player-poc)
cargo test --manifest-path rust/Cargo.toml --workspace

# 3. Compilar backend y servidor MCP nativos
cargo build --manifest-path rust/Cargo.toml --release -p maplevault-backend -p maplevault-mcp

# 4. Verificar compilación del shell Tauri v2 + hooks Windows WebView2
cargo check --manifest-path rust/maplevault-tauri/Cargo.toml

# 5. Compilar ejecutable e instaladores NSIS / MSI de Windows
cd rust/maplevault-tauri
cargo tauri build --config tauri.windows.conf.json
```

Salidas esperadas:
- Ejecutable portable/release: `rust/maplevault-tauri/target/release/maplevault-tauri.exe`
- Instaladores: `rust/maplevault-tauri/target/release/bundle/nsis/` y `bundle/msi/`
- Servidor MCP para agentes en Windows: `rust/target/release/maplevault-mcp.exe`

---

## 3. Checklist Obligatorio en Windows Antes de Retirar Electron

### A. Reproductor WebView2 (`ICoreWebView2`) — Criterio Principal
Validar en `rust/maplevault-tauri/src/player_webview.rs` (`#[cfg(windows)]`):
- [ ] **Compilación de `webview2-com` + `windows`** sin errores ni warnings de firmas COM.
- [ ] **Voe** (embed + bloqueo de popups/ads en `AddWebResourceRequested` + `NewWindowRequested`).
- [ ] **HLS / `zilla-networks.com`** (confirmar que `Referer` **NO** se sobre-escribe en `XHR`/`Fetch`/`Media` para no romper segmentos CDN).
- [ ] **Pixeldrain** (reproducción fluida + whitelist).
- [ ] **MP4Upload** (`Referer` quirúrgico en `DOCUMENT` / `subFrame` y stream estable).
- [ ] **Adblock stats/log** en tiempo real y toggle on/off desde la UI.

### B. Almacenamiento Seguro Windows DPAPI (`secret_store.rs`)
- [ ] Guardar API key de **Gemini Flash** y **Claude Haiku** desde *Ajustes*.
- [ ] Confirmar que se crea `%APPDATA%\com.maplevault.desktop\.ai_secrets_<provider>.dpapi` (texto cifrado Base64, **sin** texto plano).
- [ ] Confirmar que `database.sqlite`, `database.sqlite-wal`, `settings.json` y logs **no** contienen la clave.
- [ ] Cerrar y reabrir la app → confirmar que el estado sigue mostrando *"Clave guardada · Windows DPAPI"* y *"Probar Conexión"* funciona.
- [ ] Pulsar *"Eliminar clave"* → confirmar borrado del archivo `.dpapi`.

### C. Integración de Escritorio Windows
- [ ] Barra de título personalizada sin bordes (`decorations(false)`), minimizar/maximizar/cerrar y arrastre (`data-tauri-drag-region`).
- [ ] Bandeja del sistema (*system tray*), menú abrir/cerrar y `CloseBehavior` (`ask` / `minimize` / `quit`).
- [ ] Inicio automático (`autostart`) en versión instalada (no en modo debug).
- [ ] Descarga y lectura de capítulos de manga offline + botón *"Abrir carpeta de mangas"* + guardia `S8` rechazando rutas fuera de raíces permitidas y extensiones peligrosas (`.exe`, `.bat`, `.ps1`, etc.).
- [ ] Instalación y desinstalación/actualización con NSIS/MSI preservando `database.sqlite` y `backups/`.

### D. Verificación MCP y Chatbot en Windows
- [ ] Probar `rust/target/release/maplevault-mcp.exe --embedded-db <ruta>` con un agente (o `node scripts/verify-rust-phase3-and-mcp.mjs`).
- [ ] Confirmar rechazo de `ollama`, Capa 0 `$0`, bloqueo de inyección/off-topic (`domain_guard`) y `confirmToken` obligatorio en las 11 acciones de escritura.

---

## 4. Notas Rápidas para Cuando Retomes en Windows
1. Asegúrate de hacer `git pull` en la rama `Dev` (o copiar cambios locales si aún no se han commiteado).
2. Revisa primero [RUST_DEV_GUIDE.md](RUST_DEV_GUIDE.md) para ver el estado exacto de los 5 crates y los scripts de prueba.
3. Si `webview2-com` o `windows` reportan alguna diferencia menor de versión de API al compilar por primera vez en Windows, corrige solo el bloque `#[cfg(windows)]` en `rust/maplevault-tauri/src/player_webview.rs` sin tocar `on_navigation` (compartido con Linux).
4. Cuando ambas versiones (Linux y Windows) pasen su checklist, puedes activar el workflow dual en GitHub Actions (`ubuntu-latest` + `windows-latest`) para publicar artefactos de ambos sistemas automáticamente.
