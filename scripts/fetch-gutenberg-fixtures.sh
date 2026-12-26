#!/usr/bin/env bash
set -euo pipefail

# Fetches public-domain Project Gutenberg test fixtures into .cache/gutenberg/
# and verifies SHA-256 digests against tests/fixtures/gutenberg-manifest.json.
#
# Usage:
#   scripts/fetch-gutenberg-fixtures.sh                  # download missing & verify all SHA-256
#   scripts/fetch-gutenberg-fixtures.sh --update-manifest # download & record observed SHA-256/bytes
#   GUTENBERG_CACHE_DIR=/tmp/pg scripts/fetch-gutenberg-fixtures.sh

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
MANIFEST="${GUTENBERG_MANIFEST:-$REPO_ROOT/tests/fixtures/gutenberg-manifest.json}"
CACHE_DIR="${GUTENBERG_CACHE_DIR:-$REPO_ROOT/.cache/gutenberg}"
UPDATE_MANIFEST=0

for arg in "$@"; do
  case "$arg" in
    --update-manifest) UPDATE_MANIFEST=1 ;;
    -h|--help)
      sed -n '3,10p' "$0"
      exit 0
      ;;
    *)
      echo "Unknown option: $arg" >&2
      exit 2
      ;;
  esac
done

if [[ ! -f "$MANIFEST" ]]; then
  echo "ERROR: Manifest not found: $MANIFEST" >&2
  exit 1
fi

sha256_file() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1" | awk '{print $1}'
  else
    echo "ERROR: neither sha256sum nor shasum found" >&2
    exit 1
  fi
}

file_size_bytes() {
  wc -c < "$1" | tr -d '[:space:]'
}

download_with_fallback() {
  local dest="$1"
  local url1="$2"
  local url2="$3"
  local tmp="${dest}.part"
  rm -f "$tmp"

  local ua="genesis-ci/0.1 (+https://github.com/tyler274/genesis)"
  for candidate in "$url1" "$url2"; do
    [[ -z "$candidate" ]] && continue
    echo "  GET $candidate"
    if curl --fail --location --silent --show-error \
        --retry 3 --retry-delay 2 --connect-timeout 15 --max-time 90 \
        -A "$ua" -o "$tmp" "$candidate"; then
      local size
      size="$(file_size_bytes "$tmp")"
      if [[ "$size" -ge 1024 ]]; then
        mv "$tmp" "$dest"
        return 0
      fi
      echo "  WARN: downloaded file too small (${size} bytes), trying fallback" >&2
      rm -f "$tmp"
    else
      echo "  WARN: failed to fetch $candidate" >&2
      rm -f "$tmp"
    fi
  done
  return 1
}

mkdir -p "$CACHE_DIR"

# Parse flat one-field-per-line JSON objects from manifest (no python3/jq required).
parse_entries() {
  awk '
    /"filename":/ { fn=$0; sub(/.*"filename":[[:space:]]*"/, "", fn); sub(/".*/, "", fn) }
    /"url":/      { u1=$0; sub(/.*"url":[[:space:]]*"/, "", u1); sub(/".*/, "", u1) }
    /"fallback_url":/ { u2=$0; sub(/.*"fallback_url":[[:space:]]*"/, "", u2); sub(/".*/, "", u2) }
    /"sha256":/   { sh=$0; sub(/.*"sha256":[[:space:]]*"/, "", sh); sub(/".*/, "", sh) }
    /"id":/       { id=$0; sub(/.*"id":[[:space:]]*/, "", id); sub(/[^0-9].*/, "", id) }
    /}/ {
      if (fn != "") {
        printf "%s\t%s\t%s\t%s\t%s\n", id, fn, u1, u2, sh
        id=""; fn=""; u1=""; u2=""; sh=""
      }
    }
  ' "$MANIFEST"
}

entries="$(parse_entries)"
if [[ -z "$entries" ]]; then
  echo "ERROR: No entries parsed from $MANIFEST" >&2
  exit 1
