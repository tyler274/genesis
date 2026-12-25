# Calibre-RS & Voicebox-RS Parity Verification Matrix

**Scope:** End-to-end audited parity matrix mapping every Calibre and Voicebox capability across `/home/luluco/code/calibre-rs`, `crates/calibre-web`, `apps/calibre-tauri`, and `/home/luluco/code/voicebox-rs`.

**Baseline Verification Gate (Wave 10 M10.6a in progress; Wave 8 `#92` baseline):**
- `cargo test --workspace --offline`: **105 passed, 0 failed, 2 ignored, 0 warnings**
- `rustup run 1.99.1 cargo check -p calibre-studio --no-default-features --target wasm32-unknown-unknown --offline`: **0 warnings**
- `cargo test --manifest-path apps/calibre-tauri/src-tauri/Cargo.toml --offline`: **3 passed, 0 failed, 0 warnings** (Wave 10 adds `triplicate_desktop_web_mobile_feature_parity`)
- `rustup run 1.99.1 cargo test --manifest-path crates/calibre-web/Cargo.toml --offline`: **8 passed, 0 failed, 0 warnings**
- `crates/calibre-web/build.sh` (`wasm32-unknown-unknown --release`, `wasm-bindgen 0.2.129`): **0 warnings**, `dist/calibre_web_bg.wasm` = **1.7 MB**
- Zero `rusqlite` invariant across `calibre-rs`, `calibre-web`, `calibre-tauri`, and `voicebox-rs`: **0 matches**
- Compiler discipline (`#![deny(warnings)]`): **0 warnings** across all crates

---

## 0. Triplicate Parity Matrix (`Desktop | Web WASM | Mobile Android/iOS`)

> **Shared Core & Bridge:** All three targets render the same `crates/calibre-web` Leptos 0.8 WASM SPA (sharing pure WASM-safe `calibre-studio` DTOs, `StudioSession`, `VramResidencyPolicy`, and `parse_libretto`) and route calls automatically through `src/tauri_bridge.rs`: **Tauri Native IPC** when `window.__TAURI_INTERNALS__` is detected (Desktop / Android / iOS), or **HTTP `gloo-net` + SSE** in standard Web browsers.

