#!/usr/bin/env bash
set -euo pipefail

# Stage SteamPipe depots for Genesis into target/steam-stage/ (gitignored),
# copy shared web dist + THIRD_PARTY_NOTICES.md, write distribution-policy.json,
# render SteamPipe VDF templates, and run audit-steam-licenses.sh automatically.
#
# Default: 100% free / non-commercial Steam release (DistributionProfile::NonCommercial;
# permits k2-fsa/OmniVoice CC-BY-NC-4.0 with attribution).
# Pass --commercial-safe (or GENESIS_DISTRIBUTION_PROFILE=commercial / legacy CALIBRE_RS_DISTRIBUTION_PROFILE=commercial)
# for fail-closed commercial mode stripping all CC-BY-NC / OmniVoice assets and manifests.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
STAGE_DIR="${STEAM_CONTENT_ROOT:-${REPO_ROOT}/target/steam-stage}"
VDF_OUT_DIR="${REPO_ROOT}/target/steam-vdf"

REQUIRE_ALL_PLATFORMS=0
STRICT_RELEASE=0
COMMERCIAL_SAFE=0
if [ "${GENESIS_DISTRIBUTION_PROFILE:-${CALIBRE_RS_DISTRIBUTION_PROFILE:-non_commercial}}" = "commercial" ] \
  || [ "${GENESIS_COMMERCIAL_SAFE:-${CALIBRE_RS_COMMERCIAL_SAFE:-0}}" = "1" ]; then
  COMMERCIAL_SAFE=1
fi

RELEASE_BIN_DIR="${LINUX_RELEASE_BIN_DIR:-${REPO_ROOT}/target/release}"
DEBUG_BIN_DIR="${LINUX_DEBUG_BIN_DIR:-${REPO_ROOT}/target/debug}"
WINDOWS_BIN_DIR="${WINDOWS_BIN_DIR:-${REPO_ROOT}/target/x86_64-pc-windows-msvc/release}"
MACOS_APP_DIR="${MACOS_APP_DIR:-${REPO_ROOT}/target/macos/Genesis.app}"
WEB_DIST_DIR="${WEB_DIST_DIR:-${REPO_ROOT}/crates/genesis-web/dist}"

while [ $# -gt 0 ]; do
  case "$1" in
    --stage-dir)
      if [ $# -lt 2 ]; then
        echo "ERROR: --stage-dir requires a path argument" >&2
        exit 1
      fi
      STAGE_DIR="$2"
      shift 2
      ;;
    --commercial-safe)
      COMMERCIAL_SAFE=1
      shift
      ;;
    --require-all-platforms)
      REQUIRE_ALL_PLATFORMS=1
      shift
      ;;
    --strict-release)
      STRICT_RELEASE=1
      shift
      ;;
    -h|--help)
      cat <<EOF
Usage: $0 [--stage-dir <path>] [--commercial-safe] [--strict-release] [--require-all-platforms]

Stages Steam depots into target/steam-stage/ (gitignored):
  linux_x64/        Steam Linux Runtime 3.0 (sniper) wrapper + CLI/server binaries
  windows_x64/      Windows x64 binaries (if built)
  macos_universal/  Genesis.app bundle (if built)
  shared_web/       crates/genesis-web/dist/ + THIRD_PARTY_NOTICES.md + distribution-policy.json

Default profile is non_commercial (free Steam release, CC-BY-NC-4.0 attributed).
Pass --commercial-safe to enforce fail-closed commercial mode and strip CC-BY-NC/OmniVoice manifests.
EOF
      exit 0
      ;;
    *)
      echo "ERROR: unknown argument: $1" >&2
      exit 1
      ;;
  esac
done

PROFILE="non_commercial"
ALLOW_NC="true"
if [ "${COMMERCIAL_SAFE}" -eq 1 ]; then
  PROFILE="commercial"
  ALLOW_NC="false"
fi

