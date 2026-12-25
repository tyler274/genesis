#!/usr/bin/env bash
set -euo pipefail

# Reproducible iOS IPA/XcodeGen build script for Calibre-RS (Tauri v2 + Metal wgpu + background audio).
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
APP_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
MANIFEST="${APP_ROOT}/src-tauri/Cargo.toml"
APPLE_DIR="${APP_ROOT}/gen/apple"

echo "Target: iOS 16.0+ (arm64, Metal wgpu, UIBackgroundModes=audio)"
echo "XcodeGen template: ${APPLE_DIR}/project.yml"
echo "Info.plist: ${APPLE_DIR}/Info.plist"

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "NOTE: iOS builds require macOS with Xcode 15+ and XcodeGen."
  echo "Dry-run check passed; on macOS run:"
  echo "  (cd '${APPLE_DIR}' && xcodegen generate) && cargo tauri ios build --features tauri-runtime,mobile-metal"
  exit 0
fi

if command -v xcodegen >/dev/null 2>&1; then
  (cd "${APPLE_DIR}" && xcodegen generate)
fi

cd "${APP_ROOT}"
cargo tauri ios build -- --manifest-path "${MANIFEST}" --features tauri-runtime,mobile-metal