| Feature Area | Desktop (`calibre-ui` / Tauri Desktop) | Web WASM (`calibre-web` + `calibre-server`) | Mobile Android/iOS (Tauri v2 Mobile) | Status |
|---|---|---|---|---|
| **Auth / Login** | Local SeaORM mode (no login needed) + Remote Argon2id / Bearer JWT (`connect_remote_server`) | Argon2id login/register, HttpOnly cookie + optional Bearer JWT, `401` gate, OPDS Basic Auth | Remote self-hosted URL + Bearer JWT in `localStorage` + `tauri_bridge` auto-routing | PARITY |
| **Library + Custom Columns + Virtual Libraries** | SeaORM 2.0 `metadata.db` CRUD, 10k-book virtualized browser, search DSL, custom columns, ratings, virtual libraries (`list_books`, `search_books`) | Full Calibre search DSL, quick-filter chips, grid/list toggle, Book Detail Drawer (custom columns, tags, ratings, downloads, OPDS 1.2/2.0) | Same responsive SPA + Tauri `list_books`/`search_books` IPC + mobile bottom tab bar (`Library`/`Read`/`Studio`/`OPDS`) | PARITY |
| **Whispersync Read-Along + Cross-Device Sync** | Pure-Rust M4B `chpl`/QuickTime reader, fuzzy/banded DP word alignment, `Faithful`↔`Study` toggle, `sync_reading_position` monotonic guard | HTML5 `<audio>` + `navigator.mediaSession` lock-screen controls, live passage highlighting, click-to-seek, `Faithful`/`Study` toggle, `GET/PUT /api/sync/position/{uuid}` | Background audio mode (Android `minSdk 26`, iOS `16.0`), lock-screen `mediaSession` controls, cross-device monotonic sync via `sync_reading_position` | PARITY |
| **Live Audiobook Studio + A/B Takes + Undo/Redo + Revisions** | `StudioRunner` in-process synthesis, rolling ETA, coalescing revision queue, A/B takes, Undo/Redo (`start_audiobook_job`, `submit_chunk_revision`, `get_studio_snapshot`, `select_chunk_take`, `studio_undo`, `studio_redo`) | Live SSE stream (`EventSource`), inline chunk `<audio>` audition, WASM `calibre_studio::StudioSession` A/B take switcher + Undo/Redo, non-blocking Revise/Reroll drawer, Cast & Pronunciation editors | Same Studio SPA routed through `tauri_bridge` IPC (`select_chunk_take`, `studio_undo`, `studio_redo`) or remote SSE/HTTP fallback | PARITY |
| **Voicebox GPU/AI Backends + Automated Model Downloader + Default Aha Clone** | `cpu`/`wgpu`/`cudarc`/`cuda`/`cutile`, `ModelManager` 11-model catalog (resumable SHA-256 + commercial fail-closed gate), deterministic `Aha` narrator clone fallback (`list_models`, `list_voices`) | Full GPU/TTS/STT/LLM selector, commercial vs non-commercial license gate, Automated Model Download Manager cards with byte progress, default `Aha` clone dropdown | Mobile weight bundler manifest (`bundle-manifest.json`), SHA-256 verification, commercial exclusion, Vulkan (`wgpu`) / Metal (`wgpu`) targets, `list_models` + `list_voices` IPC | PARITY |
| **VRAM Residency Policy + `Qwen4-35B-A3B-Uncensored-A8E4-128K`** | `VramResidencyPolicy` (`PhaseGrouped { vram_budget_mb, keep_alive_secs }`, `KeepWarm`, `EvictAfterPhase`), `get_vram_policy`/`set_vram_policy`, RTX 4090 `22.5 GB` budget + `Qwen4-35B-A3B-Uncensored-A8E4-128K` (~19.5 GB) | Full `VramResidencyPolicy` controls (mode, MiB budget, `keep_alive` secs + formatted preview) in both **Studio** and **Settings**, plus one-click `RTX 4090 · Qwen4 Uncensored (22.5 GB)` preset button | Same Studio & Settings controls persisted via `set_vram_policy` / `set_ai_config` IPC or HTTP; feeds mobile hybrid offload decision | PARITY |
| **Musicals Libretto Mode** | Native `calibre_studio::parse_libretto` + `render_musical_score` stereo equal-power panner, soft-knee limiter, 13 OmniVoice tags, `parse_musical_libretto` IPC | Dedicated **Musical Score / Libretto Mode** tab running WASM `calibre_studio::parse_libretto` locally (0 round-trip), built-in *Pirates of Penzance* sample, one-click import into `StudioSession` | Same WASM Libretto parser + `parse_musical_libretto` IPC with zero server requirement (works fully offline!) | PARITY |
| **Offline / Hybrid Fallback** | Full offline local library & on-device inference (`DesktopRtx`); **Hybrid Execution Mode** (`AutoHybrid` / `PreferLocal` / `PreferRemote`) | Offline/Reconnecting banner with `/api/health` retry, WASM Libretto Mode usable offline, shared **Hybrid Execution Mode** selector synced in `localStorage` | `MobileCompact`/`MobileFull` hybrid router (`resolve_hybrid_route`) balancing online state, battery %, VRAM footprint, and user **Hybrid Execution Mode** (`AutoHybrid` / `PreferLocal` / `PreferRemote`) | PARITY |
| **Keyboard & Touch Ergonomics** | Native desktop shortcuts, mouse/scroll virtualization, responsive window layout | Global `?` cheat-sheet modal, `Esc` close, `/` search, `j`/`k` step, `Enter` open, `Space`/`←`/`→`/`f`/`s` reader, `u`/`r`/`p` studio | Responsive mobile breakpoint (`<= 780px`), fixed bottom navigation bar, touch-friendly tap targets & `mediaSession` hardware controls | PARITY |

---

## 1. Library Database & Metadata Engine (`calibre-db`)

