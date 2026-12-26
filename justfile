# Genesis: As I've Written developer task runner
# Run `just --list` to inspect available recipes.

set shell := ["bash", "-euo", "pipefail", "-c"]

rustup_wasm_toolchain := env("RUSTUP_TOOLCHAIN", "1.99.1")
voicebox_dir := env("VOICEBOX_RS_DIR", "/home/luluco/code/voicebox-rs")
books_dir := env("GENESIS_LIBRARY", env("CALIBRE_LIBRARY", "/home/luluco/Documents/Books/Books"))
state_dir := env("GENESIS_STATE_DIR", env("CALIBRE_STATE_DIR", ".genesis-server-state"))

# Default recipe: show available commands
default:
    @just --list

# Run all workspace crate test suites offline
test:
    cargo test --workspace --offline

# Run genesis-web host unit tests (Rust 1.99.1)
test-wasm:
    rustup run {{rustup_wasm_toolchain}} cargo test --manifest-path crates/genesis-web/Cargo.toml --offline

# Build optimized Leptos 0.8 WASM SPA into crates/genesis-web/dist/
build-wasm:
    ./crates/genesis-web/build.sh

# Run standalone Tauri v2 mobile/desktop IPC & bundler tests
test-tauri:
    cargo test --manifest-path apps/genesis-tauri/src-tauri/Cargo.toml --offline

# Run voicebox-rs workspace tests offline
test-voicebox:
    cargo test --manifest-path {{voicebox_dir}}/Cargo.toml --workspace --offline

# Run live Ollama LLM direction & narration benchmark (requires local Ollama)
bench-llm *args:
    cargo run --release -p genesis-studio --example bench_llm_direction --offline -- {{args}}

# Run release performance benchmark suite
bench-perf:
    ./scripts/run-perf-bench.sh

# Run the full public CI verification pass (zero copyrighted books required)
ci-public: check-no-rusqlite test test-wasm build-wasm test-tauri
    rustup run {{rustup_wasm_toolchain}} cargo check -p genesis-studio --no-default-features --target wasm32-unknown-unknown --offline
    ./scripts/fetch-gutenberg-fixtures.sh
    CI=true cargo test --release -p genesis-formats --test gutenberg_corpus --offline -- --nocapture

# Run local-only read-only library CI against ~/Documents/Books/Books/
ci-local:
    ./scripts/run-local-library-ci.sh

# Serve the built WASM SPA locally without auth (development only)
serve-local library=books_dir port="8080": build-wasm
    cargo run --release -p genesis-server --bin genesis-server --offline -- \
        --host 127.0.0.1 \
        --port {{port}} \
        --library "{{library}}" \
        --state-dir "{{state_dir}}" \
        --web-dir crates/genesis-web/dist \
        --no-auth

# Serve the built WASM SPA with Argon2id + JWT/cookie auth enabled (self-hosted mode)
serve-auth library=books_dir port="8080": build-wasm
    cargo run --release -p genesis-server --bin genesis-server --offline -- \
        --host 0.0.0.0 \
        --port {{port}} \
        --library "{{library}}" \
        --state-dir "{{state_dir}}" \
        --web-dir crates/genesis-web/dist

# Enforce zero `rusqlite` across genesis, genesis-web, genesis-tauri, and voicebox-rs
check-no-rusqlite:
    @echo "==> Checking zero rusqlite references..."
    @! grep -rn "rusqlite" crates/ apps/ Cargo.toml Cargo.lock --exclude-dir=target
    @! grep -rn "rusqlite" {{voicebox_dir}}/crates {{voicebox_dir}}/Cargo.toml {{voicebox_dir}}/Cargo.lock --exclude-dir=target
    @echo "OK: zero rusqlite references found."
