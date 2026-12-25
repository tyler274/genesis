# LLM Direction & Differential Parity Benchmark (M10.2 / `DAB-820`)

Observed live measurements collected from:

- [`crates/calibre-studio/examples/bench_llm_direction.rs`](../crates/calibre-studio/examples/bench_llm_direction.rs)
- [`tests/differential/diff_director_and_gui.py`](../tests/differential/diff_director_and_gui.py)

## Test Environment

- **Date:** 2026-12-25 (UTC)
- **GPU:** NVIDIA GeForce RTX 4090 (24,564 MiB total VRAM; ~15,519 MiB free at test time due to active host desktop/workloads)
- **Ollama endpoint:** `http://127.0.0.1:11434`
- **Pulled models discovered via `/api/tags`:**
  - `qwen3.8:27b` (`qwen35`, 27.3B, `Q4_K_M`, 17.74 GB GGUF)
  - `MobiusDevelopment/Qwen4-35B-A3B-A8E4-128K:latest` (`qwen4exp`, 56.4B, `Q8_0`, 44.10 GB GGUF)
- **Deterministic public-domain excerpt:** 3 scenes (*Pride and Prejudice* Scenes 1–2 + *The Pirates of Penzance* Scene 3), **2,964 chars**, **44 passages** (23 dialogue), **3 batches** (1 batch per scene).

## 1. Live LLM Direction Benchmark (`OllamaDirector`)

Command:

```bash
./target/debug/examples/bench_llm_direction \
  --max-scenes 3 \
  --timeout-secs 120 \
  --json-out bench_llm_result.json
```

| Model | Mode | Outcome | Wall (s) | Batches/min | LLM Calls | Retries | Schema Valid (%) | Cast Recall (%) | Adaptive `num_ctx` | Assigned Dialogue | VRAM Evicted (`keep_alive: 0`) |
| :--- | :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: |
| `qwen3.8:27b` | two-pass (`CAST` + `CUES`) | ok | 166.99 | 1.08 | 7 | 1 | 100.0% | 100.0% | 4096 | 23/23 | yes (`/api/ps` empty) |
| `qwen3.8:27b` | single-pass (`CAST_AND_CUES`) | ok | 151.02 | 1.19 | 3 | 0 | 100.0% | 100.0% | 4096 | 23/23 | yes (`/api/ps` empty) |
| `MobiusDevelopment/Qwen4-35B-A3B-A8E4-128K:latest` | single-pass (`CAST_AND_CUES`) | graceful fallback (HTTP 500 OOM) | 27.56 | 6.53 | 3 | 0 | 0.0% | 0.0% | 4096 | 0/23 | yes (`/api/ps` empty) |

### Key Observations

1. **Single-pass vs two-pass on `qwen3.8:27b`:**
   - **57% fewer LLM round-trips** (3 calls vs 7 calls) and **0 retries** (vs 1 retry in two-pass).
   - **1.11× lower wall time** (151.02 s vs 166.99 s; 1.19 vs 1.08 batches/min) even under partial CPU offload with ~15.5 GB free VRAM.
   - **100.0% schema validity**, **100.0% cast recall**, **23/23 dialogue passages assigned**, and **0 uncertain cues** in both modes.
   - **Cleaner cast precision in single-pass:** returned 7 actual speaking characters (`Elizabeth Bennet`, `Frederic`, `Mabel`, `Major-General Stanley`, `Mr. Bennet`, `Mr. Darcy`, `Mrs. Bennet`) whereas two-pass also added 3 mentioned-only non-speakers (`Bingley`, `Mr. Morris`, `Mrs. Long`).
2. **VRAM eviction verified:**
   - Between every run, `keep_alive: 0` was issued and confirmed via `GET /api/ps` returning `{"models":[]}` (GPU returned to idle 8,611 MiB used / 15,519 MiB free).
3. **Why `MobiusDevelopment/Qwen4-35B-A3B-A8E4-128K:latest` fell back:**
   - Direct diagnostic probe returned **HTTP 500** from Ollama:
     > `llama-server startup failed after projector CPU offload retry: llama-server process has terminated: exit status 1: cudaMalloc failed: out of memory`
     > `ggml_backend_buft_alloc_buffer_n_default: failed to allocate CUDA0 buffer of size 20660128640`
   - With ~15.5 GiB free on the 24 GB RTX 4090, the 44.1 GB `Q8_0` model could not allocate its 20.66 GB CUDA0 buffer.
   - `OllamaDirector` degraded gracefully without crashing — marking all 44 cues as `uncertain: true` narrator fallback and confirming eviction. This directly motivates the **M10.5** `VramResidencyPolicy` and 24 GB-VRAM-friendly `Qwen4-35B-A3B-Uncensored-A8E4-128K` (~19.5 GB) model option.
   - *Note:* In the raw JSON emitted by `bench_llm_direction`, `direction_runs[2].status` reports `"ok"` because `OllamaDirector::direct_passages` returns `Ok(DirectorOutput)` with uncertain fallbacks rather than `Err` on per-batch HTTP failures; `schema_validity_pct: 0.0` and `assigned_dialogue_cues: 0/23` reflect the HTTP 500 OOM.
