# Whispersync Pure-Rust Aligner — Real-Library Validation Report

- **Date:** 2026-12-25
- **Crate:** `calibre-reader` (`crates/calibre-reader/src/whispersync.rs`)
- **Command:** `cargo test --release -p calibre-reader --test whispersync_corpus --offline -- --ignored --nocapture`
- **Offline Unit Tests:** `cargo test -p calibre-reader --offline` — **14 passed, 0 failed, 1 ignored, 0 warnings** (`7` in `reader_tests`, `7` in `whispersync_tests`, `1` `#[ignore]`d corpus suite)
- **Corpus Access:** Strictly read-only against `/home/luluco/Documents/Books/Books/` (no copyrighted files copied, modified, staged, or committed; test gracefully skips when directory is absent).
- **Dependencies:** Zero external subprocesses (`ffprobe`/`ffmpeg` not required); zero `rusqlite`; `#![deny(warnings)]`.

## Summary of Real-Library Results

### 1. Pure-Rust M4B Container Parsing (ISO BMFF)

All four real audiobooks (548 MB to 1.14 GB) were parsed directly via `parse_m4b_chapters` using seek-over-`mdat` ISO BMFF inspection with zero subprocesses in **8–18 ms** each:

| Audiobook (M4B) | File Size | Duration | Source Atom | Chapters | Parse Time |
|---|---:|---:|---|---:|---:|
| *Rise and Kill First* (Ronen Bergman) | 742.11 MB | 25.97 h | `QuickTimeTrack` | 39 | 18 ms |
| *Origins of The Wheel of Time* (Michael Livingston) | 548.47 MB | 9.60 h | `QuickTimeTrack` | 11 | 8 ms |
| *Assad or We Burn the Country* (Sam Dagher) | 1,135.62 MB | 19.87 h | `QuickTimeTrack` | 29 | 13 ms |
| *The End and the Death: Volume I* (Dan Abnett) | 1,060.65 MB | 18.56 h | `QuickTimeTrack` | 121 | 18 ms |

Sample extracted chapters from *The End and the Death: Volume I*:
- `ch[0]`: `Opening Credits` (`0.0m..0.5m`)
- `ch[1]`: `Epigraph` (`0.5m..9.7m`)
- `ch[2]`: `Part 1: Cannibal Galaxies` (`9.7m..9.9m`)
- `ch[3]`: `1. Sympathetic Magic` (`9.9m..18.0m`)
- `ch[4]`: `2. Fragments` (`18.0m..20.9m`)

### 2. Matched E-book ↔ M4B Chapter Alignment

| Pair | E-book Parse | Doc Structure | M4B Chapters | Matched (M4B / Doc) | Avg Title Sim | Avg Conf | Monotonic | Align Time |
|---|---:|---|---:|---|---:|---:|---|---:|
| *Rise and Kill First* (EPUB + M4B) | 1,086 ms | 48 ch / 15,347 blocks / 1,783,223 chars | 39 | **37/39 (94.9%)** / 37/48 (77.1%) | **1.000** | **0.955** | `true` | 38 ms |
| *Origins of The Wheel of Time* (PDF + M4B) | 98 ms | 1 ch / 937 blocks / 35,075 chars | 11 | 0/11 (0.0%) / 0/1 (0.0%) | 0.000 | 0.000 | `true` | 0 ms |
| *Assad or We Burn the Country* (PDF + M4B) | 23 ms | 3 ch / 144 blocks / 1,814 chars | 29 | 0/29 (0.0%) / 0/3 (0.0%) | 0.000 | 0.000 | `true` | 1 ms |

Sample matches from *Rise and Kill First*:
- `doc[4]='A Note on the Sources'` ↔ `m4b[1]='A Note on the Sources'` (`sim=1.00`, `conf=1.00`, `start=0.7m`)
- `doc[5]='Prologue'` ↔ `m4b[2]='Prologue'` (`sim=1.00`, `conf=1.00`, `start=6.6m`)
- `doc[6]='Chapter 1: In Blood and Fire'` ↔ `m4b[3]='Chapter 1: In Blood and Fire'` (`sim=1.00`, `conf=0.99`, `start=26.8m`)
- `doc[7]='Chapter 2: A Secret World Is Born'` ↔ `m4b[4]='Chapter 2: A Secret World Is Born'` (`sim=1.00`, `conf=0.99`, `start=72.3m`)
- `doc[8]='Chapter 3: The Bureau for Arranging Meetings with God'` ↔ `m4b[5]='Chapter 3: The Bureau for Arranging Meetings with God'` (`sim=1.00`, `conf=0.99`, `start=116.0m`)

