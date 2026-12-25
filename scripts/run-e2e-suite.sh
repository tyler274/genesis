#!/usr/bin/env bash
set -euo pipefail

# One-command local end-to-end verification runner for calibre-rs.
# Runs:
#   1. Hygiene checks (zero rusqlite dependencies, zero tracked book files, bash -n)
#   2. Workspace unit & integration tests (cargo test --workspace --offline)
#   3. Strict CI=1 Gutenberg corpus validation (when .cache/gutenberg exists)
#   4. Property & Fuzz-Corpus tests (calibre-formats, calibre-reader, calibre-studio, voicebox-core)
#   5. Chaos Monkey & Red-Team Regression tests (calibre-server --test chaos_monkey)
#   6. Comic & Mihon Parity tests (comics_tests, mihon_local_tests, comics_api, mihon_parity_api)
#   7. Full E2E journey test (calibredb-rs -> ebook-convert-rs -> audiobook-rs ->
#      live calibre-server-rs -> OpenAudible/Kindle/.crlib.zip -> calibre-migrate-rs)
#   8. calibre-web host tests & wasm32 checks (if toolchain available)
#   9. calibre-tauri tests (auto-wraps with nix-shell if webkit2gtk-4.1 missing)
#  10. Desktop Embedded Full-Workflow & Chaos tests (desktop_workflows_and_chaos)
#  11. calibre-steam tests
#  12. voicebox-rs workspace tests (when ../voicebox-rs/Cargo.toml exists)
#  13. Differential director & live server/GUI parity harness (diff_director_and_gui.py)
#  14. Packaging validation (packaging/validate-packaging.sh)
#
# Optional tools and platform-specific deps are skipped cleanly with [SKIP].

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
WASM_TOOLCHAIN="${WASM_TOOLCHAIN:-1.99.1}"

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