4. **Adaptive `num_ctx`:**
   - Every ~1,000-char scene batch sized cleanly to the lower clamp **`4096`** instead of over-allocating 16K–128K KV caches.

## 2. End-to-End `StudioRunner` Synthesis Benchmark

| Engine | Backend | Host Backends Probed | Chunks | Wall (s) | Audio Duration (s) | RTF | Total WAV Bytes |
| :--- | :--- | :--- | ---: | ---: | ---: | ---: | ---: |
| `OmniVoiceEngine::fixture` | `cpu` | `Cpu(CPU Reference (32 threads))` | 44 | 0.122 | 78.725 | `0.0016x` | 3,780,730 |

## 3. Differential Backend & GUI/API Parity Results

Command:

```bash
calibre-debug -e tests/differential/diff_director_and_gui.py
```

Exit code: **`0`**, `"parity_ok": true`.

### Director Backend Parity (Python `director.py` vs Rust `calibre-formats` + `calibre-studio`)

| Check | Items Checked | Mismatches | Status |
| :--- | ---: | ---: | :---: |
| `quotation_spans` (smart quotes, nested, apostrophes, possessives, `'Tis`) | 6 lines | 0 | PASS |
| `passages` (*Pride and Prejudice* + *Pirates of Penzance* + technical chapter + `\n\n\n` scene breaks + >400-char splits) | 18 passages | 0 | PASS |
| `batches` (scene boundary grouping) | 4 batches | 0 | PASS |
| `spoken_text` / `apply_pronunciations` (case sensitivity, hyphenated names, invalid token rejection) | 3 cases | 0 | PASS |
| `merge_cast` (neutral baseline rotation, alias merge, narrator & ambiguous-alias rejection) | 4 cases | 0 | PASS |
| `check_cues` / `check_cast_and_cues` (alias normalization, non-dialogue rejection, ID mismatch rejection) | 3 cases | 0 | PASS |
| `adaptive_num_ctx` (4096 lower clamp, linear mid-range, 16384 upper clamp) | 3 cases | 0 | PASS |

### Live `calibre-server-rs` + `calibre-ui` / `calibre-web` Contract Parity

| Flow Step / Contract Check | Result | Notes |
| :--- | :---: | :--- |
| Auth gate (`GET /api/books` unauthenticated → 401) | PASS | `--auth-required` enforced |
| Login (`POST /api/auth/register`, `POST /api/auth/login`, `GET /api/auth/me`) | PASS | Bearer JWT + `calibre_session` cookie issued |
| Library search (`GET /api/books?q=author:Austen`) | PASS | Matches seeded disposable library |
| Whispersync position sync (`PUT`/`GET /api/sync/position/{uuid}`) | PASS | Monotonic timestamp guard rejects stale update |
| Studio job start & SSE stream (`POST .../jobs`, `GET .../events`) | PASS | 6 SSE events ending in `complete` |
| Chunk audition WAV (`GET .../chunks/{id}/audio`) | PASS | Valid `RIFF` WAV (**27,644 bytes**) |
| Mid-run revision (`POST .../revisions` → take #2) | PASS | `take_count == 2`, `active_take_index == 1` |
| A/B take switch (`POST .../select-take` 0 → 1) | PASS | Undo depth incremented |
| Undo / Redo (`POST .../undo`, `POST .../redo`) | PASS | `active_take_index` transitions `1 → 0 → 1` |
| `calibre-ui` (native `egui`) `MOODS` & `PACES` contract | PASS | Exact match with Python `director.py` |
| `calibre-web` (Leptos WASM) `StudioChunkDto` & `SubmitRevisionPayload` contract | PASS | 0 drift after Wave 9 `api_types.rs` alignment |

> **Contract fix found during this run:** Initial differential probing detected a JSON type mismatch between `calibre-web` (`pace: f32`, `pause: f32`) and `calibre-server-rs` (`pace: String`, `pause_ms: u32`). `@parity-ux-polish` aligned `crates/calibre-web/src/api_types.rs` and the re-run confirmed **0 contract drift**.

## Reproduction

```bash
# 1. Build offline parity probe & benchmark example (0 warnings)
cargo check -p calibre-studio --examples --offline
cargo build -p calibre-studio --example bench_llm_direction --offline

# 2. Run offline differential backend + live server/GUI contract parity
calibre-debug -e tests/differential/diff_director_and_gui.py

# 3. Run live Ollama direction + TTS synthesis benchmark (skips offline/missing models)
./target/debug/examples/bench_llm_direction --max-scenes 3 --timeout-secs 120
```
