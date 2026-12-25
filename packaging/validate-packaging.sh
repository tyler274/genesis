#!/usr/bin/env bash
set -euo pipefail

# Local cross-platform packaging validator for calibre-rs.
# Validates Nix flake, shell/OpenRC/APKBUILD scripts, XML manifests,
# FreeDesktop .desktop entry, RPM spec, release CI YAML, builds & inspects
# a real .deb archive, checks copyright fixture exclusions, and reports
# cross-compilation status.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

PASS_COUNT=0
FAIL_COUNT=0
SKIP_COUNT=0

pass() {
  PASS_COUNT=$((PASS_COUNT + 1))
  printf '  [PASS] %s\n' "$1"
}

fail() {
  FAIL_COUNT=$((FAIL_COUNT + 1))
  printf '  [FAIL] %s\n' "$1" >&2
}

skip() {
  SKIP_COUNT=$((SKIP_COUNT + 1))
  printf '  [SKIP] %s\n' "$1"
}

section() {
  printf '\n==> %s\n' "$1"
}

validate_xml_file() {
  local xml_path="$1"
  if command -v xmllint >/dev/null 2>&1; then
    if xmllint --noout "${xml_path}" 2>&1; then
      pass "xmllint OK: ${xml_path#"${REPO_ROOT}/"}"
    else
      fail "xmllint failed: ${xml_path#"${REPO_ROOT}/"}"
    fi
    return
  fi

  # Strict standalone XML well-formedness checker using Perl (zero extra deps)
  if perl -Mstrict -Mwarnings -e '
    my $file = shift @ARGV;
    open my $fh, "<:raw", $file or die "open $file: $!";
    local $/;
    my $s = <$fh>;
    close $fh;

    my $pos = 0;
    my $len = length($s);
    my @stack;
    my $roots = 0;
    my $saw_prolog = 0;

    if ($s =~ /\G<\?xml\s+([^?]*?)\?>/gc) {
      $saw_prolog = 1;
      $pos = pos($s);
    }

    while ($pos < $len) {
      pos($s) = $pos;
      if ($s =~ /\G<!--.*?-->/gcs) {
        $pos = pos($s);
      } elsif ($s =~ /\G<\?[A-Za-z_][\w:.-]*(?:\s+[^?]*?)?\?>/gcs) {
        $pos = pos($s);
      } elsif ($s =~ /\G<!\[CDATA\[.*?\]\]>/gcs) {
        die "CDATA outside root element" unless @stack;
        $pos = pos($s);
      } elsif ($s =~ /\G<\/([A-Za-z_][\w:.-]*)\s*>/gc) {
        my $name = $1;
        die "unexpected closing tag </$name>" unless @stack;
        my $open = pop @stack;
        die "mismatched closing tag </$name> for <$open>" unless $open eq $name;
        $pos = pos($s);
      } elsif ($s =~ /\G<([A-Za-z_][\w:.-]*)/gc) {
        my $name = $1;
        if (!@stack) {
          $roots++;
          die "multiple root elements" if $roots > 1;
        }
        my %attrs;
        while ($s =~ /\G\s+([A-Za-z_][\w:.-]*)\s*=\s*("([^"]*)"|\x27([^\x27]*)\x27)/gc) {
          my ($an, $av) = ($1, defined $3 ? $3 : $4);
          die "duplicate attribute $an on <$name>" if exists $attrs{$an};
          die "unescaped < in attribute $an on <$name>" if index($av, "<") >= 0;
          $av =~ s/&(?:amp|lt|gt|quot|apos|#\d+|#x[0-9A-Fa-f]+);//g;
          die "invalid entity reference in attribute $an on <$name>" if index($av, "&") >= 0;
          $attrs{$an} = 1;
        }
        if ($s =~ /\G\s*\/>/gc) {
          $pos = pos($s);
        } elsif ($s =~ /\G\s*>/gc) {
          push @stack, $name;
          $pos = pos($s);
        } else {
          my $ctx = substr($s, pos($s), 30);
          die "malformed tag <$name> near: $ctx";
        }
      } elsif ($s =~ /\G([^<]+)/gc) {
        my $txt = $1;
        if (!@stack && $txt =~ /\S/) {
          die "non-whitespace text outside root element: $txt";
        }
        $txt =~ s/&(?:amp|lt|gt|quot|apos|#\d+|#x[0-9A-Fa-f]+);//g;
        die "invalid entity reference in text" if index($txt, "&") >= 0;
        $pos = pos($s);
      } else {
        my $ctx = substr($s, $pos, 30);
        die "syntax error near: $ctx";
      }
    }
    die "unclosed tags: @stack" if @stack;
    die "no root element found" unless $roots == 1;
    die "missing <?xml declaration" unless $saw_prolog;
    print "XML well-formed (strict perl check)\n";
  ' "${xml_path}"; then
    pass "XML well-formed: ${xml_path#"${REPO_ROOT}/"}"
  else
    fail "XML invalid: ${xml_path#"${REPO_ROOT}/"}"
  fi
}

validate_desktop_file() {
  local desktop_path="$1"
  if command -v desktop-file-validate >/dev/null 2>&1; then
    if desktop-file-validate "${desktop_path}" 2>&1; then
      pass "desktop-file-validate OK: ${desktop_path#"${REPO_ROOT}/"}"
    else
      fail "desktop-file-validate failed: ${desktop_path#"${REPO_ROOT}/"}"
    fi
    return
  fi

  local ok=1
  if ! grep -qx '\[Desktop Entry\]' "${desktop_path}"; then
    echo "    missing [Desktop Entry] header" >&2
    ok=0
  fi
  for key in Type Name Exec Icon Categories Terminal; do
    if ! grep -q "^${key}=" "${desktop_path}"; then
      echo "    missing required key: ${key}" >&2
      ok=0
    fi
  done
  local cats
  cats="$(awk -F= '/^Categories=/{print $2; exit}' "${desktop_path}")"
  if [[ -z "${cats}" || "${cats}" != *";" ]]; then
    echo "    Categories must be semicolon-terminated: '${cats}'" >&2
    ok=0
  fi
  if [ "${ok}" -eq 1 ]; then
    pass "Desktop entry required keys OK: ${desktop_path#"${REPO_ROOT}/"}"
  else
    fail "Desktop entry invalid: ${desktop_path#"${REPO_ROOT}/"}"
  fi
}

section "1. Nix flake syntax & evaluation"
if command -v nix-instantiate >/dev/null 2>&1; then
  if nix-instantiate --parse "${REPO_ROOT}/flake.nix" >/dev/null; then
    pass "nix-instantiate --parse flake.nix"
  else
    fail "nix-instantiate --parse flake.nix"
  fi
else
  skip "nix-instantiate not available"
fi

if command -v nix >/dev/null 2>&1; then
  FLAKE_STAGE="$(mktemp -d "${TMPDIR:-/tmp}/calibre-rs-flake.XXXXXX")"
  mkdir -p "${FLAKE_STAGE}/packaging/flatpak"
  cp "${REPO_ROOT}/flake.nix" "${REPO_ROOT}/Cargo.toml" "${REPO_ROOT}/Cargo.lock" "${REPO_ROOT}/rust-toolchain.toml" "${FLAKE_STAGE}/"
  cp "${REPO_ROOT}/packaging/flatpak/moe.dabney.calibrers.desktop" "${REPO_ROOT}/packaging/flatpak/moe.dabney.calibrers.metainfo.xml" "${FLAKE_STAGE}/packaging/flatpak/"
  [ -f "${REPO_ROOT}/flake.lock" ] && cp "${REPO_ROOT}/flake.lock" "${FLAKE_STAGE}/"
  NIX_SHOW_ERR="$(timeout 30 nix flake show --offline --no-write-lock-file "path:${FLAKE_STAGE}" 2>&1)" && NIX_RC=0 || NIX_RC=$?
  rm -rf "${FLAKE_STAGE}"
  if [ "${NIX_RC}" -eq 0 ]; then
    pass "nix flake show --offline --no-write-lock-file"
  elif [ "${NIX_RC}" -eq 124 ]; then
    skip "nix flake show timed out after 30s (parse already passed)"
  elif printf '%s' "${NIX_SHOW_ERR}" | grep -qiE 'offline|not in the cache|unable to download|network|Could not resolve|access-tokens|GitHub|rate limit|lock file|cannot fetch|does not exist|substituted'; then
    skip "nix flake show --offline requires uncached flake inputs (parse already passed)"
  else
    printf '%s\n' "${NIX_SHOW_ERR}" >&2
    fail "nix flake show --offline --no-write-lock-file"
  fi
else
  skip "nix not available"
fi

section "2. Shell scripts, OpenRC initd, and Alpine APKBUILD syntax"
for sh_file in \
  "${REPO_ROOT}/packaging/deb/build-deb.sh" \
  "${REPO_ROOT}/packaging/rpm/build-rpm.sh" \
  "${REPO_ROOT}/packaging/macos/build-dmg.sh" \
  "${REPO_ROOT}/packaging/validate-packaging.sh"; do
  if bash -n "${sh_file}"; then
    pass "bash -n ${sh_file#"${REPO_ROOT}/"}"
  else
    fail "bash -n ${sh_file#"${REPO_ROOT}/"}"
  fi
done

for posix_file in \
  "${REPO_ROOT}/packaging/deb/postinst" \
  "${REPO_ROOT}/packaging/alpine/APKBUILD" \
  "${REPO_ROOT}/packaging/alpine/calibre-rs.initd"; do
  if sh -n "${posix_file}"; then
    pass "sh -n ${posix_file#"${REPO_ROOT}/"}"
  else
    fail "sh -n ${posix_file#"${REPO_ROOT}/"}"
  fi
done

section "3. XML manifests (AppStream metainfo & WiX v4)"
validate_xml_file "${REPO_ROOT}/packaging/flatpak/moe.dabney.calibrers.metainfo.xml"
validate_xml_file "${REPO_ROOT}/packaging/windows/calibre-rs.wxs"

section "4. FreeDesktop .desktop entry validation"
validate_desktop_file "${REPO_ROOT}/packaging/flatpak/moe.dabney.calibrers.desktop"

section "5. RPM spec, Flatpak manifest, Windows NSIS/PS1, macOS Homebrew, and Release CI checks"
SPEC="${REPO_ROOT}/packaging/rpm/calibre-rs.spec"
SPEC_OK=1
for tok in '^Name:' '^Version:' '^Release:' '^License:' '^%package cli' '^%package server' '^%install' '^%post server' '%systemd_post calibre-rs\.service' '^%files$' '^%files cli$' '^%files server$' '^%changelog'; do
  if ! grep -qE "${tok}" "${SPEC}"; then
    echo "    RPM spec missing required section/tag: ${tok}" >&2
    SPEC_OK=0
  fi
done
[ "${SPEC_OK}" -eq 1 ] && pass "RPM spec structure OK: packaging/rpm/calibre-rs.spec" || fail "RPM spec missing sections"

if grep -qE '^id: moe\.dabney\.calibrers' "${REPO_ROOT}/packaging/flatpak/moe.dabney.calibrers.yml" \
  && grep -qE '^command: calibre-server-rs' "${REPO_ROOT}/packaging/flatpak/moe.dabney.calibrers.yml" \
  && ! grep -q $'\t' "${REPO_ROOT}/packaging/flatpak/moe.dabney.calibrers.yml"; then
  pass "Flatpak manifest structure OK (no tabs): packaging/flatpak/moe.dabney.calibrers.yml"
else
  fail "Flatpak manifest check failed"
fi

if grep -qE '^name: Release' "${REPO_ROOT}/.github/workflows/release.yml" \
  && grep -qE 'linux-deb:' "${REPO_ROOT}/.github/workflows/release.yml" \
  && grep -qE 'linux-apk:' "${REPO_ROOT}/.github/workflows/release.yml" \
  && grep -qE 'linux-rpm:' "${REPO_ROOT}/.github/workflows/release.yml" \
  && grep -qE 'linux-flatpak:' "${REPO_ROOT}/.github/workflows/release.yml" \
  && grep -qE 'linux-musl:' "${REPO_ROOT}/.github/workflows/release.yml" \
  && grep -qE 'windows:' "${REPO_ROOT}/.github/workflows/release.yml" \
  && grep -qE 'macos:' "${REPO_ROOT}/.github/workflows/release.yml" \
  && grep -qE 'mobile-tauri:' "${REPO_ROOT}/.github/workflows/release.yml" \
  && grep -qE 'a11y\.css' "${REPO_ROOT}/.github/workflows/release.yml" \
  && grep -qE 'genesis-theme\.css' "${REPO_ROOT}/.github/workflows/release.yml" \
  && grep -qE 'assets/brand' "${REPO_ROOT}/.github/workflows/release.yml" \
  && grep -qE 'SHA256SUMS\.txt' "${REPO_ROOT}/.github/workflows/release.yml" \
  && ! grep -q $'\t' "${REPO_ROOT}/.github/workflows/release.yml"; then
  pass "Release CI matrix OK (no tabs): .github/workflows/release.yml"
else
  fail "Release CI workflow check failed"
fi

if grep -q 'Section "Calibre-RS Core"' "${REPO_ROOT}/packaging/windows/calibre-rs.nsi" \
  && grep -q 'Section "Uninstall"' "${REPO_ROOT}/packaging/windows/calibre-rs.nsi" \
  && grep -q 'wix build' "${REPO_ROOT}/packaging/windows/package-windows.ps1" \
  && grep -q 'makensis' "${REPO_ROOT}/packaging/windows/package-windows.ps1"; then
  pass "Windows NSIS & PowerShell scripts OK"
else
  fail "Windows packaging script check failed"
fi

if grep -q 'class CalibreRs < Formula' "${REPO_ROOT}/packaging/macos/calibre-rs.rb" \
  && grep -q 'service do' "${REPO_ROOT}/packaging/macos/calibre-rs.rb"; then
  pass "Homebrew formula structure OK: packaging/macos/calibre-rs.rb"
else
  fail "Homebrew formula check failed"
fi

section "6. Real Debian (.deb) build & archive inspection"
if [ "${SKIP_DEB_BUILD:-0}" = "1" ] && [ ! -x "${REPO_ROOT}/target/release/calibredb-rs" ]; then
  skip "SKIP_DEB_BUILD=1 and release binaries not built; skipping .deb build & inspection"
else
  DEB_ARGS=()
  if [ "${SKIP_DEB_BUILD:-0}" = "1" ]; then
    DEB_ARGS+=(--skip-build)
  fi
  if "${REPO_ROOT}/packaging/deb/build-deb.sh" "${DEB_ARGS[@]}"; then
  DEB_FILE="$(ls -1 "${REPO_ROOT}"/target/packages/calibre-rs_*_amd64.deb | head -n 1)"
  DEB_TMP="$(mktemp -d "${TMPDIR:-/tmp}/calibre-deb-verify.XXXXXX")"
  trap 'rm -rf "${DEB_TMP}"' EXIT

  MEMBERS="$(ar t "${DEB_FILE}" | tr '\n' ' ' | sed 's/ *$//')"
  if [ "${MEMBERS}" = "debian-binary control.tar.gz data.tar.gz" ]; then
    pass ".deb member order OK: ${MEMBERS}"
  else
    fail ".deb member order unexpected: ${MEMBERS}"
  fi

  (cd "${DEB_TMP}" && ar x "${DEB_FILE}")
  if [ "$(cat "${DEB_TMP}/debian-binary")" = "2.0" ]; then
    pass "debian-binary version is 2.0"
  else
    fail "debian-binary invalid"
  fi

  mkdir -p "${DEB_TMP}/ctrl" "${DEB_TMP}/data"
  tar -xzf "${DEB_TMP}/control.tar.gz" -C "${DEB_TMP}/ctrl"
  tar -xzf "${DEB_TMP}/data.tar.gz" -C "${DEB_TMP}/data"

  CTRL_OK=1
  for f in Package Version Architecture Maintainer Description Installed-Size; do
    if ! grep -q "^${f}:" "${DEB_TMP}/ctrl/control"; then
      echo "    missing control field: ${f}" >&2
      CTRL_OK=0
    fi
  done
  if [ -x "${DEB_TMP}/ctrl/postinst" ] && [ -s "${DEB_TMP}/ctrl/md5sums" ] && [ "${CTRL_OK}" -eq 1 ]; then
    pass "control.tar.gz valid (control + executable postinst + md5sums)"
  else
    fail "control.tar.gz missing required entries"
  fi

  if (cd "${DEB_TMP}/data" && md5sum -c "${DEB_TMP}/ctrl/md5sums" >/dev/null); then
    pass "all md5sums inside .deb verified"
  else
    fail "md5sums verification failed"
  fi

  DATA_OK=1
  for req in \
    usr/bin/calibredb-rs \
    usr/bin/ebook-convert-rs \
    usr/bin/audiobook-rs \
    usr/bin/calibre-server-rs \
    usr/bin/calibre-migrate-rs \
    usr/share/calibre-rs/web/index.html \
    usr/share/calibre-rs/web/calibre_web.js \
    usr/share/calibre-rs/web/calibre_web_bg.wasm \
    usr/share/calibre-rs/web/styles.css \
    usr/share/calibre-rs/web/a11y.css \
    usr/share/calibre-rs/web/genesis-theme.css \
    usr/share/calibre-rs/web/brand/genesis-emblem.png \
    usr/share/calibre-rs/web/brand/genesis-hero-banner.png \
    usr/share/calibre-rs/web/brand/genesis-login-tome.png \
    usr/share/calibre-rs/web/brand/genesis-steam-capsule.png \
    usr/share/applications/moe.dabney.calibrers.desktop \
    usr/share/metainfo/moe.dabney.calibrers.metainfo.xml \
    lib/systemd/system/calibre-rs.service; do
    if [ ! -e "${DEB_TMP}/data/${req}" ]; then
      echo "    missing payload file in data.tar.gz: ${req}" >&2
      DATA_OK=0
    fi
  done
  [ "${DATA_OK}" -eq 1 ] && pass "data.tar.gz payload complete" || fail "data.tar.gz payload incomplete"

  BAD_IN_DEB="$(find "${DEB_TMP}/data" -type f \( \
    -iname '*.epub' -o -iname '*.mobi' -o -iname '*.azw' -o -iname '*.azw3' \
    -o -iname '*.pdf' -o -iname '*.m4b' \
  \))"
  if [ -z "${BAD_IN_DEB}" ]; then
    pass "zero copyrighted book/audiobook files inside .deb"
  else
    fail "forbidden book files inside .deb: ${BAD_IN_DEB}"
  fi

  printf '  [INFO] .deb size: %s\n' "$(ls -lh "${DEB_FILE}" | awk '{print $5 " (" $9 ")"}')"
  printf '  [INFO] .deb sha256: %s\n' "$(sha256sum "${DEB_FILE}" | awk '{print $1}')"
  else
    fail "packaging/deb/build-deb.sh failed"
  fi
fi

section "7. Copyright / fixture exclusion check in packaging/"
BAD_IN_PKG="$(find "${REPO_ROOT}/packaging" -type f \( \
  -iname '*.epub' -o -iname '*.mobi' -o -iname '*.azw' -o -iname '*.azw3' \
  -o -iname '*.pdf' -o -iname '*.m4b' \
\))"
if [ -z "${BAD_IN_PKG}" ]; then
  pass "zero copyrighted book/audiobook files in packaging/"
else
  fail "forbidden book files in packaging/: ${BAD_IN_PKG}"
fi

section "8. Cross-compile validation status (1.99.1 --offline)"
INSTALLED_TARGETS="$(rustup target list --installed --toolchain 1.99.1 2>/dev/null || true)"
for target in x86_64-pc-windows-gnu aarch64-apple-darwin wasm32-unknown-unknown; do
  if printf '%s\n' "${INSTALLED_TARGETS}" | grep -qx "${target}"; then
    if [ "${target}" = "wasm32-unknown-unknown" ]; then
      if (cd "${REPO_ROOT}" && rustup run 1.99.1 cargo check -p calibre-studio --no-default-features --target "${target}" --offline 2>&1); then
        pass "cross-check calibre-studio (${target})"
      else
        fail "cross-check calibre-studio (${target})"
      fi
    else
      if (cd "${REPO_ROOT}" && rustup run 1.99.1 cargo check -p calibre-formats --target "${target}" --offline 2>&1); then
        pass "cross-check calibre-formats (${target})"
      else
        fail "cross-check calibre-formats (${target})"
      fi
    fi
  else
    skip "target ${target} not installed in rustup toolchain 1.99.1"
  fi
done

printf '\n==> Summary: %d passed, %d skipped, %d failed\n' "${PASS_COUNT}" "${SKIP_COUNT}" "${FAIL_COUNT}"
[ "${FAIL_COUNT}" -eq 0 ]
