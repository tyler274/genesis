#!/usr/bin/env bash
set -euo pipefail

# Build RPM packages (genesis, genesis-cli, genesis-server) for
# Fedora, Nobara, Bazzite, RHEL, Rocky, Alma, and openSUSE.
# Uses system `rpmbuild` when available, or falls back to `nix shell nixpkgs#rpm`.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
SPEC_FILE="${SCRIPT_DIR}/genesis.spec"

MODE="bb"
PREBUILT=0
SKIP_BUILD=0

for arg in "$@"; do
  case "$arg" in
    --mode=ba)
      MODE="ba"
      ;;
    --mode=bb)
      MODE="bb"
      ;;
    --prebuilt)
      PREBUILT=1
      ;;
    --skip-build)
      SKIP_BUILD=1
      ;;
    -h|--help)
      echo "Usage: $0 [--mode=bb|ba] [--prebuilt] [--skip-build]"
      exit 0
      ;;
    *)
      echo "Unknown argument: $arg" >&2
      exit 1
      ;;
  esac
done

VERSION="$(awk -F'"' '
  /^\[workspace\.package\]/ { in_ws=1; next }
  /^\[/ { in_ws=0 }
  in_ws && /^version[[:space:]]*=/ { print $2; exit }
' "${REPO_ROOT}/Cargo.toml")"

if [ -z "${VERSION}" ]; then
  echo "Failed to read workspace version from Cargo.toml" >&2
  exit 1
fi

BINS=(
  genesis-db
  genesis-convert
  genesis-audiobook
  genesis-server
  genesis-migrate
)

if [ "${PREBUILT}" -eq 1 ] && [ "${SKIP_BUILD}" -eq 0 ]; then
  echo "==> Building release binaries before RPM assembly"
  (cd "${REPO_ROOT}" && cargo build --release --offline \
    -p genesis-cli -p genesis-server -p genesis-devices)
fi

WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/genesis-rpm.XXXXXX")"
trap 'rm -rf "${WORK_DIR}"' EXIT

TOPDIR="${WORK_DIR}/rpmbuild"
STAGE_SRC="${WORK_DIR}/genesis-${VERSION}"
OUT_DIR="${REPO_ROOT}/target/packages"

mkdir -p "${TOPDIR}"/{BUILD,BUILDROOT,RPMS,SOURCES,SPECS,SRPMS} "${STAGE_SRC}" "${OUT_DIR}"

echo "==> Staging source tarball for genesis-${VERSION}"
if [ "${PREBUILT}" -eq 1 ]; then
  mkdir -p \
    "${STAGE_SRC}/target/release" \
    "${STAGE_SRC}/crates/genesis-web/dist" \
    "${STAGE_SRC}/packaging/deb" \
    "${STAGE_SRC}/packaging/flatpak"
  for bin in "${BINS[@]}"; do
    install -m 0755 "${REPO_ROOT}/target/release/${bin}" "${STAGE_SRC}/target/release/${bin}"
  done
  cp -a "${REPO_ROOT}/crates/genesis-web/dist/." "${STAGE_SRC}/crates/genesis-web/dist/"
  cp "${REPO_ROOT}/README.md" "${STAGE_SRC}/README.md"
  cp "${REPO_ROOT}/packaging/deb/genesis.service" "${STAGE_SRC}/packaging/deb/"
  cp "${REPO_ROOT}/packaging/flatpak/moe.dabney.genesis.desktop" "${STAGE_SRC}/packaging/flatpak/"
  cp "${REPO_ROOT}/packaging/flatpak/moe.dabney.genesis.metainfo.xml" "${STAGE_SRC}/packaging/flatpak/"
else
  tar -C "${REPO_ROOT}" \
    --exclude='.git' \
    --exclude='target' \
    --exclude='.cache' \
    --exclude='crates/genesis-web/target' \
    --exclude='apps/genesis-tauri/src-tauri/target' \
    -cf - . | tar -C "${STAGE_SRC}" -xf -
fi

# Guard against bundling any book/audiobook fixtures
FORBIDDEN="$(find "${STAGE_SRC}" -type f \( \
  -iname '*.epub' -o -iname '*.mobi' -o -iname '*.azw' -o -iname '*.azw3' \
  -o -iname '*.pdf' -o -iname '*.m4b' \
\))"
if [ -n "${FORBIDDEN}" ]; then
  echo "ERROR: forbidden book/audiobook files found in RPM staging:" >&2
  echo "${FORBIDDEN}" >&2
  exit 1
fi

tar -C "${WORK_DIR}" -czf "${TOPDIR}/SOURCES/genesis-${VERSION}.tar.gz" "genesis-${VERSION}"
cp "${SPEC_FILE}" "${TOPDIR}/SPECS/genesis.spec"

RPM_ARGS=(
  "-${MODE}"
  --define "_topdir ${TOPDIR}"
  --define "_unitdir /usr/lib/systemd/system"
  --define "systemd_post() %{nil}"
  --define "systemd_preun() %{nil}"
  --define "systemd_postun_with_restart() %{nil}"
)
if [ "${PREBUILT}" -eq 1 ]; then
  RPM_ARGS+=(--with prebuilt --nodeps)
fi

run_rpmbuild() {
  if command -v rpmbuild >/dev/null 2>&1; then
    rpmbuild "${RPM_ARGS[@]}" "${TOPDIR}/SPECS/genesis.spec"
  elif command -v nix >/dev/null 2>&1; then
    echo "==> rpmbuild not on PATH; falling back to nix shell nixpkgs#rpm"
    nix shell --offline nixpkgs#rpm -c rpmbuild "${RPM_ARGS[@]}" "${TOPDIR}/SPECS/genesis.spec" \
      || nix shell nixpkgs#rpm -c rpmbuild "${RPM_ARGS[@]}" "${TOPDIR}/SPECS/genesis.spec"
  else
    echo "ERROR: neither rpmbuild nor nix is available" >&2
    exit 1
  fi
}

echo "==> Running rpmbuild -${MODE} (prebuilt=${PREBUILT})"
run_rpmbuild

echo "==> Copying generated RPMs to ${OUT_DIR}"
find "${TOPDIR}/RPMS" "${TOPDIR}/SRPMS" -type f -name '*.rpm' -exec cp -v {} "${OUT_DIR}/" \;
for rpm in "${OUT_DIR}"/genesis-*.rpm; do
  [ -f "${rpm}" ] || continue
  sha256sum "${rpm}" > "${rpm}.sha256"
done
ls -lh "${OUT_DIR}"/*.rpm 2>/dev/null || true