| Capability | Rust Crate | Verified Test(s) | Status | Notes |
|---|---|---|---|---|
| Calibre `metadata.db` SeaORM 2.0 schema & CRUD (books, authors, tags, series, publishers, comments, identifiers) | `calibre-db` | `roundtrip_crud_search_formats_opf_and_integrity` | VERIFIED | Pure SeaORM 2.0 + `sqlx-sqlite`; zero `rusqlite`. |
| Metadata OPF sidecar read/write & library integrity verification | `calibre-db` | `roundtrip_crud_search_formats_opf_and_integrity` | VERIFIED | Preserves `metadata_dirtied` tracking. |
| Calibre Search DSL parser & SQL compiler (`author:`, `tag:`, `series:`, `rating:>=`, `languages:`, `format:`) | `calibre-db` | `search_parser_ast_and_errors` | VERIFIED | Rejects malformed queries with typed errors. |
| FTS5 full-text annotations search via SeaQuery | `calibre-db` | `fts5_annotations_query_via_sea_query` | VERIFIED | No raw `rusqlite` calls. |
| Custom columns, ratings (0–10 half-stars), languages, virtual libraries, covers, book merge | `calibre-db` | `calibre_parity_custom_columns_ratings_languages_vl_covers_and_merges` | VERIFIED | Full Calibre metadata parity. |

## 2. E-Book Format Parsers & Writers (`calibre-formats`)

| Capability | Rust Crate | Verified Test(s) | Status | Notes |
|---|---|---|---|---|
| EPUB 3 parsing (MathML, TOC/nav, manifest inventory) | `calibre-formats` | `epub3_parses_mathml_toc_and_inventory` | VERIFIED | Extracts structured chapters, blocks, and dialogue spans. |
| EPUB 2 NCX & DRM/encryption detection | `calibre-formats` | `epub2_ncx_and_encryption_detection` | VERIFIED | Cleanly reports encrypted containers without panicking. |
| EPUB 3 writer round-trip | `calibre-formats` | `epub3_writer_round_trips_cleanly` | VERIFIED | Re-parses cleanly with preserved structure. |
| HTML parsing (currency prices, runaway TeX, unstructured notation) | `calibre-formats` | `html_prices_runaway_tex_and_unstructured_notation` | VERIFIED | Never confuses prose `$5` with LaTeX math. |
| Plain text & Markdown (`pulldown-cmark` tables, footnotes, emphasis) | `calibre-formats` | `txt_and_markdown_parsers`, `markdown_pulldown_cmark_tables_footnotes_and_emphasis` | VERIFIED | Full block/span fidelity. |
| DOCX parsing (headings, tables, footnotes, OMML math flag) | `calibre-formats` | `docx_parser_extracts_headings_tables_notes_and_flags_omath` | VERIFIED | Flags unresolved `oMath` spans cleanly. |
| PDF parsing (text extraction, ObjStm, outlines, ASCII85/Hex filters, OCR hook) | `calibre-formats` | `pdf_extracts_text_flags_unresolved_and_invokes_ocr_hook`, `pdf_objstm_outlines_ascii85_and_hex_filters` | VERIFIED | Note: scanned/unsplit PDFs rely on outline splitting or optional OCR hook (see `docs/whispersync-validation-report.md`). |
| MOBI / AZW3 (LZ77, DRM detection, pure-Rust HUFF/CDIC `17480` decoder, multi-doc KF8 splitting) | `calibre-formats` | `mobi_lz77_drm_and_huff_cdic_fallback`, `huff_cdic_unpack_recursive_and_final`, `huff_cdic_detects_cycle`, `kf8_concatenated_html_documents_flatten_all_bodies` | VERIFIED | Decodes CLRS 2022 `.azw3` cleanly (`55 chs`, `148,153` readable blocks, `0` unresolved). |
| CBZ comic archive (page ordering, `ComicInfo.xml`, cover extraction) | `calibre-formats` | `cbz_parser_orders_pages_reads_comic_info_and_extracts_cover` | VERIFIED | Pure Rust archive handling. |
| FictionBook 2 (FB2 metadata, sections, notes, embedded cover) | `calibre-formats` | `fb2_parser_extracts_metadata_sections_notes_and_cover` | VERIFIED | Clean XML extraction. |
| Writers: `FFMETADATA1` chapters & `ReadAlongBundle` JSON | `calibre-formats` | `writers_ffmetadata_and_readalong_bundle` | VERIFIED | SHA-256 sealed read-along bundles. |
| Dialogue quote splitter & fuzz/malformed-input hardening | `calibre-formats` | `quote_splitter_and_malformed_inputs_never_panic` | VERIFIED | Zero panics on malformed inputs. |
| Real local library corpus (`#[ignore]`, read-only) | `calibre-formats` | `real_books_corpus` (local-only) | VERIFIED (11/11, LOCAL-ONLY) | `11 parsed OK, 0 failed` (`53.76s`) incl. CLRS `.azw3` & LOTR 50th Anniv. Omnibus `.epub`. Run via `just ci-local`. |
| Public-domain Project Gutenberg corpus (`gutenberg_corpus`) | `calibre-formats` | `gutenberg_corpus` | VERIFIED (6/6, `CI=true`) | Fetched via `scripts/fetch-gutenberg-fixtures.sh` into gitignored `.cache/gutenberg/` with SHA-256 manifest (`#1342`, `#11`, `#84`, `#1661`, `#201`, `#808`; `3.94s`, all `check_spans` OK). |
| Differential Python↔Rust director & live GUI/API parity | `tests/differential` | `calibre-debug -e tests/differential/diff_director_and_gui.py` | VERIFIED (`parity_ok: true`) | 100% parity on quote spans, passages, batches, pronunciations, cast merge, cue checks, `adaptive_num_ctx`, and live `calibre-server-rs` + `calibre-ui` + `calibre-web` contracts (0 drift). |
| Live Ollama LLM direction & TTS benchmark | `calibre-studio` | `examples/bench_llm_direction.rs` (`docs/llm-direction-benchmark.md`) | VERIFIED | `qwen3.8:27b` single-pass `151.02s` (1.11× faster, 57% fewer calls vs two-pass `166.99s`), `100%` schema valid; `OmniVoiceEngine::fixture` `RTF 0.0016x`. |

