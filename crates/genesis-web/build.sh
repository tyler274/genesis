#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DIST_DIR="${SCRIPT_DIR}/dist"
WASM_BINDGEN="${WASM_BINDGEN:-/home/luluco/.local/bin/wasm-bindgen}"
RUSTUP_TOOLCHAIN="${RUSTUP_TOOLCHAIN:-1.99.1}"

echo "==> Building genesis-web (wasm32-unknown-unknown --release --offline) with Rust ${RUSTUP_TOOLCHAIN}"
rustup run "${RUSTUP_TOOLCHAIN}" cargo build \
  --manifest-path "${SCRIPT_DIR}/Cargo.toml" \
  --target wasm32-unknown-unknown \
  --release \
  --offline

WASM_IN="${SCRIPT_DIR}/target/wasm32-unknown-unknown/release/genesis_web.wasm"

echo "==> Running wasm-bindgen (${WASM_BINDGEN})"
mkdir -p "${DIST_DIR}"
rm -f "${DIST_DIR}/genesis_web.js" "${DIST_DIR}/genesis_web_bg.wasm" "${DIST_DIR}/calibre_web.js" "${DIST_DIR}/calibre_web_bg.wasm"
"${WASM_BINDGEN}" \
  --target web \
  --out-dir "${DIST_DIR}" \
  --no-typescript \
  --remove-name-section \
  --remove-producers-section \
  "${WASM_IN}"

cp "${SCRIPT_DIR}/index.html" "${DIST_DIR}/index.html"
cp "${SCRIPT_DIR}/assets/styles.css" "${DIST_DIR}/styles.css"
cp "${SCRIPT_DIR}/assets/a11y.css" "${DIST_DIR}/a11y.css"
cp "${SCRIPT_DIR}/assets/genesis-theme.css" "${DIST_DIR}/genesis-theme.css"
cp "${SCRIPT_DIR}/assets/manifest.webmanifest" "${DIST_DIR}/manifest.webmanifest"
chmod 644 "${DIST_DIR}/manifest.webmanifest"
rm -rf "${DIST_DIR}/brand"
cp -r "${SCRIPT_DIR}/assets/brand" "${DIST_DIR}/brand"
chmod 644 "${DIST_DIR}/brand"/*.png

echo "==> Build complete:"
ls -lh "${DIST_DIR}" "${DIST_DIR}/brand"
