#!/usr/bin/env bash
set -euo pipefail

# Build RPM packages (calibre-rs, calibre-rs-cli, calibre-rs-server) for
# Fedora, Nobara, Bazzite, RHEL, Rocky, Alma, and openSUSE.
# Uses system `rpmbuild` when available, or falls back to `nix shell nixpkgs#rpm`.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
SPEC_FILE="${SCRIPT_DIR}/calibre-rs.spec"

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
  calibredb-rs
  ebook-convert-rs
  audiobook-rs
  calibre-server-rs
  calibre-migrate-rs
)

if [ "${PREBUILT}" -eq 1 ] && [ "${SKIP_BUILD}" -eq 0 ]; then
  echo "==> Building release binaries before RPM assembly"
  (cd "${REPO_ROOT}" && cargo build --release --offline \
    -p calibre-cli -p calibre-server -p calibre-devices)
fi

WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/calibre-rs-rpm.XXXXXX")"
trap 'rm -rf "${WORK_DIR}"' EXIT

TOPDIR="${WORK_DIR}/rpmbuild"
STAGE_SRC="${WORK_DIR}/calibre-rs-${VERSION}"
OUT_DIR="${REPO_ROOT}/target/packages"

mkdir -p "${TOPDIR}"/{BUILD,BUILDROOT,RPMS,SOURCES,SPECS,SRPMS} "${STAGE_SRC}" "${OUT_DIR}"

echo "==> Staging source tarball for calibre-rs-${VERSION}"
if [ "${PREBUILT}" -eq 1 ]; then
  mkdir -p \
    "${STAGE_SRC}/target/release" \
    "${STAGE_SRC}/crates/calibre-web/dist" \
    "${STAGE_SRC}/packaging/deb" \
    "${STAGE_SRC}/packaging/flatpak"
  for bin in "${BINS[@]}"; do
    install -m 0755 "${REPO_ROOT}/target/release/${bin}" "${STAGE_SRC}/target/release/${bin}"
  done
  cp -a "${REPO_ROOT}/crates/calibre-web/dist/." "${STAGE_SRC}/crates/calibre-web/dist/"
  cp "${REPO_ROOT}/README.md" "${STAGE_SRC}/README.md"
  cp "${REPO_ROOT}/packaging/deb/calibre-rs.service" "${STAGE_SRC}/packaging/deb/"
  cp "${REPO_ROOT}/packaging/flatpak/moe.dabney.calibrers.desktop" "${STAGE_SRC}/packaging/flatpak/"
  cp "${REPO_ROOT}/packaging/flatpak/moe.dabney.calibrers.metainfo.xml" "${STAGE_SRC}/packaging/flatpak/"
else
  tar -C "${REPO_ROOT}" \
    --exclude='.git' \
    --exclude='target' \
    --exclude='.cache' \
    --exclude='crates/calibre-web/target' \
    --exclude='apps/calibre-tauri/src-tauri/target' \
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

tar -C "${WORK_DIR}" -czf "${TOPDIR}/SOURCES/calibre-rs-${VERSION}.tar.gz" "calibre-rs-${VERSION}"
cp "${SPEC_FILE}" "${TOPDIR}/SPECS/calibre-rs.spec"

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
    rpmbuild "${RPM_ARGS[@]}" "${TOPDIR}/SPECS/calibre-rs.spec"
  elif command -v nix >/dev/null 2>&1; then
    echo "==> rpmbuild not on PATH; falling back to nix shell nixpkgs#rpm"
    nix shell --offline nixpkgs#rpm -c rpmbuild "${RPM_ARGS[@]}" "${TOPDIR}/SPECS/calibre-rs.spec" \
      || nix shell nixpkgs#rpm -c rpmbuild "${RPM_ARGS[@]}" "${TOPDIR}/SPECS/calibre-rs.spec"
  else
    echo "ERROR: neither rpmbuild nor nix is available" >&2
    exit 1
  fi
}

echo "==> Running rpmbuild -${MODE} (prebuilt=${PREBUILT})"
run_rpmbuild

echo "==> Copying generated RPMs to ${OUT_DIR}"
find "${TOPDIR}/RPMS" "${TOPDIR}/SRPMS" -type f -name '*.rpm' -exec cp -v {} "${OUT_DIR}/" \;
for rpm in "${OUT_DIR}"/calibre-rs-*.rpm; do
  [ -f "${rpm}" ] || continue
  sha256sum "${rpm}" > "${rpm}.sha256"
done
ls -lh "${OUT_DIR}"/*.rpm 2>/dev/null || true