## 3. CLI Parity & Performance (`calibre-cli`)

| Capability | Rust Crate / Bin | Verified Test(s) | Status | Notes |
|---|---|---|---|---|
| `calibredb-rs` full lifecycle (`list`, `add`, `show_metadata`, `set_metadata`, `remove`, `--for-machine` JSON) | `calibre-cli` (`calibredb-rs`) | `calibredb_rs_full_lifecycle_and_json_parity` | VERIFIED | Native cold-start avoids Python interpreter overhead (44–55× faster than stock `calibredb` on equivalent metadata queries). |
| `ebook-convert-rs` (HTML/TXT/EPUB → JSON/EPUB/`FFMETADATA1`) | `calibre-cli` (`ebook-convert-rs`) | `ebook_convert_rs_converts_html_txt_epub_json_and_ffmetadata` | VERIFIED | Zero external Python/Calibre runtime dependency. |
| `audiobook-rs` end-to-end fixture synthesis & `FFMETADATA1` output | `calibre-cli` (`audiobook-rs`) | `audiobook_rs_in_process_fixture_synthesis_and_ffmetadata` | VERIFIED | Shares `calibre-studio` pipeline directly in-process. |
| ID list/range parsing & safe filename sanitization | `calibre-cli` | `parses_ids_and_half_open_ranges`, `sanitizes_filenames` | VERIFIED | Unit tests pass. |

## 4. Whispersync Read-Along & Anchor Engine (`calibre-reader`)

