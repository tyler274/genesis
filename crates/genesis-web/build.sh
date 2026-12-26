#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DIST_DIR="${SCRIPT_DIR}/dist"
RUSTUP_TOOLCHAIN="${RUSTUP_TOOLCHAIN:-1.99.1}"

if [ -n "${WASM_BINDGEN:-}" ]; then
  if ! command -v "${WASM_BINDGEN}" >/dev/null 2>&1 && [ ! -x "${WASM_BINDGEN}" ]; then
    echo "error: WASM_BINDGEN='${WASM_BINDGEN}' is not executable or not found on PATH." >&2
    exit 1
  fi
elif command -v wasm-bindgen >/dev/null 2>&1; then
  WASM_BINDGEN="$(command -v wasm-bindgen)"
elif [ -n "${HOME:-}" ] && [ -x "${HOME}/.local/bin/wasm-bindgen" ]; then
  WASM_BINDGEN="${HOME}/.local/bin/wasm-bindgen"
else
  echo "error: wasm-bindgen not found. Set WASM_BINDGEN, install wasm-bindgen-cli, or enter 'nix develop' (or 'nix develop .#wasm')." >&2
  exit 1
fi

echo "==> Building genesis-web (wasm32-unknown-unknown --release --offline) with Rust ${RUSTUP_TOOLCHAIN}"
rustup run "${RUSTUP_TOOLCHAIN}" cargo build \
  --manifest-path "${SCRIPT_DIR}/Cargo.toml" \
  --target wasm32-unknown-unknown \
  --release \
  --offline

WASM_IN="${SCRIPT_DIR}/target/wasm32-unknown-unknown/release/genesis_web.wasm"
WASM_OUT="${DIST_DIR}/genesis_web_bg.wasm"

echo "==> Running wasm-bindgen (${WASM_BINDGEN})"
mkdir -p "${DIST_DIR}"
rm -f "${DIST_DIR}/genesis_web.js" "${WASM_OUT}" "${DIST_DIR}/calibre_web.js" "${DIST_DIR}/calibre_web_bg.wasm"
"${WASM_BINDGEN}" \
  --target web \
  --out-dir "${DIST_DIR}" \
  --no-typescript \
  --remove-name-section \
  --remove-producers-section \
  "${WASM_IN}"

WASM_OPT_BIN=""
if [ -n "${WASM_OPT:-}" ]; then
  if command -v "${WASM_OPT}" >/dev/null 2>&1 || [ -x "${WASM_OPT}" ]; then
    WASM_OPT_BIN="${WASM_OPT}"
  else
    echo "warning: WASM_OPT='${WASM_OPT}' is not executable or not found on PATH; skipping wasm-opt." >&2
  fi
elif command -v wasm-opt >/dev/null 2>&1; then
  WASM_OPT_BIN="$(command -v wasm-opt)"
fi

if [ -n "${WASM_OPT_BIN}" ]; then
  WASM_OPT_TMP="${WASM_OUT}.opt.tmp"
  rm -f "${WASM_OPT_TMP}"
  BEFORE_BYTES="$(wc -c < "${WASM_OUT}" | tr -d '[:space:]')"
  echo "==> Running wasm-opt (${WASM_OPT_BIN})"
  if ! "${WASM_OPT_BIN}" -Oz \
    --enable-bulk-memory \
    --enable-mutable-globals \
    --enable-sign-ext \
    --enable-nontrapping-float-to-int \
    "${WASM_OUT}" \
    -o "${WASM_OPT_TMP}"; then
    rm -f "${WASM_OPT_TMP}"
    exit 1
  fi
  mv -f "${WASM_OPT_TMP}" "${WASM_OUT}"
  AFTER_BYTES="$(wc -c < "${WASM_OUT}" | tr -d '[:space:]')"
  SAVED_BYTES=$((BEFORE_BYTES - AFTER_BYTES))
  SAVINGS_PCT="$(awk -v saved="${SAVED_BYTES}" -v before="${BEFORE_BYTES}" 'BEGIN { if (before > 0) printf "%.2f", (saved * 100.0) / before; else printf "0.00" }')"
  echo "    wasm-opt: ${BEFORE_BYTES} B -> ${AFTER_BYTES} B (saved ${SAVED_BYTES} B, ${SAVINGS_PCT}%)"
else
  echo "==> Notice: wasm-opt not found; skipping post-processing optimization."
  echo "    Install binaryen or enter 'nix develop' (or 'nix develop .#wasm') to enable wasm-opt -Oz."
fi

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
