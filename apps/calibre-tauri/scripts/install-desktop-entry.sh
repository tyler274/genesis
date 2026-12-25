#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
APP_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
REPO_ROOT="$(cd "${APP_ROOT}/../.." && pwd)"

APP_ID="moe.dabney.calibrers"
ICON_NAME="${APP_ID}-round"
EXEC_BIN="${REPO_ROOT}/apps/calibre-tauri/src-tauri/target/release/calibre-tauri"
ICON_SRC_DIR="${APP_ROOT}/src-tauri/icons"

APPS_DIR="${HOME}/.local/share/applications"
HICOLOR_DIR="${HOME}/.local/share/icons/hicolor"
DESKTOP_FILE="${APPS_DIR}/${APP_ID}.desktop"

if [[ ! -f "${ICON_SRC_DIR}/32x32.png" || ! -f "${ICON_SRC_DIR}/128x128.png" || ! -f "${ICON_SRC_DIR}/128x128@2x.png" ]]; then
  echo "error: expected PNG icons under ${ICON_SRC_DIR}" >&2
  exit 1
fi

install -d -m 755 "${APPS_DIR}" \
  "${HICOLOR_DIR}/32x32/apps" \
  "${HICOLOR_DIR}/128x128/apps" \
  "${HICOLOR_DIR}/256x256/apps"

install -m 644 "${ICON_SRC_DIR}/32x32.png" "${HICOLOR_DIR}/32x32/apps/${APP_ID}.png"
install -m 644 "${ICON_SRC_DIR}/128x128.png" "${HICOLOR_DIR}/128x128/apps/${APP_ID}.png"
install -m 644 "${ICON_SRC_DIR}/128x128@2x.png" "${HICOLOR_DIR}/256x256/apps/${APP_ID}.png"
install -m 644 "${ICON_SRC_DIR}/32x32.png" "${HICOLOR_DIR}/32x32/apps/${ICON_NAME}.png"
install -m 644 "${ICON_SRC_DIR}/128x128.png" "${HICOLOR_DIR}/128x128/apps/${ICON_NAME}.png"
install -m 644 "${ICON_SRC_DIR}/128x128@2x.png" "${HICOLOR_DIR}/256x256/apps/${ICON_NAME}.png"
if [[ -f "${ICON_SRC_DIR}/icon.png" ]]; then
  install -d -m 755 "${HICOLOR_DIR}/512x512/apps"
  install -m 644 "${ICON_SRC_DIR}/icon.png" "${HICOLOR_DIR}/512x512/apps/${APP_ID}.png"
  install -m 644 "${ICON_SRC_DIR}/icon.png" "${HICOLOR_DIR}/512x512/apps/${ICON_NAME}.png"
fi

cat > "${DESKTOP_FILE}" <<EOF
[Desktop Entry]
Type=Application
Version=1.0
Name=Genesis: As I've Written
GenericName=E-Book Library & Audiobook Studio
Comment=Pure-Rust e-book library, synchronized read-along player, and AI audiobook studio
Exec=${EXEC_BIN} %U
Icon=${ICON_NAME}
Terminal=false
Categories=Office;Utility;AudioVideo;
Keywords=ebook;epub;audiobook;reader;library;calibre;tts;
StartupNotify=true
StartupWMClass=${APP_ID}
MimeType=application/epub+zip;application/pdf;application/x-mobipocket-ebook;application/vnd.amazon.ebook;application/x-fictionbook+xml;application/x-cbz;application/x-cbr;text/plain;audio/mp4;audio/x-m4b;audio/mpeg;audio/flac;audio/ogg;audio/wav;
EOF
chmod 644 "${DESKTOP_FILE}"

if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "${APPS_DIR}" >/dev/null 2>&1 || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -f -t "${HICOLOR_DIR}" >/dev/null 2>&1 || true
fi
if command -v kbuildsycoca6 >/dev/null 2>&1; then
  kbuildsycoca6 --noincremental >/dev/null 2>&1 || true
fi

echo "Installed desktop entry: ${DESKTOP_FILE}"
if [[ -f "${ICON_SRC_DIR}/icon.png" ]]; then
  echo "Installed icons under:   ${HICOLOR_DIR}/{32x32,128x128,256x256,512x512}/apps/${APP_ID}.png"
else
  echo "Installed icons under:   ${HICOLOR_DIR}/{32x32,128x128,256x256}/apps/${APP_ID}.png"
fi
