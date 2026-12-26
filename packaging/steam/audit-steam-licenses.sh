#!/usr/bin/env bash
set -euo pipefail

# License & content compliance audit for Steam depots.
#
# Modes:
#   Default (100% free / non-commercial Steam release):
#     - Fails closed on ANY copyrighted book/audiobook (.epub, .pdf, .azw*, .mobi, .m4b, ...)
#     - Fails closed on ANY bundled AI model weight (.safetensors, .pth, .pt, .gguf, .onnx, .ckpt, .weights)
#     - Requires THIRD_PARTY_NOTICES.md with explicit CC-BY-NC-4.0 attribution for k2-fsa/OmniVoice
#     - Requires distribution-policy.json set to non_commercial (allow_non_commercial=true)
#     - Permits CC-BY-NC-4.0 / OmniVoice references with attribution
#
#   --commercial-safe (or GENESIS_DISTRIBUTION_PROFILE=commercial, legacy CALIBRE_RS_DISTRIBUTION_PROFILE=commercial):
#     - All checks above, PLUS fail-closed commercial exclusion:
#     - Blocks ANY OmniVoice / k2-fsa / CC-BY-NC filename
#     - Blocks ANY staged text file referencing CC-BY-NC / OmniVoice / k2-fsa
#       (sole exception: explicit exclusion notice in shared_web/THIRD_PARTY_NOTICES.md)
#     - Requires distribution-policy.json set to commercial (allow_non_commercial=false)
#     - Requires staged launcher to default to commercial

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
STAGE_DIR="${REPO_ROOT}/target/steam-stage"
COMMERCIAL_SAFE=0

if [ "${GENESIS_DISTRIBUTION_PROFILE:-${CALIBRE_RS_DISTRIBUTION_PROFILE:-non_commercial}}" = "commercial" ] \
  || [ "${GENESIS_COMMERCIAL_SAFE:-${CALIBRE_RS_COMMERCIAL_SAFE:-0}}" = "1" ]; then
  COMMERCIAL_SAFE=1
fi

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
    -h|--help)
      echo "Usage: $0 [--stage-dir <path>] [--commercial-safe]"
      exit 0
      ;;
    *)
      STAGE_DIR="$1"
      shift
      ;;
  esac
done

if [ ! -d "${STAGE_DIR}" ]; then
  echo "ERROR: Steam staging directory does not exist: ${STAGE_DIR}" >&2
  exit 1
fi

TOTAL_FILES="$(find "${STAGE_DIR}" -type f | wc -l | tr -d ' ')"
if [ "${TOTAL_FILES}" -eq 0 ]; then
  echo "ERROR: Steam staging directory is empty: ${STAGE_DIR}" >&2
  exit 1
fi

ERRORS=0
fail() {
  echo "FAIL: $*" >&2
  ERRORS=$((ERRORS + 1))
}

MODE_LABEL="non_commercial (free Steam release)"
if [ "${COMMERCIAL_SAFE}" -eq 1 ]; then
  MODE_LABEL="commercial (--commercial-safe fail-closed)"
fi
echo "==> Auditing Steam depot stage: ${STAGE_DIR} (${TOTAL_FILES} files, mode=${MODE_LABEL})"

# 1. Always block all copyrighted/private book & audiobook files.
BAD_BOOKS="$(find "${STAGE_DIR}" -type f \( \
  -iname '*.epub' -o -iname '*.pdf' -o -iname '*.azw' -o -iname '*.azw3' \
  -o -iname '*.mobi' -o -iname '*.m4b' -o -iname '*.cbz' -o -iname '*.cbr' \
  -o -iname '*.fb2' -o -iname '*.lit' -o -iname '*.prc' \
\))"
if [ -n "${BAD_BOOKS}" ]; then
  fail "Forbidden book/audiobook files found in Steam depot stage:"
  echo "${BAD_BOOKS}" >&2
fi

# 2. Always block all bundled AI model weights (Steam depots ship code only).
BAD_WEIGHTS="$(find "${STAGE_DIR}" -type f \( \
  -iname '*.safetensors' -o -iname '*.pth' -o -iname '*.pt' \
  -o -iname '*.gguf' -o -iname '*.onnx' -o -iname '*.ckpt' \
  -o -iname '*.weights' \
\))"
if [ -n "${BAD_WEIGHTS}" ]; then
  fail "Forbidden bundled AI model weight files found in Steam depot stage:"
  echo "${BAD_WEIGHTS}" >&2
fi

# 3. Verify THIRD_PARTY_NOTICES.md and CC-BY-NC-4.0 attribution exist.
NOTICES_REL="shared_web/THIRD_PARTY_NOTICES.md"
NOTICES_FILE="${STAGE_DIR}/${NOTICES_REL}"
if [ ! -f "${NOTICES_FILE}" ]; then
  fail "Missing required license notice: ${NOTICES_REL}"