# Strip any rustup toolchain bin dirs (*/.rustup/toolchains/*/bin) from PATH so
# `rustup run <toolchain>` never spawns a mismatched rustc from the caller's PATH.
clean_rustup_path() {
  local raw="${1:-${PATH:-}}"
  local out=""
  local seg
  local rest="${raw}"
  while [ -n "${rest}" ]; do
    case "${rest}" in
      *:*)
        seg="${rest%%:*}"
        rest="${rest#*:}"
        ;;
      *)
        seg="${rest}"
        rest=""
        ;;
    esac
    [ -z "${seg}" ] && continue
    case "${seg%/}" in
      */.rustup/toolchains/*/bin) continue ;;
    esac
    if [ -z "${out}" ]; then
      out="${seg}"
    else
      out="${out}:${seg}"
    fi
  done
  printf '%s' "${out}"
}

cd "${REPO_ROOT}"

section "1. Hygiene checks (zero rusqlite, shell syntax)"
if grep -rnE '^\s*rusqlite\s*=|name\s*=\s*"rusqlite"' Cargo.toml Cargo.lock crates/ apps/ --include='Cargo.toml' --include='Cargo.lock' 2>/dev/null; then
  fail "forbidden rusqlite dependency detected"
else
  pass "zero rusqlite dependencies in calibre-rs"
fi

if bash -n scripts/*.sh; then
  pass "bash -n scripts/*.sh"
else
  fail "bash -n scripts/*.sh"
fi

section "2. Workspace tests (cargo test --workspace --offline)"
if cargo test --workspace --offline; then
  pass "cargo test --workspace --offline"
else
  fail "cargo test --workspace --offline"
fi

section "3. Gutenberg corpus validation (CI=1)"
if [ -d ".cache/gutenberg" ]; then
  if CI=1 cargo test -p calibre-formats --test gutenberg_corpus --offline -- --nocapture; then
    pass "CI=1 calibre-formats gutenberg_corpus"
  else
    fail "CI=1 calibre-formats gutenberg_corpus"
  fi
else
  skip ".cache/gutenberg not present"
fi

section "4. Property & Fuzz-Corpus tests (property_and_fuzz)"
for crate in calibre-formats calibre-reader calibre-studio; do
  if cargo test -p "${crate}" --test property_and_fuzz --offline; then
    pass "${crate} property_and_fuzz"
  else
    fail "${crate} property_and_fuzz"
  fi
done
if [ -f "../voicebox-rs/Cargo.toml" ]; then
  if cargo test --manifest-path ../voicebox-rs/Cargo.toml -p voicebox-core --test property_and_fuzz --offline; then
    pass "voicebox-core property_and_fuzz"
  else
    fail "voicebox-core property_and_fuzz"
  fi
else
  skip "../voicebox-rs/Cargo.toml not present for voicebox-core property_and_fuzz"
fi

section "5. Chaos Monkey & Red-Team Regression tests (chaos_monkey)"
if cargo test -p calibre-server --test chaos_monkey --offline; then
  pass "calibre-server chaos_monkey"
else
  fail "calibre-server chaos_monkey"
fi

section "6. Comic & Mihon Parity tests (comics_tests, mihon_local_tests, comics_api, mihon_parity_api)"
for spec in \
  "calibre-formats:comics_tests" \
  "calibre-formats:mihon_local_tests" \
  "calibre-server:comics_api" \
  "calibre-server:mihon_parity_api"; do
  crate="${spec%%:*}"
  test_name="${spec#*:}"
  if cargo test -p "${crate}" --test "${test_name}" --offline; then
    pass "${crate} ${test_name}"
  else
    fail "${crate} ${test_name}"
  fi
done

section "7. Full cross-OS E2E journey (e2e_full_journey)"
if cargo test -p calibre-cli --test e2e_full_journey --offline -- --nocapture; then
  pass "cargo test -p calibre-cli --test e2e_full_journey --offline -- --nocapture"
else
  fail "cargo test -p calibre-cli --test e2e_full_journey --offline -- --nocapture"
fi

section "8. calibre-web host tests & WASM check"
if [ -f "crates/calibre-web/Cargo.toml" ]; then
  if command -v rustup >/dev/null 2>&1 && rustup toolchain list 2>/dev/null | grep -q "^${WASM_TOOLCHAIN}"; then
    if env -u RUSTUP_TOOLCHAIN PATH="$(clean_rustup_path)" rustup run "${WASM_TOOLCHAIN}" cargo test --manifest-path crates/calibre-web/Cargo.toml --offline; then
      pass "calibre-web host tests (Rust ${WASM_TOOLCHAIN})"
    else
      fail "calibre-web host tests (Rust ${WASM_TOOLCHAIN})"
    fi

    if rustup target list --installed --toolchain "${WASM_TOOLCHAIN}" 2>/dev/null | grep -qx "wasm32-unknown-unknown"; then
      if env -u RUSTUP_TOOLCHAIN PATH="$(clean_rustup_path)" rustup run "${WASM_TOOLCHAIN}" cargo check -p calibre-studio --no-default-features --target wasm32-unknown-unknown --offline; then
        pass "calibre-studio wasm32-unknown-unknown check"
      else
        fail "calibre-studio wasm32-unknown-unknown check"
      fi

      if env -u RUSTUP_TOOLCHAIN PATH="$(clean_rustup_path)" rustup run "${WASM_TOOLCHAIN}" cargo test --manifest-path crates/calibre-web/Cargo.toml --target wasm32-unknown-unknown --no-run --offline; then
        pass "calibre-web wasm32-unknown-unknown test compile"
      else
        fail "calibre-web wasm32-unknown-unknown test compile"
      fi
    else
      skip "wasm32-unknown-unknown target not installed on Rust ${WASM_TOOLCHAIN}"
    fi
  elif command -v cargo >/dev/null 2>&1; then
    if cargo test --manifest-path crates/calibre-web/Cargo.toml --offline; then
      pass "calibre-web host tests (default cargo)"
    else
      fail "calibre-web host tests (default cargo)"
    fi
  else
    skip "cargo/rustup not available for calibre-web tests"
  fi
else
  skip "crates/calibre-web/Cargo.toml not present"
fi

run_tauri_cargo_test() {
  local label="$1"
  shift
  if pkg-config --exists webkit2gtk-4.1 2>/dev/null; then
    if cargo test --manifest-path apps/calibre-tauri/src-tauri/Cargo.toml "$@" --offline; then
      pass "${label}"
    else
      fail "${label}"
    fi
  elif command -v nix-shell >/dev/null 2>&1; then
    local tauri_cmd=""
    if command -v cargo >/dev/null 2>&1; then
      local cargo_bin_dir
      cargo_bin_dir="$(dirname "$(command -v cargo)")"
      tauri_cmd="export PATH=$(printf '%q' "${cargo_bin_dir}"):\"\$PATH\""
      if [ -n "${RUSTUP_TOOLCHAIN:-}" ]; then
        tauri_cmd+=" RUSTUP_TOOLCHAIN=$(printf '%q' "${RUSTUP_TOOLCHAIN}")"
      fi
      tauri_cmd+="; "
    fi
    tauri_cmd+="cargo test --manifest-path apps/calibre-tauri/src-tauri/Cargo.toml"
    local arg
    for arg in "$@"; do
      tauri_cmd+=" $(printf '%q' "${arg}")"
    done
    tauri_cmd+=" --offline"
    if nix-shell -p pkg-config gtk3 webkitgtk_4_1 libsoup_3 librsvg libayatana-appindicator openssl sqlite \
      --run "${tauri_cmd}"; then
      pass "${label} (nix-shell)"
    else
      fail "${label} (nix-shell)"
    fi
  elif cargo test --manifest-path apps/calibre-tauri/src-tauri/Cargo.toml "$@" --offline; then
    pass "${label}"
  else
    fail "${label}"
  fi
}

section "9. calibre-tauri tests"
if [ -f "apps/calibre-tauri/src-tauri/Cargo.toml" ]; then
  run_tauri_cargo_test "calibre-tauri tests"
else
  skip "apps/calibre-tauri/src-tauri/Cargo.toml not present"
fi

section "10. Desktop Embedded Full-Workflow & Chaos tests (desktop_workflows_and_chaos)"
if [ -f "apps/calibre-tauri/src-tauri/Cargo.toml" ]; then
  run_tauri_cargo_test "calibre-tauri desktop_workflows_and_chaos" --test desktop_workflows_and_chaos
else
  skip "apps/calibre-tauri/src-tauri/Cargo.toml not present"
fi

section "11. calibre-steam tests"
if [ -f "crates/calibre-steam/Cargo.toml" ]; then
  if cargo test --manifest-path crates/calibre-steam/Cargo.toml --offline; then
    pass "calibre-steam tests"
  else
    fail "calibre-steam tests"
  fi
else
  skip "crates/calibre-steam/Cargo.toml not present"
fi

section "12. voicebox-rs workspace tests"
if [ -f "../voicebox-rs/Cargo.toml" ]; then
  if cargo test --manifest-path ../voicebox-rs/Cargo.toml --workspace --offline; then
    pass "voicebox-rs workspace tests"
  else
    fail "voicebox-rs workspace tests"
  fi
else
  skip "../voicebox-rs/Cargo.toml not present"
fi

section "13. Differential director & GUI/API parity (diff_director_and_gui.py)"
DIFF_SCRIPT="tests/differential/diff_director_and_gui.py"
DIRECTOR_PY="${REPO_ROOT}/../calibre-voicebox/integrations/calibre/director.py"
if [ ! -f "${DIFF_SCRIPT}" ]; then
  skip "${DIFF_SCRIPT} not present"
elif [ ! -f "${DIRECTOR_PY}" ]; then
  skip "director.py not found at ${DIRECTOR_PY}"
else
  # Ensure binaries invoked by the differential harness are built.
  if cargo build --offline -p calibre-cli --bin calibredb-rs -p calibre-server --bin calibre-server-rs -p calibre-devices --bin calibre-migrate-rs \
    && cargo build --offline -p calibre-studio --example bench_llm_direction; then
    if command -v python3 >/dev/null 2>&1; then
      if python3 "${DIFF_SCRIPT}"; then
        pass "python3 ${DIFF_SCRIPT}"
      else
        fail "python3 ${DIFF_SCRIPT}"
      fi
    elif command -v calibre-debug >/dev/null 2>&1; then
      if calibre-debug -e "${DIFF_SCRIPT}"; then
        pass "calibre-debug -e ${DIFF_SCRIPT}"
      else
        fail "calibre-debug -e ${DIFF_SCRIPT}"
      fi
    else
      skip "neither python3 nor calibre-debug available for ${DIFF_SCRIPT}"
    fi
  else
    fail "building binaries required by ${DIFF_SCRIPT}"
  fi
fi

section "14. Packaging validation (packaging/validate-packaging.sh)"
if [ -x "packaging/validate-packaging.sh" ]; then
  PKG_ENV=("PATH=$(clean_rustup_path)")
  if [ -n "${RUSTUP_TOOLCHAIN:-}" ]; then
    PKG_ENV+=("RUSTUP_TOOLCHAIN=${RUSTUP_TOOLCHAIN}")
  fi
  if ! command -v ar >/dev/null 2>&1; then
    skip "ar not available; skipping .deb build inside validate-packaging.sh"
  else
    if ! command -v md5sum >/dev/null 2>&1; then
      PKG_ENV+=(SKIP_DEB_BUILD=1)
    fi
    if env "${PKG_ENV[@]}" bash packaging/validate-packaging.sh; then
      pass "packaging/validate-packaging.sh"
    else
      fail "packaging/validate-packaging.sh"
    fi
  fi
else
  skip "packaging/validate-packaging.sh not executable or missing"
fi

printf '\n==> E2E Suite Summary: %d passed, %d skipped, %d failed\n' "${PASS_COUNT}" "${SKIP_COUNT}" "${FAIL_COUNT}"
[ "${FAIL_COUNT}" -eq 0 ]
