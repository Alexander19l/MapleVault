# MapleVault Tauri v2 Shell (Fase 2)

Este crate envuelve el backend completo en Rust (`maplevault-backend` — 85/85 rutas HTTP), el motor de protección/adblock nativo (`maplevault-player-poc`) y la lógica compartida de escritorio (`maplevault-desktop-core`), reutilizando `app/frontend/dist` **sin modificar React** gracias al puente `window.electronAPI` ([tauri_bridge.js](../maplevault-desktop-core/src/tauri_bridge.js)).

> Está en `exclude` dentro de `rust/Cargo.toml` para que `cargo test --workspace` compile limpio en entornos Linux sin cabeceras de desarrollo GTK/WebKit2GTK.

## Compilación en Windows x64 (Objetivo Principal — WebView2)

Requisitos:
- Rust MSVC (`x86_64-pc-windows-msvc`)
- Visual Studio Build Tools (C++ workload)
- Microsoft Edge WebView2 Runtime (incluido en Windows 11)
- `@tauri-apps/cli` (`cargo install tauri-cli` o `npx tauri`)

```powershell
cd rust/maplevault-tauri
cargo tauri build
```

### Checklist obligatorio antes de retirar Electron
Validar reproducción real en Windows limpio sobre:
1. **Voe (`window`):** redirect a espejo + botón fullscreen nativo (`allow="fullscreen *"`).
2. **HLS / `zilla-networks.com` (`window`):** `Referer` inyectado **solo** en `DOCUMENT` (`subFrame`), nunca en `XHR`/`Fetch`/`Media`.
3. **Pixeldrain (`direct-window`):** navegación directa con cabecera `Referer`.
4. **MP4Upload (`inline`):** `Webview` hijo sincronizado con `ResizeObserver` y adblock activo.

## Compilación en Fedora Linux (Desarrollo)

Instalar dependencias del sistema:
```bash
sudo dnf install webkit2gtk4.1-devel gtk3-devel libsoup3-devel libappindicator-gtk3-devel
cd rust/maplevault-tauri
cargo tauri dev
```

*Limitación conocida en Linux:* WebKitGTK 4.1 no expone un hook equivalente a `ICoreWebView2::AddWebResourceRequested` para reescribir `Referer` por `subFrame` HTTPS externo. El backend Rust + frontend React funcionan al 100%, y el bloqueo básico CSS/JS/popups se mantiene activo.
