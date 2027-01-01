#!/usr/bin/env bash
set -euo pipefail

VERSION="2.0.0"
RPM_RELEASE="${RPM_RELEASE:-2}"
RELEASE_TAG="${RELEASE_TAG:-v2.0.0-linux.2}"
REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DIST_DIR="${REPO_ROOT}/dist-linux"
BIN_PATH="${REPO_ROOT}/rust/maplevault-tauri/target/release/maplevault-tauri"
RES_HTML="${REPO_ROOT}/rust/maplevault-tauri/resources/player.html"
RES_JS="${REPO_ROOT}/rust/maplevault-tauri/resources/player-renderer.js"
ICON_PNG="${REPO_ROOT}/app/desktop/assets/icon.png"

for required in "${BIN_PATH}" "${RES_HTML}" "${RES_JS}" "${ICON_PNG}"; do
  if [[ ! -f "${required}" ]]; then
    echo "ERROR: falta archivo requerido: ${required}" >&2
    exit 1
  fi
done

rm -rf "${DIST_DIR}"
mkdir -p "${DIST_DIR}"

DESKTOP_CONTENT="[Desktop Entry]
Name=MapleVault
Comment=Biblioteca local de anime y manga con reproductor protegido y lector offline
GenericName=Biblioteca de Anime y Manga
Exec=/opt/maplevault/maplevault-tauri
Icon=/opt/maplevault/maplevault.png
Terminal=false
Type=Application
StartupNotify=true
Categories=AudioVideo;Video;Utility;
StartupWMClass=maplevault-tauri
"

# 1. Paquete nativo RPM (Fedora / RHEL)
RPM_TOP="$(mktemp -d /tmp/mv-rpmbuild-XXXXXX)"
trap 'rm -rf "${RPM_TOP}" "${TAR_STAGE:-}"' EXIT
mkdir -p "${RPM_TOP}"/{BUILD,RPMS,SOURCES,SPECS,SRPMS}

cat > "${RPM_TOP}/SPECS/maplevault.spec" <<EOF
%global debug_package %{nil}
%define _build_id_links none

Name:           MapleVault
Version:        ${VERSION}
Release:        ${RPM_RELEASE}
Summary:        Biblioteca local de anime y manga (Edicion Rust + Tauri v2)
License:        Proprietary
BuildArch:      x86_64
Requires:       webkit2gtk4.1, gtk3, libsoup3, librsvg2

%description
MapleVault v${VERSION} (${RELEASE_TAG}): aplicacion de escritorio nativa 100% en Rust
(Tauri v2 + Axum + SQLite embebido) con AdBlock nativo WebKitGTK, multiples fuentes
de anime y manga, lector offline y Maple Assistant con Claude Haiku / Gemini Flash.

%install
mkdir -p %{buildroot}/opt/maplevault/resources
mkdir -p %{buildroot}/usr/bin
mkdir -p %{buildroot}/usr/share/icons/hicolor/512x512/apps
mkdir -p %{buildroot}/usr/share/applications

install -m 0755 "${BIN_PATH}" %{buildroot}/opt/maplevault/maplevault-tauri
install -m 0644 "${RES_HTML}" %{buildroot}/opt/maplevault/resources/player.html
install -m 0644 "${RES_JS}" %{buildroot}/opt/maplevault/resources/player-renderer.js
install -m 0644 "${ICON_PNG}" %{buildroot}/opt/maplevault/maplevault.png
ln -sf /opt/maplevault/maplevault-tauri %{buildroot}/usr/bin/maplevault
install -m 0644 "${ICON_PNG}" %{buildroot}/usr/share/icons/hicolor/512x512/apps/maplevault.png
cat > %{buildroot}/usr/share/applications/maplevault-tauri.desktop <<'DESKTOP'
${DESKTOP_CONTENT}DESKTOP

%files
/opt/maplevault/maplevault-tauri
/opt/maplevault/maplevault.png
/opt/maplevault/resources/player.html
/opt/maplevault/resources/player-renderer.js
/usr/bin/maplevault
/usr/share/icons/hicolor/512x512/apps/maplevault.png
/usr/share/applications/maplevault-tauri.desktop
EOF

rpmbuild --define "_topdir ${RPM_TOP}" -bb "${RPM_TOP}/SPECS/maplevault.spec"
RPM_OUT="$(find "${RPM_TOP}/RPMS" -name '*.rpm' | head -n 1)"
if [[ -z "${RPM_OUT}" ]]; then
  echo "ERROR: rpmbuild no genero ningun .rpm" >&2
  exit 1
fi
cp "${RPM_OUT}" "${DIST_DIR}/MapleVault-${VERSION}-${RPM_RELEASE}.x86_64.rpm"