else
  if ! grep -qiE 'CC-BY-NC-4\.0' "${NOTICES_FILE}"; then
    fail "${NOTICES_REL} is missing required CC-BY-NC-4.0 attribution"
  fi
  if ! grep -qiE 'k2-fsa/OmniVoice' "${NOTICES_FILE}"; then
    fail "${NOTICES_REL} is missing required k2-fsa/OmniVoice attribution"
  fi
fi

# 4. In --commercial-safe mode, fail closed on ANY OmniVoice / k2-fsa / CC-BY-NC file or manifest reference.
if [ "${COMMERCIAL_SAFE}" -eq 1 ]; then
  BAD_NAMES="$(find "${STAGE_DIR}" -type f \( \
    -iname '*omnivoice*' -o -iname '*k2-fsa*' -o -iname '*cc-by-nc*' \
  \))"
  if [ -n "${BAD_NAMES}" ]; then
    fail "Forbidden non-commercial model filenames found in --commercial-safe Steam depot stage:"
    echo "${BAD_NAMES}" >&2
  fi

  while IFS= read -r -d '' file; do
    rel="${file#"${STAGE_DIR}/"}"

    # Skip known compiled binary formats from text grep.
    case "${file,,}" in
      *.wasm|*.exe|*.dll|*.so|*.so.*|*.dylib|*.app/*)
        continue
        ;;
    esac

    if grep -Iq . "${file}" 2>/dev/null; then
      MATCHES="$(grep -niE 'cc-by-nc|omnivoice|k2-fsa' "${file}" || true)"
      if [ -n "${MATCHES}" ]; then
        if [ "${rel}" = "${NOTICES_REL}" ]; then
          if ! grep -qiE 'excluded from Steam commercial depots' "${file}"; then
            fail "${NOTICES_REL} references NC/OmniVoice without explicit Steam commercial exclusion notice"
          fi
        else
          fail "Non-commercial / OmniVoice reference found in --commercial-safe staged text file: ${rel}"
          echo "${MATCHES}" >&2
        fi
      fi
    fi
  done < <(find "${STAGE_DIR}" -type f -print0)
fi

# 5. Verify distribution-policy.json matches the active mode.
POLICY_FILE="${STAGE_DIR}/shared_web/distribution-policy.json"
if [ ! -f "${POLICY_FILE}" ]; then
  fail "Missing required distribution policy descriptor: shared_web/distribution-policy.json"
else
  if [ "${COMMERCIAL_SAFE}" -eq 1 ]; then
    if ! grep -q '"distribution_profile"[[:space:]]*:[[:space:]]*"commercial"' "${POLICY_FILE}"; then
      fail "distribution-policy.json does not enforce distribution_profile=commercial"
    fi
    if ! grep -q '"allow_non_commercial"[[:space:]]*:[[:space:]]*false' "${POLICY_FILE}"; then
      fail "distribution-policy.json does not enforce allow_non_commercial=false"
    fi
  else
    if ! grep -q '"distribution_profile"[[:space:]]*:[[:space:]]*"non_commercial"' "${POLICY_FILE}"; then
      fail "distribution-policy.json does not match default distribution_profile=non_commercial"
    fi
    if ! grep -q '"allow_non_commercial"[[:space:]]*:[[:space:]]*true' "${POLICY_FILE}"; then
      fail "distribution-policy.json does not declare allow_non_commercial=true"
    fi
  fi
fi

WEB_INDEX="${STAGE_DIR}/shared_web/web/index.html"
if [ ! -f "${WEB_INDEX}" ]; then
  fail "Missing required shared web SPA entrypoint: shared_web/web/index.html"
fi

LAUNCHER="${STAGE_DIR}/linux_x64/launch-steam-linux.sh"
if [ ! -f "${LAUNCHER}" ]; then
  fail "Missing required Linux Steam launcher: linux_x64/launch-steam-linux.sh"
else
  if [ ! -x "${LAUNCHER}" ]; then
    fail "Linux Steam launcher is not executable: linux_x64/launch-steam-linux.sh"
  fi
  if [ "${COMMERCIAL_SAFE}" -eq 1 ]; then
    if ! grep -qE 'GENESIS_DISTRIBUTION_PROFILE="commercial"|CALIBRE_RS_DISTRIBUTION_PROFILE="commercial"' "${LAUNCHER}" \
       && ! grep -qE 'PROFILE="\$\{(GENESIS|CALIBRE_RS)_DISTRIBUTION_PROFILE:-commercial\}"' "${LAUNCHER}"; then
      fail "Linux Steam launcher does not default to commercial in --commercial-safe mode"
    fi
  fi
fi

if [ "${ERRORS}" -gt 0 ]; then
  echo "==> AUDIT FAILED (${ERRORS} violation(s))" >&2
  exit 1
fi

if [ "${COMMERCIAL_SAFE}" -eq 1 ]; then
  echo "==> AUDIT PASSED (--commercial-safe): zero copyrighted books, zero bundled weights, zero CC-BY-NC/OmniVoice manifests, commercial policy enforced"
else
  echo "==> AUDIT PASSED (non_commercial): zero copyrighted books, zero bundled weights, CC-BY-NC-4.0 attribution verified"
fi
