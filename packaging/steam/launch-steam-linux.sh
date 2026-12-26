#!/usr/bin/env bash
set -euo pipefail

# Steam Linux Runtime 3.0 (sniper) launcher wrapper for Genesis: As I've Written.
# Default: DistributionProfile::NonCommercial (100% free Steam release; permits OmniVoice CC-BY-NC-4.0 with attribution).
# Opt-in fail-closed toggle: pass --commercial-safe or set GENESIS_DISTRIBUTION_PROFILE=commercial
# (legacy CALIBRE_RS_DISTRIBUTION_PROFILE=commercial is also honored).

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

PROFILE="${GENESIS_DISTRIBUTION_PROFILE:-${CALIBRE_RS_DISTRIBUTION_PROFILE:-non_commercial}}"
SERVER_ARGS=()
for arg in "$@"; do
  if [ "${arg}" = "--commercial-safe" ]; then
    PROFILE="commercial"
  else
    SERVER_ARGS+=("${arg}")
  fi
done

export GENESIS_DISTRIBUTION_PROFILE="${PROFILE}"
export CALIBRE_RS_DISTRIBUTION_PROFILE="${PROFILE}"
if [ "${PROFILE}" = "commercial" ]; then
  export GENESIS_COMMERCIAL_SAFE="1"
  export CALIBRE_RS_COMMERCIAL_SAFE="1"
else
  export GENESIS_COMMERCIAL_SAFE="0"
  export CALIBRE_RS_COMMERCIAL_SAFE="0"
fi
export GENESIS_STEAM_BUILD="1"
export CALIBRE_RS_STEAM_BUILD="1"
export GENESIS_WEB_DIR="${SCRIPT_DIR}/web"
export CALIBRE_RS_WEB_DIR="${SCRIPT_DIR}/web"

# Resolve writable user data directory under Steam/XDG paths.
DATA_BASE="${XDG_DATA_HOME:-${HOME}/.local/share}/genesis"
LIBRARY_DIR="${GENESIS_LIBRARY:-${CALIBRE_RS_LIBRARY:-${DATA_BASE}/library}}"
STATE_DIR="${GENESIS_STATE_DIR:-${CALIBRE_RS_STATE_DIR:-${DATA_BASE}/steam-cloud}}"
mkdir -p "${LIBRARY_DIR}" "${STATE_DIR}"

# Steam Deck detection (Big Picture 1280x800 viewport hint).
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

# Prefer local loopback port unless overridden by launch options.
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
  "${SERVER_ARGS[@]}"
