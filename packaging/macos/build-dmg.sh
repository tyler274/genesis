#!/usr/bin/env bash
set -euo pipefail

# Build a macOS .app bundle and compressed .dmg disk image for calibre-rs.
# Produces: target/packages/Calibre-RS-<version>-<arch>.dmg

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"

ARCH="${MACOS_ARCH:-arm64}"
SKIP_BUILD=0
CODESIGN_IDENTITY="${CODESIGN_IDENTITY:-}"

for arg in "$@"; do
  case "$arg" in
    --skip-build)
      SKIP_BUILD=1
      ;;
    --arch=*)
      ARCH="${arg#--arch=}"
      ;;
    -h|--help)
      echo "Usage: $0 [--skip-build] [--arch=arm64|x86_64|universal]"
      exit 0
      ;;
    *)
      echo "Unknown argument: $arg" >&2
      exit 1
      ;;
  esac
done

VERSION="$(awk -F'"' '
  /^\[workspace\.package\]/ { in_ws=1; next }
  /^\[/ { in_ws=0 }
  in_ws && /^version[[:space:]]*=/ { print $2; exit }
' "${REPO_ROOT}/Cargo.toml")"

if [ -z "${VERSION}" ]; then
  echo "Failed to read workspace version from Cargo.toml" >&2
  exit 1
fi

BINS=(
  calibredb-rs
  ebook-convert-rs
  audiobook-rs
  calibre-server-rs
  calibre-migrate-rs
)

build_target() {
  local target="$1"
  echo "==> Building release binaries for ${target}"
  (cd "${REPO_ROOT}" && cargo build --release --locked --target "${target}" \
    -p calibre-cli \
    -p calibre-server \
    -p calibre-devices)
}

if [ "${SKIP_BUILD}" -eq 0 ]; then
  case "${ARCH}" in
    arm64)
      build_target "aarch64-apple-darwin"
      ;;
    x86_64)
      build_target "x86_64-apple-darwin"
      ;;
    universal)
      build_target "aarch64-apple-darwin"
      build_target "x86_64-apple-darwin"
      ;;
    *)
      echo "Unsupported macOS arch: ${ARCH}" >&2
      exit 1
      ;;
  esac
fi

WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/calibre-rs-dmg.XXXXXX")"
trap 'rm -rf "${WORK_DIR}"' EXIT

APP_DIR="${WORK_DIR}/Calibre-RS.app"
CONTENTS_DIR="${APP_DIR}/Contents"
MACOS_DIR="${CONTENTS_DIR}/MacOS"
RESOURCES_DIR="${CONTENTS_DIR}/Resources"
OUT_DIR="${REPO_ROOT}/target/packages"

mkdir -p "${MACOS_DIR}" "${RESOURCES_DIR}/web" "${OUT_DIR}"

for bin in "${BINS[@]}"; do
  case "${ARCH}" in
    arm64)
      install -m 0755 "${REPO_ROOT}/target/aarch64-apple-darwin/release/${bin}" "${MACOS_DIR}/${bin}"
      ;;
    x86_64)
      install -m 0755 "${REPO_ROOT}/target/x86_64-apple-darwin/release/${bin}" "${MACOS_DIR}/${bin}"
      ;;
    universal)
      lipo -create -output "${MACOS_DIR}/${bin}" \
        "${REPO_ROOT}/target/aarch64-apple-darwin/release/${bin}" \
        "${REPO_ROOT}/target/x86_64-apple-darwin/release/${bin}"
      chmod 0755 "${MACOS_DIR}/${bin}"
      ;;
  esac
done

WEB_DIST="${REPO_ROOT}/crates/calibre-web/dist"
if [ ! -f "${WEB_DIST}/index.html" ]; then
  echo "ERROR: web dist missing at ${WEB_DIST}/index.html" >&2
  exit 1
fi
cp -a "${WEB_DIST}/." "${RESOURCES_DIR}/web/"

cat > "${CONTENTS_DIR}/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleExecutable</key>
  <string>calibre-server-rs</string>
  <key>CFBundleIdentifier</key>
  <string>moe.dabney.calibrers</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>Genesis</string>
  <key>CFBundleDisplayName</key>
  <string>Genesis: As I've Written</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>${VERSION}</string>
  <key>CFBundleVersion</key>
  <string>${VERSION}</string>
  <key>LSMinimumSystemVersion</key>
  <string>13.0</string>
  <key>NSHighResolutionCapable</key>
  <true/>
</dict>
</plist>
EOF

# Guard against bundling any book/audiobook fixtures
FORBIDDEN="$(find "${APP_DIR}" -type f \( \
  -iname '*.epub' -o -iname '*.mobi' -o -iname '*.azw' -o -iname '*.azw3' \
  -o -iname '*.pdf' -o -iname '*.m4b' \
\))"
if [ -n "${FORBIDDEN}" ]; then
  echo "ERROR: forbidden book/audiobook files found in .app bundle:" >&2
  echo "${FORBIDDEN}" >&2
  exit 1
fi

if [ -n "${CODESIGN_IDENTITY}" ]; then
  echo "==> Code-signing ${APP_DIR} with identity '${CODESIGN_IDENTITY}'"
  codesign --deep --force --options runtime --sign "${CODESIGN_IDENTITY}" "${APP_DIR}"
fi

DMG_STAGE="${WORK_DIR}/dmg-root"
mkdir -p "${DMG_STAGE}"
cp -a "${APP_DIR}" "${DMG_STAGE}/"
ln -s /Applications "${DMG_STAGE}/Applications"

DMG_PATH="${OUT_DIR}/Calibre-RS-${VERSION}-${ARCH}.dmg"
rm -f "${DMG_PATH}"

if ! command -v hdiutil >/dev/null 2>&1; then
  echo "ERROR: hdiutil not available (run on macOS to create .dmg)" >&2
  exit 1
fi

echo "==> Creating disk image ${DMG_PATH}"
hdiutil create \
  -volname "Calibre-RS ${VERSION}" \
  -srcfolder "${DMG_STAGE}" \
  -ov \
  -format UDZO \
  "${DMG_PATH}"

shasum -a 256 "${DMG_PATH}" > "${DMG_PATH}.sha256"
echo "==> Built ${DMG_PATH}"