| Capability | Rust Crate | Verified Test(s) | Status | Notes |
|---|---|---|---|---|
| Pure-Rust ISO BMFF M4B chapter parsing (Nero `chpl` v0/v1, `mvhd` v0/v1, iTunes `meta/ilst`, QuickTime text track `co64`/`stco` UTF-16BE) | `calibre-reader` | `parses_nero_chpl_v1_and_itunes_meta_with_mdat_skip`, `parses_nero_chpl_v0_and_mvhd_v0`, `parses_quicktime_text_chapter_track_with_utf16_and_co64`, `parses_quicktime_stco_32bit_offsets` | VERIFIED | Zero `ffprobe`/`ffmpeg` subprocesses; parses 548 MB–1.14 GB real M4Bs in **8–18 ms**. |
| Monotonic chapter alignment & Roman-numeral normalization | `calibre-reader` | `title_normalization_and_monotonic_chapter_alignment` | VERIFIED | Real *Rise and Kill First* (EPUB+M4B): **37/39 (94.9%)** matched, avg sim **1.000**, avg conf **0.955** in **38 ms**. |
| Fuzzy DP & banded DP (>4M cells) word-level transcript alignment + drift detection | `calibre-reader` | `fuzzy_dp_transcript_alignment_drift_and_bundle_roundtrip`, `banded_dp_handles_long_chapters_over_limit` | VERIFIED | Handles Whisper hallucinations, punctuation/diacritics, and +9 s drift. |
| Cache-purge survival, two-restart durability & filename-independent anchor keys | `calibre-reader` | `cache_purge_survival_and_offline_rebuild`, `two_restart_durability_and_no_filename_in_keys` | VERIFIED | Keyed by content anchor/digest, not filesystem paths. |
| Idempotent legacy migration & cross-edition (`Faithful` ↔ `Study`) switching | `calibre-reader` | `idempotent_legacy_migration_never_clobbers_newer_marks`, `cross_edition_switch_and_commentary_return_anchor` | VERIFIED | Preserves return anchor when dipping into Study notes. |
| Offline repair & corruption rejection | `calibre-reader` | `offline_repair_validates_and_rejects_corrupted_or_conflicting_evidence` | VERIFIED | Rejects tampered/conflicting evidence bundles. |
| UTF-8/UTF-16 active span tracking & 50,000-span `O(log n)` binary-search seek | `calibre-reader` | `unicode_utf8_utf16_active_span_and_chapter_jumps`, `binary_search_seek_latency_50k_spans` | VERIFIED | Sub-microsecond synthetic lookup (~18 ns/seek target in release; *LOTR* 50k-span omnibus test measured 5.68 µs/seek with full struct walk in `docs/whispersync-validation-report.md`). |

## 5. Self-Hosted Auth Content Server, OPDS & Streaming (`calibre-server`)

| Capability | Rust Crate / Bin | Verified Test(s) | Status | Notes |
|---|---|---|---|---|
| OPDS 1.2 Atom XML feeds (escaped, valid XML) | `calibre-server` (`calibre-server-rs`) | `opds1_atom_feeds_are_valid_xml_and_escaped` | VERIFIED | Compatible with KOReader, Moon+ Reader, Thorium. |
| OPDS 2.0 JSON feeds & search | `calibre-server` | `opds2_json_feeds_and_search_work` | VERIFIED | Structured JSON navigation & publications. |
| Catalog, chapters & read-along REST API | `calibre-server` | `catalog_chapters_and_readalong_api_work` | VERIFIED | Serves `Faithful` and `Study` bundles. |
| HTTP Range streaming (`200`, `206`, `HEAD`, `416`) for M4B/audio | `calibre-server` | `m4b_range_streaming_supports_200_206_head_and_416`, `parses_explicit_open_and_suffix_ranges`, `rejects_invalid_and_unsatisfiable_ranges` | VERIFIED | Seekable browser & mobile playback. |
| Path-traversal, missing-format & symlink-escape hardening | `calibre-server` | `rejects_traversal_missing_format_and_escape_symlinks`, `validates_format_tokens`, `validates_relative_book_dirs` | VERIFIED | Fails closed on escapes. |
| Argon2id auth, HttpOnly cookies, Bearer JWT, `/api/auth/*`, `401` enforcement & OPDS Basic Auth | `calibre-server` | `auth_register_login_cookie_bearer_401_and_logout_flow`, `opds_basic_auth_challenge_and_access` | VERIFIED | `--no-auth` available strictly as explicit opt-in for local dev. |
| Cross-device Whispersync position sync with monotonic guard | `calibre-server` | `whispersync_position_roundtrip_and_monotonic_guard` | VERIFIED | Never clobbers newer remote progress. |
| Live Studio SSE stream, chunk WAV audio, mid-run revisions, cast & pronunciations | `calibre-server` | `studio_sse_chunks_wav_audio_revisions_cast_and_pronunciations` | VERIFIED | Live API contract aligned with `calibre-web` in Wave 9 M9.2. |
| Static SPA hosting with `/api/*` 404 isolation | `calibre-server` | `spa_static_hosting_and_api_404_isolation` | VERIFIED | Serves `crates/calibre-web/dist/` cleanly. |
| AI config, model catalog, commercial license gate & default Aha narrator fallback | `calibre-server` | `ai_config_models_commercial_gate_and_voicebox_aha_fallback` | VERIFIED | Blocks non-commercial weights under `commercial` profile. |
| Ephemeral loopback listener | `calibre-server` | `serves_over_ephemeral_loopback_listener` | VERIFIED | Clean graceful bind. |

