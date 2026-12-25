---
name: elysian-semver-release
description: Semantic Versioning 2.0.0 enforcement, RustDoc hygiene, Conventional Commit bump guidance, and GitHub Release-tied crates.io Trusted Publishing workflow for Elysian Realm stack repositories.
---

# Elysian SemVer 2.0.0 & Release Publishing

Use this skill whenever bumping crate versions, preparing a GitHub Release, fixing RustDoc lint failures, or auditing `.github/workflows/{semver-check,release-publish}.yml` across `elysian-realm`, `Elysia`, `PhiLia093`, `ElyLD`, and `ElyMalloc`.

## 1. Versioning Rules (SemVer 2.0.0)

- Every publishable crate follows **SemVer 2.0.0** (`MAJOR.MINOR.PATCH[-PRERELEASE][+BUILD]`).
- Git release tags use the exact form `v<version>` matching `[package].version` in `Cargo.toml`.
- Versions are **strictly monotonic**: a new release tag must sort strictly greater than the highest prior SemVer `v*` tag per SemVer 2.0.0 section 11 precedence rules (`0.1.0-alpha.2 < 0.1.0-alpha.10 < 0.1.0`).
- **Conventional Commit bump guidance**:
  - `feat!:` / `fix!:` / `BREAKING CHANGE:` -> **major** (or **minor** while `0.x.y`).
  - `feat:` / `feat(scope):` -> **minor**.
  - `fix:`, `perf:`, `refactor:` -> **patch**.
  - `docs:`, `chore:`, `ci:`, `test:` -> **none**.

## 2. Local Verification Commands

Before opening any release or metadata PR, check:

```sh
# 1. Validate SemVer grammar, monotonicity, and bump guidance
python3 -W error -B scripts/check-semver.py --self-test
python3 -W error -B scripts/check-semver.py --manifest Cargo.toml --allow-equal

# For a release tag check (fails if version equals prior tag or mismatches tag)
python3 -W error -B scripts/check-semver.py --manifest Cargo.toml --tag "vX.Y.Z"

# 2. Strict RustDoc build (zero warnings, zero broken intra-doc links)
RUSTDOCFLAGS="-D warnings -D rustdoc::broken_intra_doc_links" \
  cargo doc --no-deps --locked

# 3. Local package dry-run check only
cargo publish --dry-run --locked
```

## 3. Release-Tied Publishing Workflow

Publishing to `crates.io` runs **exclusively** inside `.github/workflows/release-publish.yml` triggered by GitHub Release `published` events (or `workflow_dispatch` with `dry_run: true`):

1. Verifies `v<Cargo.toml version> == github.event.release.tag_name` and monotonicity.
2. Builds `cargo doc --no-deps --locked` with `RUSTDOCFLAGS="-D warnings -D rustdoc::broken_intra_doc_links"`.
3. Runs `cargo test --locked`.
4. Runs `cargo publish --dry-run --locked`.
5. Publishes via `crates.io` **Trusted Publishing** configured inside the release workflow (full SHA-pinned action).

## 4. Guardrails

- Pin every GitHub Action to a **full 40-character commit SHA** with its version in a trailing comment.
- Sign off every release or version-bump commit with **`git commit -s`** (DCO 1.1, enforced by `.github/workflows/dco.yml`) and link the matching public GitHub tracking issue (`Refs #NN` on Project V2 #1).
- Use only dry-run packaging from local agent shells; live releases belong exclusively in the GitHub Actions workflow.
- Keep `Cargo.toml` metadata complete (`license`, `description`, `repository`, `documentation`, `readme`, `keywords`, `categories`, `exclude`), and avoid redundant `homepage` when identical to `repository`.
- Note `#[cfg(kani)]` modules in doc comments using inline code (`kani_proofs`) rather than bracketed intra-doc links so non-Kani `rustdoc` stays warning-free.