> **Observed finding (PDF chapter splitting):** Both matched PDF pairs safely rejected false pairings instead of hallucinating alignments. `calibre-formats` currently emits *Origins of The Wheel of Time.pdf* as a single unsplit chapter (937 blocks) and *Assad or We Burn the Country.pdf* with minimal extracted text (1,814 chars across 3 chapters — likely encoded/scanned text requiring the OCR hook). Adding PDF outline/TOC chapter splitting and optional OCR fallback in a follow-up wave will unlock chapter-level Whispersync matching for PDF+M4B pairs.

### 3. 90-Chapter Omnibus Stress Test (*The Lord of the Rings* 50th Anniversary EPUB)

| Metric | Observed Value |
|---|---:|
| Parsed chapters | 90 |
| Parsed blocks | 20,129 |
| EPUB parse time | 1,092 ms |
| 50,000-span `ReadAlongBundle` build + SHA-256 seal | 1,490 ms |
| `Timeline::from_bundle` construction | 262 ms |
| 10,000 `O(log n)` binary-search seeks | 56,770 µs (**5.677 µs/seek**) |
| Offline `repair_from_bundle` (50k spans) | 1,476 ms |
| Cross-edition switch (`faithful` → `study`) | Anchor `lotr-c121-25430` → `158,398,347 ms` |
| Word-level DP on real chapter (`Copyright`, 250 timed words) | 43 aligned spans, first `conf=0.950` |

### 4. Fiction & Dense Technical Corpus Parsing

| Book | Format | Chapters | Blocks | Parse Time | Word-DP Check |
|---|---|---:|---:|---:|---|
| *Sacred and Terrible Air* | EPUB | 25 | 2,636 | 123 ms | 11 spans (`avg_conf=0.400`, 120-word prefix vs full chapter) |
| *Sacred and Terrible Air* | PDF | 1 | 6,860 | 1,457 ms | 6,619 spans (`avg_conf=0.107`, 120-word prefix vs entire PDF) |
| *Introduction to Algorithms* (2022) | EPUB | 209 | 167,376 | 6,087 ms | Parsed cleanly |
| *The Design and Implementation of the FreeBSD Operating System* (2e) | EPUB | 645 | 41,786 | 2,043 ms | Parsed cleanly |

## Verification Gate

- `cargo test -p calibre-reader --offline`: **PASS** (14 passed, 0 failed, 1 ignored, 0 warnings)
- `cargo test --release -p calibre-reader --test whispersync_corpus --offline -- --ignored --nocapture`: **PASS** (1 passed in 20.03s, 0 warnings)
- `rusqlite` references in `calibre-reader`: **0**
- Mutations to `/home/luluco/Documents/Books/`: **0** (strictly read-only `File::open`)

## Offline Unit Test Coverage (`crates/calibre-reader/tests/whispersync_tests.rs`)

1. `parses_nero_chpl_v1_and_itunes_meta_with_mdat_skip` — 64-bit `mdat` skip, `mvhd` v1, Nero `udta/chpl` v1, and iTunes `meta/ilst` tags (`©nam`, `©ART`, `©alb`).
2. `parses_nero_chpl_v0_and_mvhd_v0` — Nero `chpl` v0 and `mvhd` v0.
3. `parses_quicktime_text_chapter_track_with_utf16_and_co64` — `tref/chap`, `stts`, `stsc`, `stsz`, `co64`, UTF-16BE BOM title decoding, and QuickTime-over-`chpl` precedence.
4. `parses_quicktime_stco_32bit_offsets` — 32-bit `stco` QuickTime chapter track parsing.
5. `title_normalization_and_monotonic_chapter_alignment` — Roman-numeral normalization (`Chapter IV` ↔ `Chapter 4`), front/back-matter skipping (`Copyright`/`Opening Credits`, `Index`/`End Credits`), strict monotonicity.
6. `fuzzy_dp_transcript_alignment_drift_and_bundle_roundtrip` — Leading Whisper hallucinated words, punctuation/case/diacritic/spelling variance, deletion detection, exact UTF-8 byte & UTF-16 code-unit offsets, +9 s drift detection, `ReadAlongBundle` → `Timeline::seek` → `repair_from_bundle` round-trip.
7. `banded_dp_handles_long_chapters_over_limit` — Exercises adaptive banded DP (> 4M cells) with zero-allocation ASCII Levenshtein fast path.
