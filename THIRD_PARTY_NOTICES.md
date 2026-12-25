# Third-Party Notices and License Attributions

**calibre-rs** is licensed under **GPL-3.0-or-later**. This document records license attributions for third-party software, compatibility references, and optional AI model weights used across calibre-rs distributions.

> **Steam Free (Non-Commercial) Distribution Notice:** The Steam release of **calibre-rs** is **100% free (non-commercial)**. Steam builds therefore default to `DistributionProfile::NonCommercial`, which permits optional user-initiated use of **`k2-fsa/OmniVoice` (`CC-BY-NC-4.0`)** with full attribution below. No AI model weights are bundled in any Steam depot, and **zero third-party copyrighted e-books or audiobooks (`.epub`, `.pdf`, `.azw`, `.azw3`, `.mobi`, `.m4b`) may ever enter a Steam depot**.
>
> **Opt-In Commercial Toggle:** If a paid/commercial distribution is ever produced, pass `--commercial-safe` to `packaging/steam/build-steam-depots.sh` / `audit-steam-licenses.sh` (or set `CALIBRE_RS_DISTRIBUTION_PROFILE=commercial`) to switch to fail-closed `DistributionProfile::Commercial` mode, where `CC-BY-NC` weights such as `k2-fsa/OmniVoice` are excluded from Steam commercial depots and blocked at runtime.

---

## 1. Core Application & Compatibility

| Component | License | Notes |
| --- | --- | --- |
| **calibre-rs** | GPL-3.0-or-later | Pure-Rust e-book library, OPDS server, synchronized read-along engine, and audiobook studio. |
| **Calibre** (metadata schema / CLI compatibility) | GPL-3.0-only | Interoperability reference for `metadata.db` schema, OPDS 1.2/2.0 conventions, and CLI flags (`calibredb`, `ebook-convert`). calibre-rs is an independent pure-Rust reimplementation with zero Python runtime dependency. |
| **FFmpeg** (external optional system tool) | LGPL-2.1-or-later / GPL-2.0-or-later | Optional external tool invoked by users for audio transcoding/muxing; not statically linked into Steam depots. |
| **Steam Linux Runtime 3.0 (`sniper`)** | Valve Steamworks Runtime Terms | Standard container runtime environment (AppID `1628350`) provided by Steam for Linux/Steam Deck execution. |

---

## 2. Optional AI Model Weights (Downloaded On-Demand — Never Bundled in Depots)

Steam depots **do not bundle AI model weights**. Users opt in to downloading weights locally:

| Model | Source / Repository | License | Commercial Use | Role |
| --- | --- | --- | --- | --- |
| **Qwen3-TTS 1.7B Base** | `Qwen/Qwen3-TTS-12Hz-1.7B-Base` | Apache-2.0 | Permitted | Primary TTS narration engine |
| **Qwen3-TTS 0.6B Base** | `Qwen/Qwen3-TTS-12Hz-0.6B-Base` | Apache-2.0 | Permitted | Lightweight TTS narration engine |
| **Kokoro-82M** | `hexgrad/Kokoro-82M` | Apache-2.0 | Permitted | Compact low-VRAM / CPU-friendly TTS engine |
| **Whisper Base / Tiny / Large v3 Turbo** | `openai/whisper-base`, `openai/whisper-tiny`, `openai/whisper-large-v3-turbo` | MIT | Permitted | STT alignment and verification |
| **Qwen4 35B-A3B** (and Qwen3.8 27B) | `MobiusDevelopment/Qwen4-35B-A3B-A8E4-128K`, `qwen3.8:27b` (via Ollama) | Apache-2.0 | Permitted | Scene direction & cast cueing LLM |
| **OmniVoice** | `k2-fsa/OmniVoice` | **CC-BY-NC-4.0** | **Non-commercial only** | Optional expressive TTS engine with non-verbal tags (permitted in free Steam builds; blocked when `--commercial-safe` / `CALIBRE_RS_DISTRIBUTION_PROFILE=commercial`) |

### `k2-fsa/OmniVoice` Attribution (`CC-BY-NC-4.0`)

- **Model / Authors:** OmniVoice by the **k2-fsa** contributors (`k2-fsa/OmniVoice`).
- **License:** Creative Commons Attribution-NonCommercial 4.0 International (**CC-BY-NC-4.0**) — <https://creativecommons.org/licenses/by-nc/4.0/>.
- **Permitted Use:** Allowed in the **free, non-commercial** Steam release (`DistributionProfile::NonCommercial`) when downloaded directly by the user; **not** redistributed inside Steam depots.
- **Commercial Restriction:** Not licensed for commercial use. Under `--commercial-safe` / `CALIBRE_RS_DISTRIBUTION_PROFILE=commercial`, `k2-fsa/OmniVoice` (`CC-BY-NC-4.0`) is excluded from Steam commercial depots and blocked fail-closed by `calibre-steam` and `calibre-studio`.

---

## 3. Rust Crate Dependencies (Summary)

The workspace and standalone crates (`calibre-web`, `calibre-steam`, `calibre-tauri`) use zero `rusqlite` dependencies and rely on SeaORM 2.0 + `sqlx-sqlite` for SQLite access. Major open-source Rust dependencies and their licenses include:

| Crate Group | Representative Crates | License |
| --- | --- | --- |
| Serialization & Formats | `serde`, `serde_json`, `zip`, `chrono`, `uuid`, `urlencoding` | MIT OR Apache-2.0 |
| Database & Async | `sea-orm`, `sqlx`, `tokio`, `futures`, `reqwest`, `axum` | MIT OR Apache-2.0 |
| Cryptography & Hashing | `sha2`, `argon2`, `hmac`, `digest`, `hex` | MIT OR Apache-2.0 |
| CLI & Errors | `clap`, `anyhow`, `thiserror` | MIT OR Apache-2.0 |
| Web / WASM SPA | `leptos`, `leptos_meta`, `leptos_router`, `wasm-bindgen`, `gloo-net`, `web-sys`, `js-sys` | MIT OR Apache-2.0 |
| Desktop / Native UI | `egui`, `eframe`, `tauri` | MIT OR Apache-2.0 |
| Testing & Temp Files | `tempfile` | MIT OR Apache-2.0 |
| Plugin Sandbox | `wasmtime` (capability-gated, no WASI FS/net) | Apache-2.0 WITH LLVM-exception |

Exact resolved versions and registry checksums are recorded in `Cargo.lock`, `crates/calibre-web/Cargo.lock`, and `crates/calibre-steam/Cargo.lock`.

---

## 4. License Text References

- **GPL-3.0-or-later:** <https://www.gnu.org/licenses/gpl-3.0.en.html>
- **Apache-2.0:** <https://www.apache.org/licenses/LICENSE-2.0>
- **MIT:** <https://opensource.org/licenses/MIT>
- **CC-BY-NC-4.0:** <https://creativecommons.org/licenses/by-nc/4.0/>

---

## 5. Contact & Source Offer

Corresponding source code for `calibre-rs` (GPL-3.0-or-later) is available at <https://github.com/tyler274/genesis>.
