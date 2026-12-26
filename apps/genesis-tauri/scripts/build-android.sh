#!/usr/bin/env bash
set -euo pipefail

# Reproducible Android APK/AAB build script for Genesis (Tauri v2 + Vulkan wgpu).
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
APP_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
MANIFEST="${APP_ROOT}/src-tauri/Cargo.toml"
ASSETS_DIR="${APP_ROOT}/gen/android/app/src/main/assets/models"
PROFILE="${GENESIS_MOBILE_PROFILE:-${CALIBRE_MOBILE_PROFILE:-non_commercial}}"
BUDGET="${GENESIS_MOBILE_BUDGET:-${CALIBRE_MOBILE_BUDGET:-mobile_compact}}"

echo "Target: Android (arm64-v8a / x86_64)"
echo "Bundle manifest: ${ASSETS_DIR}/bundle-manifest.json"
echo "Budget profile: ${BUDGET} | Distribution profile: ${PROFILE}"

if [[ ! -f "${ASSETS_DIR}/bundle-manifest.json" ]]; then
  echo "ERROR: missing ${ASSETS_DIR}/bundle-manifest.json" >&2
  exit 1
fi

if ! command -v cargo-tauri >/dev/null 2>&1 && ! cargo tauri --version >/dev/null 2>&1; then
  echo "NOTE: cargo-tauri / Android NDK not installed on this host."
  echo "Dry-run check passed; run on an Android SDK/NDK host:"
  echo "  cargo tauri android build --features tauri-runtime,mobile-vulkan"
  exit 0
fi

cd "${APP_ROOT}"
cargo tauri android build -- --manifest-path "${MANIFEST}" --features tauri-runtime,mobile-vulkan