VERSION="$(awk -F'"' '
  /^\[workspace\.package\]/ { in_ws=1; next }
  /^\[/ { in_ws=0 }
  in_ws && /^version[[:space:]]*=/ { print $2; exit }
' "${REPO_ROOT}/Cargo.toml")"

if [ -z "${VERSION}" ]; then
  echo "ERROR: failed to read workspace version from ${REPO_ROOT}/Cargo.toml" >&2
  exit 1
fi

copy_fast() {
  local src="$1"
  local dst="$2"
  cp -a --reflink=auto "${src}" "${dst}" 2>/dev/null || cp -a "${src}" "${dst}"
}

echo "==> Preparing Steam depot staging directory: ${STAGE_DIR} (profile=${PROFILE})"
rm -rf "${STAGE_DIR}"
mkdir -p \
  "${STAGE_DIR}/linux_x64" \
  "${STAGE_DIR}/windows_x64" \
  "${STAGE_DIR}/macos_universal" \
  "${STAGE_DIR}/shared_web/web"

# 1. Stage Linux x64 / Steam Deck (sniper) depot.
if [ "${COMMERCIAL_SAFE}" -eq 1 ]; then
  # Produce a fail-closed commercial-default launcher with zero NC references.
  cat > "${STAGE_DIR}/linux_x64/launch-steam-linux.sh" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail

# Steam Linux Runtime 3.0 (sniper) launcher wrapper for Genesis (commercial-safe).
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

export GENESIS_DISTRIBUTION_PROFILE="commercial"
export GENESIS_COMMERCIAL_SAFE="1"
export GENESIS_STEAM_BUILD="1"
export GENESIS_WEB_DIR="${SCRIPT_DIR}/web"
export CALIBRE_RS_DISTRIBUTION_PROFILE="commercial"
export CALIBRE_RS_COMMERCIAL_SAFE="1"
export CALIBRE_RS_STEAM_BUILD="1"
export CALIBRE_RS_WEB_DIR="${SCRIPT_DIR}/web"

DATA_BASE="${XDG_DATA_HOME:-${HOME}/.local/share}/genesis"
LIBRARY_DIR="${GENESIS_LIBRARY:-${CALIBRE_RS_LIBRARY:-${DATA_BASE}/library}}"
STATE_DIR="${GENESIS_STATE_DIR:-${CALIBRE_RS_STATE_DIR:-${DATA_BASE}/steam-cloud}}"
mkdir -p "${LIBRARY_DIR}" "${STATE_DIR}"

if [ "${SteamDeck:-0}" = "1" ]; then
  export GENESIS_STEAM_DECK="1"
  export GENESIS_VIEWPORT_WIDTH="${GENESIS_VIEWPORT_WIDTH:-${CALIBRE_RS_VIEWPORT_WIDTH:-1280}}"
  export GENESIS_VIEWPORT_HEIGHT="${GENESIS_VIEWPORT_HEIGHT:-${CALIBRE_RS_VIEWPORT_HEIGHT:-800}}"
  export GENESIS_VIRTUAL_KEYBOARD="1"
  export CALIBRE_RS_STEAM_DECK="1"
  export CALIBRE_RS_VIEWPORT_WIDTH="${GENESIS_VIEWPORT_WIDTH}"
  export CALIBRE_RS_VIEWPORT_HEIGHT="${GENESIS_VIEWPORT_HEIGHT}"
  export CALIBRE_RS_VIRTUAL_KEYBOARD="1"
fi

HOST="${GENESIS_HOST:-${CALIBRE_RS_HOST:-127.0.0.1}}"
PORT="${GENESIS_PORT:-${CALIBRE_RS_PORT:-8080}}"
SERVER_BIN="${SCRIPT_DIR}/genesis-server"
if [ ! -x "${SERVER_BIN}" ]; then
  echo "ERROR: genesis-server binary not found or not executable at ${SERVER_BIN}" >&2
  exit 1
fi

exec "${SERVER_BIN}" \
  --library "${LIBRARY_DIR}" \
  --host "${HOST}" \
  --port "${PORT}" \
  --web-dir "${GENESIS_WEB_DIR}" \
  "$@"
EOF
  chmod 0755 "${STAGE_DIR}/linux_x64/launch-steam-linux.sh"
else
  install -m 0755 "${SCRIPT_DIR}/launch-steam-linux.sh" "${STAGE_DIR}/linux_x64/launch-steam-linux.sh"
fi

LINUX_BINS=(
  genesis-server
  genesis-db
  genesis-convert
  genesis-audiobook
)
LINUX_STAGED=()
LINUX_MISSING=()
for bin in "${LINUX_BINS[@]}"; do
  if [ -x "${RELEASE_BIN_DIR}/${bin}" ]; then
    copy_fast "${RELEASE_BIN_DIR}/${bin}" "${STAGE_DIR}/linux_x64/${bin}"
    chmod 0755 "${STAGE_DIR}/linux_x64/${bin}"
    LINUX_STAGED+=("${bin} (release)")
  elif [ "${STRICT_RELEASE}" -eq 0 ] && [ -x "${DEBUG_BIN_DIR}/${bin}" ]; then
    echo "WARN: release binary missing for ${bin}; staging debug binary for local verification"
    copy_fast "${DEBUG_BIN_DIR}/${bin}" "${STAGE_DIR}/linux_x64/${bin}"
    chmod 0755 "${STAGE_DIR}/linux_x64/${bin}"
    LINUX_STAGED+=("${bin} (debug)")
  else
    LINUX_MISSING+=("${bin}")
  fi
done

if [ "${#LINUX_MISSING[@]}" -gt 0 ]; then
  if [ "${REQUIRE_ALL_PLATFORMS}" -eq 1 ] || [ "${STRICT_RELEASE}" -eq 1 ]; then
    echo "ERROR: missing required Linux binaries: ${LINUX_MISSING[*]}" >&2
    exit 1
  fi
  echo "WARN: Linux binaries not yet built (skipped): ${LINUX_MISSING[*]}"
fi

# 2. Stage Windows x64 depot (if cross-compiled binaries exist).
WIN_BINS=(
  genesis-desktop.exe
  genesis-server.exe
  genesis-db.exe
  genesis-convert.exe
  genesis-audiobook.exe
)
WIN_STAGED=()
for bin in "${WIN_BINS[@]}"; do
  if [ -f "${WINDOWS_BIN_DIR}/${bin}" ]; then
    copy_fast "${WINDOWS_BIN_DIR}/${bin}" "${STAGE_DIR}/windows_x64/${bin}"
    WIN_STAGED+=("${bin}")
  fi
done
if [ "${#WIN_STAGED[@]}" -eq 0 ]; then
  if [ "${REQUIRE_ALL_PLATFORMS}" -eq 1 ]; then
    echo "ERROR: missing Windows x64 binaries in ${WINDOWS_BIN_DIR}" >&2
    exit 1
  fi
  echo "INFO: Windows x64 binaries not present at ${WINDOWS_BIN_DIR} (depot dir prepared)"
fi

# 3. Stage macOS Universal depot (if app bundle exists).
if [ -d "${MACOS_APP_DIR}" ]; then
  copy_fast "${MACOS_APP_DIR}" "${STAGE_DIR}/macos_universal/Genesis.app"
else
  if [ "${REQUIRE_ALL_PLATFORMS}" -eq 1 ]; then
    echo "ERROR: missing macOS bundle at ${MACOS_APP_DIR}" >&2
    exit 1
  fi
  echo "INFO: macOS Universal bundle not present at ${MACOS_APP_DIR} (depot dir prepared)"
fi

# 4. Stage shared web SPA + THIRD_PARTY_NOTICES.md + distribution-policy.json.
if [ ! -f "${WEB_DIST_DIR}/index.html" ]; then
  echo "ERROR: web dist missing at ${WEB_DIST_DIR}/index.html" >&2
  exit 1
fi
cp -a "${WEB_DIST_DIR}/." "${STAGE_DIR}/shared_web/web/"
find "${STAGE_DIR}/shared_web/web" -type f -exec chmod 0644 {} +

if [ ! -f "${REPO_ROOT}/THIRD_PARTY_NOTICES.md" ]; then
  echo "ERROR: missing ${REPO_ROOT}/THIRD_PARTY_NOTICES.md" >&2
  exit 1
fi
install -m 0644 "${REPO_ROOT}/THIRD_PARTY_NOTICES.md" "${STAGE_DIR}/shared_web/THIRD_PARTY_NOTICES.md"

if [ "${COMMERCIAL_SAFE}" -eq 1 ]; then
  cat > "${STAGE_DIR}/shared_web/distribution-policy.json" <<EOF
{
  "schema_version": 1,
  "version": "${VERSION}",
  "distribution_profile": "commercial",
  "allow_non_commercial": false,
  "free_release": false,
  "steam_build": true,
  "bundled_model_weights": false,
  "allowed_model_licenses": [
    "Apache-2.0",
    "MIT"
  ]
}
EOF
else
  cat > "${STAGE_DIR}/shared_web/distribution-policy.json" <<EOF
{
  "schema_version": 1,
  "version": "${VERSION}",
  "distribution_profile": "non_commercial",
  "allow_non_commercial": true,
  "free_release": true,
  "steam_build": true,
  "bundled_model_weights": false,
  "allowed_model_licenses": [
    "Apache-2.0",
    "MIT",
    "CC-BY-NC-4.0"
  ]
}
EOF
fi
chmod 0644 "${STAGE_DIR}/shared_web/distribution-policy.json"

# 5. Defensive strip: always remove bundled raw model weight blobs.
STRIPPED_COUNT=0
while IFS= read -r -d '' suspect; do
  echo "INFO: stripping bundled model weight from stage: ${suspect#"${STAGE_DIR}/"}"
  rm -f "${suspect}"
  STRIPPED_COUNT=$((STRIPPED_COUNT + 1))
done < <(find "${STAGE_DIR}" -type f \( \
  -iname '*.safetensors' -o -iname '*.pth' -o -iname '*.pt' \
  -o -iname '*.gguf' -o -iname '*.onnx' -o -iname '*.ckpt' -o -iname '*.weights' \
\) -print0)

# In --commercial-safe mode, also strip any OmniVoice / k2-fsa / CC-BY-NC files & manifests.
if [ "${COMMERCIAL_SAFE}" -eq 1 ]; then
  while IFS= read -r -d '' suspect; do
    echo "INFO: stripping non-commercial asset (--commercial-safe): ${suspect#"${STAGE_DIR}/"}"
    rm -f "${suspect}"
    STRIPPED_COUNT=$((STRIPPED_COUNT + 1))
  done < <(find "${STAGE_DIR}" -type f \( \
    -iname '*omnivoice*' -o -iname '*k2-fsa*' -o -iname '*cc-by-nc*' \
  \) -print0)

  while IFS= read -r -d '' manifest; do
    rel="${manifest#"${STAGE_DIR}/"}"
    if [ "${rel}" != "shared_web/THIRD_PARTY_NOTICES.md" ] && grep -qiE 'cc-by-nc' "${manifest}" 2>/dev/null; then
      echo "INFO: stripping CC-BY-NC manifest (--commercial-safe): ${rel}"
      rm -f "${manifest}"
      STRIPPED_COUNT=$((STRIPPED_COUNT + 1))
    fi
  done < <(find "${STAGE_DIR}" -type f \( -iname '*.json' -o -iname '*.toml' -o -iname '*.yaml' -o -iname '*.yml' \) -print0)
fi

echo "==> Stripped ${STRIPPED_COUNT} disallowed asset/weight file(s)"

# 6. Render SteamPipe VDF templates (using placeholder defaults if env vars are unset).
export STEAM_APP_ID="${STEAM_APP_ID:-480}"
export GENESIS_VERSION="${VERSION}"
export GENESIS_DISTRIBUTION_PROFILE="${PROFILE}"
export CALIBRE_RS_VERSION="${VERSION}"
export CALIBRE_RS_DISTRIBUTION_PROFILE="${PROFILE}"
export STEAM_BRANCH="${STEAM_BRANCH:-beta}"
export STEAM_SET_LIVE="${STEAM_SET_LIVE:-}"
export STEAM_PREVIEW="${STEAM_PREVIEW:-1}"
export STEAM_BUILD_OUTPUT="${STEAM_BUILD_OUTPUT:-${REPO_ROOT}/target/steam-output}"
export STEAM_CONTENT_ROOT="${STAGE_DIR}"
export STEAM_DEPOT_LINUX_X64="${STEAM_DEPOT_LINUX_X64:-481}"
export STEAM_DEPOT_WINDOWS_X64="${STEAM_DEPOT_WINDOWS_X64:-482}"
export STEAM_DEPOT_MACOS_UNIVERSAL="${STEAM_DEPOT_MACOS_UNIVERSAL:-483}"
export STEAM_DEPOT_SHARED_WEB="${STEAM_DEPOT_SHARED_WEB:-484}"

mkdir -p "${VDF_OUT_DIR}" "${STEAM_BUILD_OUTPUT}"
if command -v envsubst >/dev/null 2>&1; then
  for vdf in app_build.vdf depot_linux_x64.vdf depot_windows_x64.vdf depot_macos_universal.vdf depot_shared_web.vdf; do
    envsubst < "${SCRIPT_DIR}/${vdf}" > "${VDF_OUT_DIR}/${vdf}"
  done
  echo "==> Rendered SteamPipe VDF scripts into ${VDF_OUT_DIR}"
else
  echo "INFO: envsubst not installed; skipping VDF rendering (templates in ${SCRIPT_DIR})"
fi

# 7. Run license & content compliance audit automatically.
AUDIT_ARGS=(--stage-dir "${STAGE_DIR}")
if [ "${COMMERCIAL_SAFE}" -eq 1 ]; then
  AUDIT_ARGS+=(--commercial-safe)
fi
"${SCRIPT_DIR}/audit-steam-licenses.sh" "${AUDIT_ARGS[@]}"

echo "==> Steam depot staging complete (version=${VERSION}, profile=${PROFILE}, allow_nc=${ALLOW_NC}, linux_staged=${#LINUX_STAGED[@]}, windows_staged=${#WIN_STAGED[@]})"