# 2. Instalador portable universal Linux (.tar.gz + install.sh + uninstall.sh)
TAR_STAGE="$(mktemp -d /tmp/mv-tarstage-XXXXXX)"
PKG_NAME="MapleVault-Linux-x86_64-${RELEASE_TAG}"
PKG_DIR="${TAR_STAGE}/${PKG_NAME}"
mkdir -p "${PKG_DIR}/resources"

install -m 0755 "${BIN_PATH}" "${PKG_DIR}/maplevault-tauri"
install -m 0644 "${RES_HTML}" "${PKG_DIR}/resources/player.html"
install -m 0644 "${RES_JS}" "${PKG_DIR}/resources/player-renderer.js"
install -m 0644 "${ICON_PNG}" "${PKG_DIR}/maplevault.png"

cat > "${PKG_DIR}/install.sh" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
APP_DIR="${HOME}/.local/opt/maplevault"
BIN_DIR="${HOME}/.local/bin"
ICON_DIR="${HOME}/.local/share/icons/hicolor/512x512/apps"
DESKTOP_DIR="${HOME}/.local/share/applications"

if command -v ldd >/dev/null 2>&1; then
  MISSING="$(ldd "${SCRIPT_DIR}/maplevault-tauri" | awk '/not found/ {print $1}' || true)"
  if [[ -n "${MISSING}" ]]; then
    echo "AVISO: faltan librerias del sistema para ejecutar MapleVault:" >&2
    echo "${MISSING}" >&2
    echo "En Fedora: sudo dnf install webkit2gtk4.1 gtk3 libsoup3 librsvg2 libappindicator-gtk3" >&2
    echo "En Ubuntu/Debian: sudo apt install libwebkit2gtk-4.1-0 libgtk-3-0 libsoup-3.0-0 librsvg2-2 libayatana-appindicator3-1" >&2
  fi
fi

mkdir -p "${APP_DIR}/resources" "${BIN_DIR}" "${ICON_DIR}" "${DESKTOP_DIR}"
install -m 0755 "${SCRIPT_DIR}/maplevault-tauri" "${APP_DIR}/maplevault-tauri"
install -m 0644 "${SCRIPT_DIR}/resources/player.html" "${APP_DIR}/resources/player.html"
install -m 0644 "${SCRIPT_DIR}/resources/player-renderer.js" "${APP_DIR}/resources/player-renderer.js"
install -m 0644 "${SCRIPT_DIR}/maplevault.png" "${APP_DIR}/maplevault.png"
install -m 0644 "${SCRIPT_DIR}/maplevault.png" "${ICON_DIR}/maplevault.png"
ln -sf "${APP_DIR}/maplevault-tauri" "${BIN_DIR}/maplevault"
rm -f "${DESKTOP_DIR}/maplevault.desktop"

cat > "${DESKTOP_DIR}/maplevault-tauri.desktop" <<DESKTOP
[Desktop Entry]
Name=MapleVault
Comment=Biblioteca local de anime y manga con reproductor protegido y lector offline
GenericName=Biblioteca de Anime y Manga
Exec=${APP_DIR}/maplevault-tauri
Icon=${APP_DIR}/maplevault.png
Terminal=false
Type=Application
StartupNotify=true
Categories=AudioVideo;Video;Utility;
StartupWMClass=maplevault-tauri
DESKTOP

command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "${DESKTOP_DIR}" >/dev/null 2>&1 || true

echo "MapleVault instalado en ${APP_DIR}"
echo "Ejecutable disponible en: ${BIN_DIR}/maplevault"
EOF

cat > "${PKG_DIR}/uninstall.sh" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail

rm -rf "${HOME}/.local/opt/maplevault"
rm -f "${HOME}/.local/bin/maplevault"
rm -f "${HOME}/.local/share/applications/maplevault-tauri.desktop"
rm -f "${HOME}/.local/share/applications/maplevault.desktop"
rm -f "${HOME}/.local/share/icons/hicolor/512x512/apps/maplevault.png"
rm -f "${HOME}/.local/share/icons/hicolor/256x256/apps/maplevault.png"
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "${HOME}/.local/share/applications" >/dev/null 2>&1 || true

echo "MapleVault desinstalado. Tus datos locales se conservaron en ~/.local/share/com.maplevault.desktop/"
EOF

chmod +x "${PKG_DIR}/install.sh" "${PKG_DIR}/uninstall.sh"
tar -C "${TAR_STAGE}" -czf "${DIST_DIR}/${PKG_NAME}.tar.gz" "${PKG_NAME}"

# 3. Checksums SHA-256
(
  cd "${DIST_DIR}"
  sha256sum "MapleVault-${VERSION}-${RPM_RELEASE}.x86_64.rpm" "${PKG_NAME}.tar.gz" > SHA256SUMS.txt
)

echo "Instaladores generados en ${DIST_DIR}:"
ls -lh "${DIST_DIR}"
cat "${DIST_DIR}/SHA256SUMS.txt"