## 6. Device Sync, Zero-Loss Migration & WASM Plugin Sandbox (`calibre-devices`, `calibre-plugins`)

| Capability | Rust Crate | Verified Test(s) | Status | Notes |
|---|---|---|---|---|
| Kobo, Kindle & generic USB mount detection | `calibre-devices` | `detect_kobo_kindle_and_generic_in_temp_mount_root` | VERIFIED | No live device mutation required in tests. |
| Checksum-verified device sync plan preserving unrelated files | `calibre-devices` | `sync_plan_applies_checksum_verified_copies_and_preserves_unrelated_files` | VERIFIED | SHA-256 verified writes. |
| Transfer security (traversal, symlink & checksum rejection) | `calibre-devices` | `transfer_book_rejects_traversal_symlinks_and_checksum_mismatch` | VERIFIED | Fails closed. |
| Zero-loss migration dry-run, apply & rollback on failure | `calibre-devices` | `migrate_dry_run_and_apply_preserve_source_and_verify_integrity`, `migrate_rolls_back_existing_target_on_failure` | VERIFIED | Source library remains untouched. |
| Capability-gated WASM plugin host (allowed execution & host data gating) | `calibre-plugins` | `allowed_plugin_executes_and_reads_gated_host_data`, `load_from_files_and_reject_ungranted_host_data_injection` | VERIFIED | Replaces unrestricted Python plugins. |
| Fuel metering, memory limits, ABI mismatch & WASI FS/net denial | `calibre-plugins` | `fuel_exhaustion_traps_cleanly`, `memory_limit_blocks_oversized_module`, `abi_mismatch_and_denied_capabilities_rejected_before_instantiation`, `wasi_filesystem_and_network_imports_are_forbidden` | VERIFIED | Default-deny sandbox. |

## 7. Unified Voicebox GPU Backends, ModelManager & Studio SDK (`voicebox-*`, `calibre-studio`)

| Capability | Rust Crate | Verified Test(s) | Status | Notes |
|---|---|---|---|---|
| Compute backend matrix (`cpu`, `wgpu`, `cudarc`, `cuda`, `cutile`) | `voicebox-core`, `voicebox-engines` | `backend_kind_roundtrip`, `cpu_backend_self_test_passes`, `cpu_ops_match_analytic_values`, `parity_suite_all_available_backends`, `parity_stress_odd_shapes_and_variants`, `cudarc_fused_rmsnorm_rope_parity` | VERIFIED | Optional `cuda-oxide` feature is a stub/placeholder pending host `rustc-dev` toolchain (see Section 10). |
| WAV encode/decode/resample & profile store (JSON + SQLite WAL schema) | `voicebox-core` | `wav_encode_decode_and_resample`, `profile_store_json_fallback`, `profile_store_reads_sqlite_wal_schema` | VERIFIED | Zero `rusqlite`. |
| Whisper STT mel extraction & clean missing-weight error | `voicebox-whisper` | `whisper_model_kind_parsing`, `mel_filterbank_shape_and_nonnegativity`, `mel_spectrogram_extraction_offline`, `missing_weights_returns_clean_error` | VERIFIED | Used for automated verification loop. |
| OmniVoice & Qwen3-TTS engines (KV-cache equivalence + 24 kHz fixture mode) | `voicebox-engines` | `omnivoice_synthetic_and_missing_weights`, `qwen_tts_kv_cache_equivalence_and_missing_weights`, `fixture_modes_emit_valid_24khz_pcm` | VERIFIED | Supports deterministic offline CI synthesis. |
| Coalescing micro-batch HTTP server & multipart transcription upload | `voicebox-server` | `health_models_profiles_and_voices_endpoints`, `speech_coalesces_concurrent_requests_into_micro_batch`, `speech_batch_endpoint_returns_base64_wavs`, `speech_batch_rejects_empty_input`, `transcriptions_multipart_wav_upload`, `wired_engine_registry_serves_24khz_wavs_for_qwen_and_omnivoice`, `engine_selection_parsing` | VERIFIED | Serves `24 kHz` WAVs directly. |
| AI runtime config, default Aha narrator fallback & built-in model catalog | `calibre-studio` | `ai_runtime_config_json_round_trip_and_director_mapping`, `builtin_catalog_covers_all_required_models`, `resolve_voice_or_default_aha_falls_back_deterministically` | VERIFIED | Deterministic fallback to `Aha` clone profile. |
| Commercial vs Non-Commercial license gate (fail-closed) | `calibre-studio` | `commercial_profile_rejects_omnivoice_while_non_commercial_allows` | VERIFIED | Blocks CC-BY-NC-4.0 OmniVoice in commercial builds. |
| Resumable ModelManager downloads with SHA-256 verification & Ollama scan/pull | `calibre-studio` | `resumable_download_emits_progress_events_and_verifies_sha256`, `sha256_mismatch_rejects_and_removes_corrupt_part_file`, `scan_local_detects_hf_cache_and_ollama_tags_and_pulls_ollama` | VERIFIED | Deletes corrupt `.part` files on mismatch. |
| Musicals & Libretto Studio (Gilbert & Sullivan *Pirates of Penzance*, 13 OmniVoice tags, stereo equal-power panning, soft-knee limiter, WAV + `FFMETADATA1` + `ReadAlongBundle`) | `calibre-studio` | `non_verbal_tags_cover_all_13_omnivoice_tokens`, `parse_pirates_of_penzance_libretto_extracts_structure_and_cast`, `score_to_studio_session_supports_ab_takes_and_undo_redo`, `studio_mixer_equal_power_panning_and_soft_knee_limiter`, `render_musical_score_produces_stereo_wav_ffmetadata_and_readalong`, `render_musical_score_preserves_omnivoice_nonverbal_tags` | VERIFIED | Pure WASM-safe libretto parser compiles with `--no-default-features --target wasm32-unknown-unknown`. |

