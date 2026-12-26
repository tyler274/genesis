#!/usr/bin/env bash
set -euo pipefail

# Local-only CI suite running strictly READ-ONLY #[ignore] tests against
# /home/luluco/Documents/Books/Books/ and verifying zero mutations in that directory.
# Never copies, modifies, or stages any copyrighted books.

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BOOKS_DIR="${LOCAL_BOOKS_DIR:-/home/luluco/Documents/Books}"
CORPUS_DIR="${BOOKS_DIR}/Books"

if [[ ! -d "$CORPUS_DIR" ]]; then
  echo "SKIP: Local library directory not present: $CORPUS_DIR" >&2
  exit 0
fi

snapshot_dir() {
  local dir="$1"
  # Deterministic manifest of relative path, byte size, and mtime (epoch seconds).
  find "$dir" -maxdepth 4 -type f -printf '%P\t%s\t%T@\n' | LC_ALL=C sort
}

BEFORE_SNAP="$(mktemp)"
AFTER_SNAP="$(mktemp)"
trap 'rm -f "$BEFORE_SNAP" "$AFTER_SNAP"' EXIT

echo "[1/4] Snapshotting $BOOKS_DIR (read-only integrity check)..."
snapshot_dir "$BOOKS_DIR" > "$BEFORE_SNAP"

echo "[2/4] Running genesis-formats real_books_corpus (release, --ignored)..."
(cd "$REPO_ROOT" && cargo test --release -p genesis-formats --test real_books_corpus --offline -- --ignored --nocapture)

echo "[3/4] Running genesis-reader whispersync_corpus (release, --ignored)..."
(cd "$REPO_ROOT" && cargo test --release -p genesis-reader --test whispersync_corpus --offline -- --ignored --nocapture)

echo "[4/4] Verifying zero mutations inside $BOOKS_DIR..."
snapshot_dir "$BOOKS_DIR" > "$AFTER_SNAP"
if ! diff -u "$BEFORE_SNAP" "$AFTER_SNAP"; then
  echo "ERROR: Detected filesystem mutation inside $BOOKS_DIR!" >&2
  exit 1
fi

echo "SUCCESS: Local-only library CI passed with zero mutations in $BOOKS_DIR"