fi

failures=0
checked=0
manifest_updates=""

while IFS=$'\t' read -r pg_id filename url1 url2 expected_sha; do
  dest="$CACHE_DIR/$filename"
  checked=$((checked + 1))

  if [[ ! -s "$dest" ]]; then
    echo "[$checked] Fetching PG #$pg_id ($filename)..."
    if ! download_with_fallback "$dest" "$url1" "$url2"; then
      echo "ERROR: Could not download PG #$pg_id ($filename) from Project Gutenberg." >&2
      failures=$((failures + 1))
      continue
    fi
  else
    echo "[$checked] Cached PG #$pg_id ($filename)"
  fi

  actual_sha="$(sha256_file "$dest")"
  actual_bytes="$(file_size_bytes "$dest")"

  if [[ "$UPDATE_MANIFEST" -eq 1 ]]; then
    echo "  SHA-256: $actual_sha ($actual_bytes bytes)"
    manifest_updates+="${filename}\t${actual_sha}\t${actual_bytes}\n"
  elif [[ "$expected_sha" == "PENDING" || -z "$expected_sha" ]]; then
    echo "ERROR: Manifest SHA-256 for $filename is not pinned (got $actual_sha)." >&2
    echo "       Run: scripts/fetch-gutenberg-fixtures.sh --update-manifest" >&2
    failures=$((failures + 1))
  elif [[ "$actual_sha" != "$expected_sha" ]]; then
    echo "  WARN: SHA-256 mismatch for cached $filename (expected $expected_sha, got $actual_sha); re-downloading..." >&2
    rm -f "$dest"
    if ! download_with_fallback "$dest" "$url1" "$url2"; then
      echo "ERROR: Re-download failed for PG #$pg_id ($filename)" >&2
      failures=$((failures + 1))
      continue
    fi
    actual_sha="$(sha256_file "$dest")"
    actual_bytes="$(file_size_bytes "$dest")"
    if [[ "$actual_sha" != "$expected_sha" ]]; then
      echo "ERROR: SHA-256 mismatch for $filename after re-download!" >&2
      echo "       expected: $expected_sha" >&2
      echo "       actual:   $actual_sha" >&2
      failures=$((failures + 1))
      continue
    fi
    echo "  OK (re-verified): $actual_sha ($actual_bytes bytes)"
  else
    echo "  OK: $actual_sha ($actual_bytes bytes)"
  fi
done <<< "$entries"

if [[ "$UPDATE_MANIFEST" -eq 1 && "$failures" -eq 0 ]]; then
  tmp_manifest="${MANIFEST}.tmp"
  cp "$MANIFEST" "$tmp_manifest"
  while IFS=$'\t' read -r filename actual_sha actual_bytes; do
    [[ -z "$filename" ]] && continue
    awk -v target="$filename" -v sha="$actual_sha" -v sz="$actual_bytes" '
      {
        if (index($0, "\"filename\": \"" target "\"") > 0) in_target = 1
        if (in_target && $0 ~ /"sha256":/) {
          sub(/"sha256":[[:space:]]*"[^"]*"/, "\"sha256\": \"" sha "\"")
        }
        if (in_target && $0 ~ /"bytes":/) {
          sub(/"bytes":[[:space:]]*[0-9]+/, "\"bytes\": " sz)
          in_target = 0
        }
        print
      }
    ' "$tmp_manifest" > "${tmp_manifest}.next"
    mv "${tmp_manifest}.next" "$tmp_manifest"
  done < <(printf '%b' "$manifest_updates")
  mv "$tmp_manifest" "$MANIFEST"
  echo "Updated manifest SHA-256 digests in $MANIFEST"
fi

if [[ "$failures" -gt 0 ]]; then
  echo "FAILED: $failures / $checked Project Gutenberg fixtures failed." >&2
  exit 1
fi

echo "SUCCESS: $checked / $checked Project Gutenberg fixtures verified in $CACHE_DIR"