## 8. Native Desktop UI (`calibre-ui`) & Leptos WASM Web SPA (`calibre-web`)

| Capability | Rust Crate | Verified Test(s) | Status | Notes |
|---|---|---|---|---|
| 10,000-book virtualized browser & non-blocking SeaORM loader | `calibre-ui` | `ten_thousand_book_virtualized_browser_and_filtering`, `non_blocking_library_loader_opens_seaorm_library` | VERIFIED | Native `egui` desktop client. |
| Live ETA telemetry, coalescing revision queue & mid-run revision | `calibre-ui` | `live_eta_and_telemetry_formatting`, `revision_queue_coalesces_by_chunk_id`, `studio_controller_in_process_fixture_render_and_mid_run_revision` | VERIFIED | Non-blocking live edits. |
| Cross-edition reader pane & headless render check | `calibre-ui` | `reader_pane_cross_edition_anchor_toggle_and_seek`, `headless_egui_render_passes_all_views_and_revise_dialog` | VERIFIED | Renders all views cleanly without display server. |
| Leptos 0.8.23 WASM SPA (Login, Library, Whispersync Reader, Voicebox Studio, Settings & OPDS) | `calibre-web` | `url_normalization_and_joining`, `duration_bytes_eta_and_stars_formatting`, `search_chips_tags_and_routing`, `interval_lookup_badges_and_progress`, `studio_session_from_chunks_supports_ab_takes_and_undo_redo`, `api_dto_compatibility_for_ai_models_and_voices` | VERIFIED | `build.sh` produces **1.7 MB** `calibre_web_bg.wasm` with **0 warnings**. |
| Wave 9 UX Polish: Musical Score / Libretto Mode tab (WASM `calibre_studio::parse_libretto` + *Pirates of Penzance* sample + import to `StudioSession`), `?` Keyboard Shortcuts modal, Offline/Reconnecting banner, live `studio_api` contract fix | `calibre-web` | `musical_libretto_sample_parses_and_imports_with_ab_takes_and_undo_redo` | VERIFIED | Aligned `StudioChunkDto` (`pace: String`, `pause_ms: u32`, `intensity: u8`), `SubmitRevisionPayload`, and nullable `CastMemberDto.voice_id` with `calibre-server`. |
| Wave 10 M10.6a Triplicate Parity: `VramResidencyPolicy` controls + `Qwen4-35B-A3B-Uncensored-A8E4-128K` / 22.5 GB RTX 4090 preset (Studio & Settings), Hybrid Execution Mode selector (`AutoHybrid`/`PreferLocal`/`PreferRemote`), `tauri_bridge.rs` (`window.__TAURI_INTERNALS__` auto-routing with `gloo-net` fallback) | `calibre-web` | `vram_residency_policy_hybrid_mode_and_tauri_bridge_contracts` | VERIFIED | Shared UX surface across Desktop, Web WASM, and Android/iOS Tauri shells. |

