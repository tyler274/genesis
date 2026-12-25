# Contributing to Genesis: As I've Written

Genesis (`tyler274/genesis`) is part of the **Elysian Stack** alongside [`tyler274/voicebox-rs`](https://github.com/tyler274/voicebox-rs), [`tyler274/elysian-realm`](https://github.com/tyler274/elysian-realm), and [`tyler274/agent-skills`](https://github.com/tyler274/agent-skills).

The `main` branch is protected by a GitHub ruleset: all changes land through pull requests with passing required CI checks, DCO 1.1 sign-off, and SSH/GPG commit signatures.

## Local Layout

Check out `genesis` and `voicebox-rs` as sibling directories so relative Cargo path dependencies resolve identically to CI:

```text
workspace/
├── genesis/      # https://github.com/tyler274/genesis
└── voicebox-rs/  # https://github.com/tyler274/voicebox-rs
```

## Shared Agent Skills

Sync canonical workflow skills from [`tyler274/agent-skills`](https://github.com/tyler274/agent-skills) (`irontomb-forge` and `book-narration` profiles) rather than editing generated copies under `.agents/skills/`:

```sh
python3 /path/to/agent-skills/sync.py --profile irontomb-forge --profile book-narration .
python3 /path/to/agent-skills/sync.py --check .
```

Changes under `.agents/` are checked automatically by `.github/workflows/skills-drift.yml`.

## Branches, Commits & Signatures

- Branch names: lowercase `dab-<nnn>-<short-slug>` mapped to a real Linear ticket in project `P-DAB-26`.
- Commit format: Conventional Commits (`feat(scope): ...`, `fix(scope): ...`, `docs(scope): ...`, `chore(ci): ...`).
- Sign-off & signature: every commit must carry DCO 1.1 (`git commit -s`) and a verified SSH/GPG signature.
- Zero AI attribution trailers in commits, code, or pull request descriptions.

## Pull Request Contract

Use `.github/PULL_REQUEST_TEMPLATE.md` and keep all 6 required sections filled (`## Traceability`, `## Summary`, `## Verification`, `## Unverified`, `## Impact`, `## Safety`) plus `## Proof of Functionality`.

Use `Closes DAB-<n>` only when 100% of acceptance criteria are verified on PR `HEAD`; otherwise use `Refs DAB-<n>` and link follow-up tickets in `## Unverified`.

## Verification Commands

```sh
# Hygiene, traceability script self-test & manifest checks
bash scripts/check-traceability.sh --self-test
bash scripts/check-traceability.sh --repo .

# Root workspace clippy & tests
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# Web SPA host & wasm32 checks
cargo test --manifest-path crates/calibre-web/Cargo.toml --lib
cargo check --manifest-path crates/calibre-web/Cargo.toml --target wasm32-unknown-unknown

# Strict Python typechecking for differential harnesses
mypy --strict --ignore-missing-imports tests/differential/*.py
```

## Hygiene Invariants

- Zero `rusqlite` dependencies (use typed SeaORM 2.0 + `sqlx-sqlite`).
- Zero hardcoded `/home/<user>` paths in `Cargo.toml` manifests.
- Zero copyrighted books, comics, audio recordings, model weights, secrets, or local databases committed to git.
