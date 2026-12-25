#!/usr/bin/env bash
set -euo pipefail

# Build Calibre-RS desktop binary inside a Nix GTK3 / WebKit2GTK-4.1 devshell.
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
APP_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
MANIFEST="${APP_ROOT}/src-tauri/Cargo.toml"

if ! command -v pkg-config >/dev/null 2>&1 || ! pkg-config --exists webkit2gtk-4.1 gtk+-3.0; then
  echo "Entering Nix shell with gtk3, webkitgtk_4_1, libsoup_3, pkg-config, and openssl..."
  exec nix-shell -p pkg-config gtk3 webkitgtk_4_1 libsoup_3 openssl librsvg \
    --run "cargo build --release --manifest-path '${MANIFEST}' --features tauri-runtime"
fi

cargo build --release --manifest-path "${MANIFEST}" --features tauri-runtime
