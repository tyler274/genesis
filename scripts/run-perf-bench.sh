#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

TOOLCHAIN="${PERF_TOOLCHAIN:-1.100.1}"

echo "=== Genesis Performance Benchmark Suite (release) ==="
echo "timestamp: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
echo "toolchain: rustup run $TOOLCHAIN"
echo

echo "--- 1. calibre-db (500-book SQLite library) ---"
rustup run "$TOOLCHAIN" cargo test --release -p calibre-db --test perf_benchmarks --offline -- --ignored --nocapture
echo

echo "--- 2. calibre-formats (120-ch EPUB + 100-page CBZ + coalesce) ---"
rustup run "$TOOLCHAIN" cargo test --release -p calibre-formats --test perf_benchmarks --offline -- --ignored --nocapture
echo

echo "--- 3. calibre-server (cold vs warm routes + assets + comic manifest + singleflight) ---"
rustup run "$TOOLCHAIN" cargo test --release -p calibre-server --test perf_benchmarks --offline -- --ignored --nocapture
echo

echo "--- 4. WASM Bundle Size ---"
WASM_PATH=""
for candidate in \
  "$ROOT/crates/calibre-web/dist/calibre_web_bg.wasm" \
  "$ROOT/crates/genesis-web/dist/genesis_web_bg.wasm"; do
  if [[ -f "$candidate" ]]; then
    WASM_PATH="$candidate"
    break
  fi
done
if [[ -n "$WASM_PATH" ]]; then
  BYTES="$(wc -c < "$WASM_PATH")"
  echo "wasm_file=$WASM_PATH bytes=$BYTES"
  ls -lh "$WASM_PATH"
else
  echo "wasm_file=missing"
fi
