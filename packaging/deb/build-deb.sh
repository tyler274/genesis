#!/usr/bin/env bash
set -euo pipefail

# Build a Debian/Ubuntu .deb package for Genesis using POSIX ar/tar/gzip.
# Produces: target/packages/genesis_<version>_<arch>.deb

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"

SKIP_BUILD=0
CARGO_OFFLINE_FLAG="--offline"
ARCH="${DEB_ARCH:-amd64}"
MAINTAINER="${DEB_MAINTAINER:-Genesis maintainers <maintainers@dabney.moe>}"
RUSTUP_TOOLCHAIN="${RUSTUP_TOOLCHAIN:-}"

for arg in "$@"; do
  case "$arg" in
    --skip-build)
      SKIP_BUILD=1
      ;;
    --online)
      CARGO_OFFLINE_FLAG=""
      ;;
    --offline)
      CARGO_OFFLINE_FLAG="--offline"
      ;;
    -h|--help)
      echo "Usage: $0 [--skip-build] [--online|--offline]"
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

run_cargo() {
  if [ -n "${RUSTUP_TOOLCHAIN}" ]; then
    rustup run "${RUSTUP_TOOLCHAIN}" cargo "$@"
  else
    cargo "$@"
  fi
}

if [ "${SKIP_BUILD}" -eq 0 ]; then
  echo "==> Building release binaries (genesis-cli, genesis-server, genesis-devices)"
  # shellcheck disable=SC2086
  (cd "${REPO_ROOT}" && run_cargo build --release ${CARGO_OFFLINE_FLAG} \
    -p genesis-cli \
    -p genesis-server \
    -p genesis-devices)
fi

OUT_DIR="${REPO_ROOT}/target/packages"
WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/genesis-deb.XXXXXX")"
trap 'rm -rf "${WORK_DIR}"' EXIT

STAGE_DATA="${WORK_DIR}/data"
STAGE_CTRL="${WORK_DIR}/control"
mkdir -p \
  "${OUT_DIR}" \
  "${STAGE_DATA}/usr/bin" \
  "${STAGE_DATA}/usr/share/genesis/web" \
  "${STAGE_DATA}/usr/share/applications" \
  "${STAGE_DATA}/usr/share/metainfo" \
  "${STAGE_DATA}/lib/systemd/system" \
  "${STAGE_CTRL}"

echo "==> Staging binaries"
for bin in "${BINS[@]}"; do
  SRC_BIN="${REPO_ROOT}/target/release/${bin}"
  if [ ! -x "${SRC_BIN}" ]; then
    echo "ERROR: expected release binary not found or not executable: ${SRC_BIN}" >&2
    exit 1
  fi
  install -m 0755 "${SRC_BIN}" "${STAGE_DATA}/usr/bin/${bin}"
done

WEB_DIST="${REPO_ROOT}/crates/genesis-web/dist"
if [ ! -f "${WEB_DIST}/index.html" ]; then
  echo "ERROR: web dist missing at ${WEB_DIST}/index.html" >&2
  exit 1
fi
cp -a "${WEB_DIST}/." "${STAGE_DATA}/usr/share/genesis/web/"
find "${STAGE_DATA}/usr/share/genesis/web" -type f -exec chmod 0644 {} +

install -m 0644 \
  "${REPO_ROOT}/packaging/flatpak/moe.dabney.genesis.desktop" \
  "${STAGE_DATA}/usr/share/applications/moe.dabney.genesis.desktop"
install -m 0644 \
  "${REPO_ROOT}/packaging/flatpak/moe.dabney.genesis.metainfo.xml" \
  "${STAGE_DATA}/usr/share/metainfo/moe.dabney.genesis.metainfo.xml"
install -m 0644 \
  "${SCRIPT_DIR}/genesis.service" \
  "${STAGE_DATA}/lib/systemd/system/genesis.service"

# Guard against bundling any book/audiobook fixtures
FORBIDDEN="$(find "${STAGE_DATA}" -type f \( \
  -iname '*.epub' -o -iname '*.mobi' -o -iname '*.azw' -o -iname '*.azw3' \
  -o -iname '*.pdf' -o -iname '*.m4b' \
\))"
if [ -n "${FORBIDDEN}" ]; then
  echo "ERROR: forbidden book/audiobook files found in package staging:" >&2
  echo "${FORBIDDEN}" >&2
  exit 1
fi

INSTALLED_SIZE="$(du -sk "${STAGE_DATA}" | awk '{print $1}')"

cat > "${STAGE_CTRL}/control" <<EOF
Package: genesis
Version: ${VERSION}
Section: utils
Priority: optional
Architecture: ${ARCH}
Installed-Size: ${INSTALLED_SIZE}
Maintainer: ${MAINTAINER}
Depends: libc6 (>= 2.31), libgcc-s1 | libgcc1
Recommends: ffmpeg, ca-certificates
Homepage: https://github.com/tyler274/genesis
Description: Pure-Rust e-book library, OPDS server, and AI audiobook studio
 Complete Genesis: As I've Written suite including genesis-db, genesis-convert,
 genesis-audiobook, genesis-server (with WASM web SPA), and genesis-migrate.
 Supports OPDS 1.2/2.0, authenticated SeaORM sync, synchronized read-along
 playback, and hardened systemd deployment.
EOF

install -m 0755 "${SCRIPT_DIR}/postinst" "${STAGE_CTRL}/postinst"

(
  cd "${STAGE_DATA}"
  find . -type f | LC_ALL=C sort | sed 's|^\./||' | xargs -r md5sum
) > "${STAGE_CTRL}/md5sums"
chmod 0644 "${STAGE_CTRL}/md5sums"

printf '2.0\n' > "${WORK_DIR}/debian-binary"

echo "==> Creating control.tar.gz and data.tar.gz"
tar --owner=0 --group=0 --numeric-owner --sort=name \
  -C "${STAGE_CTRL}" -cf - . | gzip -9n > "${WORK_DIR}/control.tar.gz"
tar --owner=0 --group=0 --numeric-owner --sort=name \
  -C "${STAGE_DATA}" -cf - . | gzip -9n > "${WORK_DIR}/data.tar.gz"

DEB_PATH="${OUT_DIR}/genesis_${VERSION}_${ARCH}.deb"
rm -f "${DEB_PATH}"

(
  cd "${WORK_DIR}"
  ar rcD "${DEB_PATH}" debian-binary control.tar.gz data.tar.gz \
    || ar rc "${DEB_PATH}" debian-binary control.tar.gz data.tar.gz
)

sha256sum "${DEB_PATH}" > "${DEB_PATH}.sha256"

echo "==> Built ${DEB_PATH}"
ls -lh "${DEB_PATH}"
echo "==> Archive members (ar t):"
ar t "${DEB_PATH}"
echo "==> control.tar.gz contents:"
tar tzf "${WORK_DIR}/control.tar.gz"
echo "==> data.tar.gz contents:"
tar tzf "${WORK_DIR}/data.tar.gz"