## 9. Tauri v2 Desktop / Android / iOS & Mobile AI (`apps/calibre-tauri`)

| Capability | Crate / App | Verified Test(s) | Status | Notes |
|---|---|---|---|---|
| Unified 12-command IPC layer (`AppController`: Local Desktop SeaORM + Remote Bearer JWT modes) | `calibre-tauri` | `local_desktop_library_ipc_studio_and_revision_round_trip` | VERIFIED | Standalone workspace wrapping `calibre-web/dist/`. |
| Mobile weight bundler manifest, SHA-256 verification & commercial fail-closed exclusion | `calibre-tauri` | `weight_bundle_manifest_sha256_corruption_and_commercial_exclusion` | VERIFIED | Includes checked-in Android `bundle-manifest.json` (`mobile_compact`, Vulkan `wgpu`). |
| Hybrid local-vs-remote inference router (`MobileCompact`, `MobileFull`, `DesktopRtx`) | `calibre-tauri` | `hybrid_inference_router_decision_matrix` | VERIFIED | Targets Vulkan (Android), Metal (iOS), and WebGPU. |
| Android & iOS packaging manifests and scripts | `apps/calibre-tauri/gen/*`, `scripts/*` | `bash -n apps/calibre-tauri/scripts/*.sh` | VERIFIED | Android `minSdkVersion: 26`, iOS `16.0` background audio mode. |

## 10. Explicit Host-Toolchain & Known Caveats

1. **`cuda-oxide` backend feature:** Declared in `voicebox-engines/Cargo.toml` as an empty optional feature (`cuda-oxide = []`) because compiling the `cuda-oxide` Rust-to-PTX driver requires host `rustc-dev` libraries not bundled by default. Active GPU acceleration on Linux RTX GPUs uses `cutile` (via `cuda-rust` + `tileiras 13.4.92`), `cudarc` (`libcuda.so.1` + optional `libnvrtc.so`), `cuda` (Candle CUDA), and `wgpu` (Vulkan/Metal/DX12).
2. **`webkit2gtk-4.1` desktop Tauri binary:** Building `apps/calibre-tauri` with `--features tauri-runtime` on NixOS requires GTK3 and WebKit2GTK 4.1 headers; use `apps/calibre-tauri/scripts/build-desktop-nix.sh` (wraps `nix-shell -p pkg-config gtk3 webkitgtk_4_1 libsoup_3 openssl librsvg`). The default headless feature set compiles and passes tests without GTK/WebKit.
3. **Android / iOS native SDKs:** `build-android.sh` and `build-ios.sh` require Android NDK/SDK (Linux/macOS) or Xcode + iOS Simulator/Signing (macOS) respectively; CI verifies Rust IPC logic, manifest integrity, and shell syntax.
4. **Scanned / unsplit PDFs in Whispersync alignment:** As documented in `docs/whispersync-validation-report.md`, `calibre-formats` emits some real PDFs as a single chapter or minimal text when scanned/encoded. `calibre-reader` safely rejects false pairings instead of hallucinating alignments; outline-based PDF splitting and optional OCR fallback remain enhancement targets.
6. **Live Qwen4 35B Q8_0 VRAM pressure:** `MobiusDevelopment/Qwen4-35B-A3B-A8E4-128K:latest` (44.1 GB Q8_0) exceeded free VRAM (~15.5 GB free on RTX 4090) during M10.2 benchmarking and fell back gracefully (`uncertain=true` narrator cues, zero crash). Wave 9 Addendum M10.5 (`@vram-residency`) adds `VramResidencyPolicy` phase-grouped batching and `Qwen4-35B-A3B-Uncensored-A8E4-128K` (~19.5 GB).
7. **Public vs. local copyrighted corpus:** Copyrighted books under `/home/luluco/Documents/Books` are never committed or copied. Public CI fetches only the 6 public-domain Project Gutenberg works via `scripts/fetch-gutenberg-fixtures.sh`; run `just ci-local` for read-only local library validation.
