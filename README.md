<div align="center">
  <img src="crates/genesis-web/assets/brand/genesis-hero-banner.png" alt="Genesis: As I've Written — gilded chronicle tome beneath laurel arches and a constellation sky" width="100%" />
  <h1>Genesis: As I've Written</h1>
  <p><strong>Your Living Chronicle · E-Books, Comics, Audiobooks &amp; Local AI Studio</strong></p>

[![Rust](https://img.shields.io/badge/Rust-stable%20%7C%20zero%20rusqlite-f4a6c6?style=for-the-badge&labelColor=2e1e48)](Cargo.toml)
[![SeaORM](https://img.shields.io/badge/SeaORM-2.0%20sqlx--sqlite-c98cff?style=for-the-badge&labelColor=2e1e48)](crates/genesis-db)
[![License](https://img.shields.io/badge/license-GPL--3.0--or--later-f5d69b?style=for-the-badge&labelColor=2e1e48)](https://www.gnu.org/licenses/gpl-3.0.en.html)
[![Elysian Stack](https://img.shields.io/badge/Elysian%20Stack-Genesis-e2ba6f?style=for-the-badge&labelColor=2e1e48)](https://github.com/tyler274/genesis)
[![CI](https://github.com/tyler274/genesis/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/tyler274/genesis/actions/workflows/ci.yml)
[![Cross-OS E2E](https://github.com/tyler274/genesis/actions/workflows/e2e-cross-os.yml/badge.svg?branch=main)](https://github.com/tyler274/genesis/actions/workflows/e2e-cross-os.yml)
[![Skills Drift](https://github.com/tyler274/genesis/actions/workflows/skills-drift.yml/badge.svg?branch=main)](https://github.com/tyler274/genesis/actions/workflows/skills-drift.yml)

<sub>**Elysian Stack:** [Elysian-Realm](https://github.com/tyler274/elysian-realm) · [Elysia](https://github.com/tyler274/Elysia) · [PhiLia093](https://github.com/tyler274/PhiLia093) · [ElyLD](https://github.com/tyler274/ElyLD) · [ElyMalloc](https://github.com/tyler274/ElyMalloc) · [Elysian Studio](https://github.com/tyler274/elysian-studio) · [Irontomb](https://github.com/tyler274/irontomb) · [Genesis](https://github.com/tyler274/genesis) · [Voicebox-RS](https://github.com/tyler274/voicebox-rs)</sub>

  <p>A pure-Rust, zero-<code>rusqlite</code> personal library, reader, and audiobook studio uniting instant multi-format reading, <strong>Mihon-parity</strong> comics &amp; manga, <strong><a href="https://github.com/tyler274/voicebox-rs">Voicebox-RS</a></strong> local AI narration &amp; dual-engine voice cloning, <strong>Whispersync</strong> read-along sync, <strong>150-language</strong> translation, <strong>Home Media Servers</strong>, and verifiable <strong>single-file full-DB backups</strong>.</p>
</div>

> See [docs/brand-identity-genesis.md](docs/brand-identity-genesis.md) for the *Eternal Page* &amp; *Amphoreus Parchment* design system, [docs/calibre-parity-matrix.md](docs/calibre-parity-matrix.md) for the audited feature matrix, and [docs/whispersync-validation-report.md](docs/whispersync-validation-report.md) for real-library alignment results.

## Highlights

- **Fast E-Reader:** instant cached text-only resume (~306 ms verified end-to-end, zero spurious narration flashes or 404s), native `EPUB`, `AZW3`, `MOBI`, `PDF`, `DOCX`, `FB2`, `HTML`, `MD`, and `TXT` support, 2-page / 3-column spreads, rich typography controls, and synchronized highlights &amp; annotations.
- **Mihon-Parity Comics &amp; Manga Reader:** native `CBZ`, `CBT`, `CBR`, and `CB7` archives, `ComicInfo.xml` v2.1 metadata parsing/writing, margin crop, double-page spread splitting, configurable tap zones, color filters (invert, sepia, grayscale, brightness/contrast), user categories, unified **Series Hub**, Mihon-compatible **Local Source** (`details.json` + chapter dirs), and tracker sync integration for **AniList, MyAnimeList (MAL), Kitsu, and MangaUpdates**.
- **Voicebox-RS Audiobook Studio &amp; Dual-Engine Cloning:** ready to detect the local **Design** default voice bundle (`~/models/omnivoice-design` — `Design · Composite`, `Design · Aha`, `Design · Remielle`, `Design · Furina`); configurable GPU backends (`cutile` / `cudarc` / `cuda` / `wgpu` / `cpu`); guided 3-step cloning wizard producing normalized composite prompts playable on **both `OmniVoice` and `Qwen3-TTS 1.7B / 0.6B`**; neural Read-Aloud (`/api/tts/speak`); live SSE progress &amp; non-blocking mid-run chunk revisions; **Musical Score / Libretto Mode** (`genesis_studio::parse_libretto` + stereo 24 kHz PCM WAV + `FFMETADATA1` chapters + sealed `ReadAlongBundle`); and fail-closed **commercial vs. non-commercial license gating** (default free release permits attributed `CC-BY-NC-4.0` weights; opt-in `--commercial-safe` blocks them).
- **150-Language Global i18n &amp; Gemini Translation:** covers **99.47%** of world population with **30** built-in native UI bundles, RTL mirroring, Hebrew *te'amim*/*niqqud*, Arabic *harakat*/*waqf*, Syriac, Vedic *svara*, Vietnamese tones, Japanese `<ruby>` furigana + vertical writing (`vertical-rl`), and parallel translation defaulting to **`gemini-4-neon`** (option **`gemini-4-helium`**).
- **Home Media Servers:** two-way progress sync and NFO export for **Plex, Jellyfin, Emby, Audiobookshelf (ABS), Kavita, and Komga** with strict API token masking.
- **Purple-Team Security Hardening:**
  - HTTP security headers (`X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`, `Referrer-Policy: no-referrer`, `Permissions-Policy`, and `Cache-Control: no-store` on `/api/auth/*`).
  - Untrusted book/comic asset responses locked behind `Content-Security-Policy: sandbox; default-src 'none'`.
  - Sliding-window Argon2id login rate limiting (`429 Too Many Requests` + `Retry-After`) and timing-safe unknown-user verification.
  - CSRF `Origin` guard, admin RBAC, cloud metadata-IP SSRF guards, pure-Rust allowlist HTML/MathML sanitizer, and strict **64 MiB/entry + 256 MiB/archive** ZIP-bomb decompression caps.
- **Universal Accessibility:** *Eternal Page* (dark) &amp; *Amphoreus Parchment* (light) themes, WCAG AAA high-contrast override, reduced motion, OpenDyslexic toggle, Simple Mode, plain-language `<HelpTip/>` glossary (60+ entries), full keyboard navigation, and `--screen-reader` CLI output.
- **Portable Backups (`.genesis-backup.db`):** typed SeaORM 2.0 single-file SQLite archive with SHA-256 content-addressed deduplication, `flate2` deflate compression, secret exclusion, optional Whispersync state &amp; user voices, deterministic manifest sealing, integrity verification, and lossless restore (also accepts legacy `.calibre-backup.db`).
- **AI Book Research &amp; Cover Studio:** local Ollama research (`Qwen4-35B-A3B-Uncensored-A8E4-128K` default) + Open Library verification with EPUB polishing and accessible procedural/AI cover generation carrying full screen-reader `alt` descriptions.
- **Agent Skills Integration:** designed for [tyler274/agent-skills](https://github.com/tyler274/agent-skills) workflows (`irontomb-forge` and `book-narration`), with lockfile drift enforcement via `.github/workflows/skills-drift.yml`.

## Verified Performance (Release Benchmarks)

Measured in release mode via `./scripts/run-perf-bench.sh`:

| Benchmark | Baseline | Optimized | Speedup |
| :--- | ---: | ---: | ---: |
| `genesis_db.get_book_500` (mean) | `18.223 ms` | **`1.413 ms`** | **12.90×** |
| `genesis_db.list_books_500` (mean) | `97.625 ms` | **`77.707 ms`** | **1.26×** |
| `genesis_db.search_500` (p50) | `21.028 ms` | **`6.523 ms`** | **3.22×** |
| `genesis_formats.epub_120ch_parse` (74 KiB) | `234.734 ms` (`0.30 MB/s`) | **`96.400 ms`** (`0.73 MB/s`) | **2.43×** |
| `genesis_formats.coalesce_120ch` | `16.449 ms` | **`7.215 ms`** | **2.28×** |
| `genesis_server.chapters_cold` | `79.395 ms` | **`42.714 ms`** | **1.86×** |
| `genesis_server.asset_repeat_20` (mean) | `2.625 ms` | **`1.363 ms`** | **1.93×** |
| `genesis_server.comic_manifest_repeat_20` (mean) | `2.596 ms` | **`1.142 ms`** | **2.27×** |
| `genesis_server.chapters_concurrent_8` | `16.855 ms` | **`10.521 ms`** | **1.60×** |
| `genesis_web_bg.wasm` (`wasm-opt -Oz` + `strip`) | `7,480,540 B` (`7.2M`) | **`6,168,376 B` (`5.9M`)** | **−17.54%** |

<sub>`genesis_db.*` and `genesis_web_bg.wasm` numbers reflect SeaORM 2.0 `INNER JOIN` hydration and Nix `binaryen` `wasm-opt -Oz`; format/server rows are from the Wave 4 release suite. Reproduce locally with `./scripts/run-perf-bench.sh`.</sub>

## Architecture Overview

```text
genesis/
├── crates/
│   ├── genesis-db/        # SeaORM 2.0 + sqlx-sqlite metadata.db, Search DSL, FTS5, Tag Browser, Catalogs, Templates
│   ├── genesis-formats/   # Pure-Rust EPUB 2/3, MOBI/AZW3, PDF, DOCX, RTF, ODT, HTMLZ, FB2, CBZ/CBT/CBR/CB7, MD, HTML, TXT
│   ├── genesis-cli/       # genesis-db, genesis-convert, genesis-audiobook (zero Python cold start)
│   ├── genesis-reader/    # Pure-Rust M4B ISO BMFF parser, Whispersync DP aligner, O(log n) anchor timeline
│   ├── genesis-server/    # genesis-server: OPDS 1.2/2.0, Argon2id/JWT auth, security hardening, Voice/Media/i18n/Backup APIs
│   ├── genesis-devices/   # genesis-migrate: Kobo/Kindle/USB sync, Home Media Servers, Calibre import & .genesis-backup.db
│   ├── genesis-i18n/      # 150 world languages, 30 UI bundles, diacritic/furigana engine, Gemini/Ollama translator
│   ├── genesis-plugins/   # Capability-gated, fuel-metered WASM plugin sandbox (no WASI FS/net)
│   ├── genesis-studio/    # Shared WASM-safe DTOs, StudioSession, Musicals libretto parser, Voice Cloning, Research & Covers
│   ├── genesis-steam/     # Steam Deck UI adapter, Cloud sync, Rich Presence, license policy gate
│   ├── genesis-ui/        # Native egui desktop client (genesis-ui)
│   └── genesis-web/       # Standalone Leptos 0.8 WASM SPA (Eternal Page & Amphoreus Parchment themes)
├── apps/genesis-tauri/    # Standalone Tauri v2 Desktop / Android / iOS shell (genesis-desktop) + mobile AI weight bundler
├── packaging/             # Flatpak, DEB, RPM, Alpine, macOS DMG, Windows NSIS/MSI, SteamPipe depots
├── docs/                  # Brand identity, parity matrix, security & validation reports
└── tests/differential/    # Differential director & GUI contract parity harness
```

**Design invariants:** `#![deny(warnings)]`, **zero `rusqlite`** (typed SeaORM 2.0 + `sqlx-sqlite` everywhere), shared `genesis-studio` and `genesis-i18n` crates compiled natively and to `wasm32-unknown-unknown`, and strict separation between public-domain CI fixtures and local read-only libraries.

## Quickstarts

### 1. Desktop &amp; CLI (`genesis-ui`, Tauri v2, `genesis-db`)

```bash
# Run offline workspace tests
cargo test --workspace --offline

# Fast native CLI tools
genesis-db --library-path /path/to/library list --for-machine
genesis-db discover-calibre --for-machine
genesis-db --library-path /path/to/library backup create --out my-library.genesis-backup.db --for-machine
genesis-db backup verify my-library.genesis-backup.db --for-machine
genesis-db backup restore my-library.genesis-backup.db --target-library ./restored
genesis-db languages --for-machine
genesis-db --library-path /path/to/library catalog --format epub --out catalog.epub

# Build Tauri v2 Desktop app (enters Nix GTK3 / WebKit2GTK-4.1 shell automatically if needed)
./apps/genesis-tauri/scripts/build-desktop-nix.sh
```

### 2. Self-Hosted Web WASM SPA

```bash
# Build Leptos 0.8 WASM bundle + Genesis theme & artwork into crates/genesis-web/dist/
bash crates/genesis-web/build.sh

# Serve with Argon2id + HttpOnly cookie / Bearer JWT authentication
just serve-auth /path/to/library 8080

# Or local dev mode (no auth, loopback only)
just serve-local /path/to/library 8080
```

**OPDS 1.2 &amp; 2.0:** `/opds` (Atom XML) and `/opds/v2` (JSON) protected by Basic Auth (`Genesis OPDS` realm, default catalog title `Genesis: As I've Written`).

### 3. Android, iOS &amp; Steam Deck

```bash
# Verify shared Tauri IPC layer, mobile bundle SHA-256 checks & commercial license gate
cargo test --manifest-path apps/genesis-tauri/src-tauri/Cargo.toml --offline

# Verify Steam Deck adapter, Cloud sync & Rich Presence
cargo test --manifest-path crates/genesis-steam/Cargo.toml --offline

# Package for mobile (requires Android NDK/SDK or macOS Xcode)
./apps/genesis-tauri/scripts/build-android.sh
./apps/genesis-tauri/scripts/build-ios.sh
```

### 4. Voicebox Audiobook Studio &amp; Musical Score / Libretto Mode

Inside **Studio**, configure the GPU backend (`cutile` / `cudarc` / `cuda` / `wgpu` / `cpu`), TTS/STT engines, default **Design** voice bundle (`~/models/omnivoice-design`), **Clone Your Own Voice** dual-engine wizard, **Commercial vs. Non-Commercial** license gate (fail-closed for CC-BY-NC-4.0 weights like OmniVoice), resumable SHA-256 model downloads, live SSE progress, A/B take switching, and non-blocking mid-run chunk revisions.

Open **Studio → ♫ Musical Score / Libretto Mode** to parse public-domain librettos directly in WASM via `genesis_studio::parse_libretto` and render stereo 24 kHz PCM WAV + `FFMETADATA1` chapters + sealed `ReadAlongBundle` natively.

### 5. Performance Benchmarks

```bash
# Run release benchmarks across genesis-db, genesis-formats, genesis-server, and WASM bundle size
./scripts/run-perf-bench.sh
```

### 6. Public CI vs. Local-Only Library CI

```bash
# Public CI: zero copyrighted books, fetches 6 public-domain Project Gutenberg works
just ci-public

# Local-only CI: read-only #[ignore] corpus tests against ~/Documents/Books/Books/
just ci-local
```

Private/copyrighted book files (`.epub`, `.azw3`, `.pdf`, `.m4b`, `.cbz`, `.cbr`) are gitignored and never copied or staged.

## Origins &amp; Calibre Library Compatibility

Genesis began as a pure-Rust reimplementation of **Calibre** (`calibre-rs`) and preserves full, lossless compatibility with existing Calibre libraries:

- **Strictly read-only auto-discovery:** `genesis-db discover-calibre` scans `global.py.json`, `gui.json`, and standard library directories without modifying a single byte.
- **Safe copy or verified in-place migration:** `genesis-migrate` supports `safe_copy_migrate` (leaves the source Calibre library completely untouched) and `in_place_with_backup` (writes a verified `.genesis-backup.db` snapshot first).
- **Schema &amp; backup continuity:** reads and writes Calibre-compatible `metadata.db` SQLite databases, accepts legacy `.calibre-backup.db` archives during verify/restore, and falls back to legacy `calibre_session` cookies / `calibre_web_*` browser storage keys on upgrade.

## Known Host-Toolchain Notes

- **`cuda-oxide` feature:** Currently a placeholder in `voicebox-engines` pending host `rustc-dev` libraries; active GPU backends are `cutile`, `cudarc`, `cuda`, and `wgpu`.
- **Tauri desktop GTK/WebKit:** Use `apps/genesis-tauri/scripts/build-desktop-nix.sh` on NixOS to pull `webkit2gtk-4.1` and `gtk3`.
- **Differential tests:** Run `calibre-debug -e tests/differential/diff_director_and_gui.py` when checking Python-to-Rust director parity.
