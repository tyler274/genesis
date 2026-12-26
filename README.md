<div align="center">
  <img src="crates/calibre-web/assets/brand/genesis-hero-banner.png" alt="Genesis: As I've Written — gilded chronicle tome beneath laurel arches and a constellation sky" width="100%" />
  <h1>Genesis: As I've Written</h1>
  <p><strong>Your Living Chronicle · E-Books, Comics, Audiobooks &amp; Local AI Studio</strong></p>

[![Rust](https://img.shields.io/badge/Rust-stable%20%7C%20zero%20rusqlite-f4a6c6?style=for-the-badge&labelColor=2e1e48)](Cargo.toml)
[![SeaORM](https://img.shields.io/badge/SeaORM-2.0%20sqlx--sqlite-c98cff?style=for-the-badge&labelColor=2e1e48)](crates/calibre-db)
[![License](https://img.shields.io/badge/license-GPL--3.0--or--later-f5d69b?style=for-the-badge&labelColor=2e1e48)](https://www.gnu.org/licenses/gpl-3.0.en.html)
[![Elysian Stack](https://img.shields.io/badge/Elysian%20Stack-Genesis-e2ba6f?style=for-the-badge&labelColor=2e1e48)](https://github.com/tyler274/genesis)
[![CI](https://github.com/tyler274/genesis/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/tyler274/genesis/actions/workflows/ci.yml)
[![Cross-OS E2E](https://github.com/tyler274/genesis/actions/workflows/e2e-cross-os.yml/badge.svg?branch=main)](https://github.com/tyler274/genesis/actions/workflows/e2e-cross-os.yml)
[![Skills Drift](https://github.com/tyler274/genesis/actions/workflows/skills-drift.yml/badge.svg?branch=main)](https://github.com/tyler274/genesis/actions/workflows/skills-drift.yml)

<sub>**Elysian Stack:** [Elysian-Realm](https://github.com/tyler274/elysian-realm) · [Elysia](https://github.com/tyler274/Elysia) · [PhiLia093](https://github.com/tyler274/PhiLia093) · [ElyLD](https://github.com/tyler274/ElyLD) · [ElyMalloc](https://github.com/tyler274/ElyMalloc) · [Elysian Studio](https://github.com/tyler274/elysian-studio) · [Irontomb](https://github.com/tyler274/irontomb) · [Genesis](https://github.com/tyler274/genesis) · [Voicebox-RS](https://github.com/tyler274/voicebox-rs)</sub>

  <p>A pure-Rust, zero-<code>rusqlite</code> reimplementation and modernization of <strong>Calibre</strong> (<code>calibre-rs</code>) unified with <strong><a href="https://github.com/tyler274/voicebox-rs">Voicebox-RS</a></strong> AI narration, <strong>Mihon-parity</strong> comics &amp; manga reading, <strong>Whispersync</strong> read-along sync, <strong>150-language</strong> translation, <strong>Home Media Servers</strong>, easy <strong>Python Calibre Switchover</strong>, and verifiable <strong>single-file full-DB backups</strong>.</p>
</div>

> Internal crate, binary, schema, and package identifiers remain `calibre-rs` (`calibredb-rs`, `calibre-server-rs`, `ebook-convert-rs`, `audiobook-rs`, `calibre-migrate-rs`, `moe.dabney.calibrers`) for full script and library compatibility.
> See [docs/brand-identity-genesis.md](docs/brand-identity-genesis.md) for the *Eternal Page* &amp; *Amphoreus Parchment* design system, [docs/calibre-parity-matrix.md](docs/calibre-parity-matrix.md) for the audited parity matrix, and [docs/whispersync-validation-report.md](docs/whispersync-validation-report.md) for real-library alignment numbers.

## Highlights

- **Mihon-Parity Comics &amp; Manga Reader:** native `CBZ`, `CBT`, `CBR`, and `CB7` archive support, `ComicInfo.xml` v2.1 metadata parsing/writing, margin crop and double-page spread splitting, configurable tap zones, reader color filters (invert, sepia, grayscale, brightness/contrast), user categories, unified **Series Hub**, Mihon-compatible **Local Source** (`details.json` + chapter dirs), and tracker sync integration for **AniList, MyAnimeList (MAL), Kitsu, and MangaUpdates**.
- **Design Default Personal Voice (`~/models/omnivoice-design`):** ships ready to detect the local `Design` multi-sample voice bundle (`Design · Composite`, `Design · Aha`, `Design · Remielle`, `Design · Furina`) as the default narrator.
- **Agent Skills Integration:** built for [tyler274/agent-skills](https://github.com/tyler274/agent-skills) workflows including `irontomb-forge` and `book-narration`, with lockfile drift enforcement via `.github/workflows/skills-drift.yml`.
- **Dual-Engine Voice Cloning:** guided 3-step microphone/upload voice cloning wizard producing normalized multi-sample composite prompts playable on **both `OmniVoice` and `Qwen3-TTS 1.7B / 0.6B`**, plus neural Read-Aloud (`/api/tts/speak`).
- **AI Book Research &amp; Cover Studio:** local Ollama research (`Qwen4-35B-A3B-Uncensored-A8E4-128K` default) + Open Library verification with EPUB polishing and accessible AI/procedural cover generation carrying full screen-reader `alt` descriptions.
- **Universal Accessibility:** *Eternal Page* (dark) &amp; *Amphoreus Parchment* (light) themes, WCAG AAA high-contrast override, reduced motion, OpenDyslexic toggle, Simple Mode, plain-language `<HelpTip/>` glossary (60+ entries), full keyboard navigation, and `--screen-reader` CLI output.
- **150-Language Global i18n &amp; Gemini Translation:** covers **99.47%** of world population with **30** built-in native UI bundles, RTL mirroring, Hebrew *te'amim*/*niqqud*, Arabic *harakat*/*waqf*, Syriac, Vedic *svara*, Vietnamese tones, Japanese `<ruby>` furigana + vertical writing (`vertical-rl`), and parallel translation defaulting to **`gemini-4-neon`** (option **`gemini-4-helium`**).
- **Home Media Servers:** two-way progress sync and NFO export for **Plex, Jellyfin, Emby, Audiobookshelf (ABS), Kavita, and Komga** with strict API token masking.
- **Python Calibre Switchover:** strictly read-only auto-discovery (`global.py.json`, `gui.json`, default dirs) with `safe_copy_migrate` (leaves original untouched) and `in_place_with_backup` (creates a verified `.calibre-backup.db` first).
- **Single-File Full-DB Backups (`.calibre-backup.db`):** typed SeaORM 2.0 portable SQLite archive with SHA-256 content-addressed deduplication, `flate2` deflate compression, secret exclusion, optional Whispersync state &amp; user voices, deterministic manifest sealing, integrity verification, and lossless restore.

## Architecture Overview

```text
calibre-rs/
├── crates/
│   ├── calibre-db/        # SeaORM 2.0 + sqlx-sqlite metadata.db, Search DSL, FTS5, Tag Browser, Catalogs, Templates
│   ├── calibre-formats/   # Pure-Rust EPUB 2/3, MOBI/AZW3, PDF, DOCX, RTF, ODT, HTMLZ, FB2, CBZ, MD, HTML, TXT + Tweak Book
│   ├── calibre-cli/       # calibredb-rs, ebook-convert-rs, audiobook-rs (zero Python cold start)
│   ├── calibre-reader/    # Pure-Rust M4B ISO BMFF parser, Whispersync DP aligner, O(log n) anchor timeline
│   ├── calibre-server/    # calibre-server-rs: OPDS 1.2/2.0, Argon2id/JWT auth, Voice/Media/i18n/Parity/Backup/Migrate APIs
│   ├── calibre-devices/   # Kobo/Kindle/USB sync, Home Media Servers, Python Calibre switchover & .calibre-backup.db
│   ├── calibre-i18n/      # 150 world languages, 30 UI bundles, diacritic/furigana engine, Gemini/Ollama translator
│   ├── calibre-plugins/   # Capability-gated, fuel-metered WASM plugin sandbox (no WASI FS/net)
│   ├── calibre-studio/    # Shared WASM-safe DTOs, StudioSession, Musicals libretto parser, Voice Cloning, Research & Covers
│   ├── calibre-steam/     # Steam Deck UI adapter, Cloud sync, Rich Presence (Genesis)
│   ├── calibre-ui/        # Native egui desktop client (Genesis: As I've Written)
│   └── calibre-web/       # Standalone Leptos 0.8 WASM SPA (Eternal Page & Amphoreus Parchment themes)
├── apps/calibre-tauri/    # Standalone Tauri v2 Desktop / Android / iOS shell + mobile AI weight bundler
├── packaging/             # Flatpak, DEB, RPM, Alpine, macOS DMG, Windows NSIS/MSI, SteamPipe depots
├── docs/                  # Brand identity, upstream parity audit, validation reports
└── tests/differential/    # Differential director & GUI contract parity harness
```

**Design invariants:** `#![deny(warnings)]`, **zero `rusqlite`** (typed SeaORM 2.0 + `sqlx-sqlite` everywhere), shared `calibre-studio` and `calibre-i18n` crates compiled natively and to `wasm32-unknown-unknown`, and strict separation between public-domain CI fixtures and local read-only libraries.

## Quickstarts

### 1. Desktop (Native `egui`, Tauri v2 &amp; CLI)

```bash
# Run offline workspace tests
cargo test --workspace --offline

# Drop-in fast CLI tools
calibredb-rs --library-path /path/to/library list --for-machine
calibredb-rs discover-calibre --for-machine
calibredb-rs --library-path /path/to/library backup create --out my-library.calibre-backup.db --for-machine
calibredb-rs backup verify my-library.calibre-backup.db --for-machine
calibredb-rs backup restore my-library.calibre-backup.db --target-library ./restored
calibredb-rs languages --for-machine
calibredb-rs --library-path /path/to/library catalog --format epub --out catalog.epub

# Build Tauri v2 Desktop app (enters Nix GTK3 / WebKit2GTK-4.1 shell automatically if needed)
./apps/calibre-tauri/scripts/build-desktop-nix.sh
```

### 2. Self-Hosted Web WASM SPA

```bash
# Build Leptos 0.8 WASM bundle + Genesis theme & artwork into crates/calibre-web/dist/
bash crates/calibre-web/build.sh

# Serve with Argon2id + HttpOnly cookie / Bearer JWT authentication
just serve-auth /path/to/calibre/library 8080

# Or local dev mode (no auth, loopback only)
just serve-local /path/to/calibre/library 8080
```

**OPDS 1.2 &amp; 2.0:** `/opds` (Atom XML) and `/opds/v2` (JSON) protected by Basic Auth (`Genesis OPDS` realm, default catalog title `Genesis: As I've Written`).

### 3. Android, iOS &amp; Steam Deck

```bash
# Verify shared Tauri IPC layer, mobile bundle SHA-256 checks & commercial license gate
cargo test --manifest-path apps/calibre-tauri/src-tauri/Cargo.toml --offline

# Verify Steam Deck adapter, Cloud sync & Rich Presence
cargo test --manifest-path crates/calibre-steam/Cargo.toml --offline

# Package for mobile (requires Android NDK/SDK or macOS Xcode)
./apps/calibre-tauri/scripts/build-android.sh
./apps/calibre-tauri/scripts/build-ios.sh
```

### 4. Voicebox Audiobook Studio &amp; Musical Score / Libretto Mode

Inside **Studio**, configure the GPU backend (`cutile`/`cudarc`/`cuda`/`wgpu`/`cpu`), TTS/STT engines, default **Design** voice bundle (`~/models/omnivoice-design`), **Clone Your Own Voice** dual-engine wizard, **Commercial vs. Non-Commercial** license gate (fail-closed for CC-BY-NC-4.0 weights like OmniVoice), resumable SHA-256 model downloads, live SSE progress, A/B take switching, and non-blocking mid-run chunk revisions.

Open **Studio → ♫ Musical Score / Libretto Mode** to parse public-domain librettos directly in WASM via `calibre_studio::parse_libretto` and render stereo 24 kHz PCM WAV + `FFMETADATA1` chapters + sealed `ReadAlongBundle` natively.

### 5. Public CI vs. Local-Only Library CI

```bash
# Public CI: zero copyrighted books, fetches 6 public-domain Project Gutenberg works
just ci-public

# Local-only CI: read-only #[ignore] corpus tests against ~/Documents/Books/Books/
just ci-local
```

Private/copyrighted book files (`.epub`, `.azw3`, `.pdf`, `.m4b`) are gitignored and never copied or staged.

## Known Host-Toolchain Notes

- **`cuda-oxide` feature:** Currently a placeholder in `voicebox-engines` pending host `rustc-dev` libraries; active GPU backends are `cutile`, `cudarc`, `cuda`, and `wgpu`.
- **Tauri desktop GTK/WebKit:** Use `apps/calibre-tauri/scripts/build-desktop-nix.sh` on NixOS to pull `webkit2gtk-4.1` and `gtk3`.
- **Differential tests:** Run `calibre-debug -e tests/differential/diff_director_and_gui.py` when checking Python-to-Rust director parity.
