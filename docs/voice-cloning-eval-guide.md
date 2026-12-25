# Voice Cloning Multi-Clip Splicing & Cross-Model Evaluation Guide

This guide documents the reproducible Nix `voice-lab` workflow for preparing
**OmniVoice** and **Voicebox**-compliant reference clips, building per-persona
composites, maintaining held-out evaluation references, and running objective +
cross-model LLM judging without uploading private audio.

## Audio Engineering Rules

### OmniVoice Reference Clips
- **Duration:** `3.0–10.0 s` hard bounds (target **`4.0–9.5 s`**). Longer clips slow
  diffusion inference and can degrade speaker cloning fidelity.
- **Transcript:** Exact verbatim `ref_text` verified with local Whisper
  (`faster-whisper`, offline mode).
- **Cleanliness:** Single speaker, zero background music/overlap, zero clipping,
  and SNR `>= 15 dB`.

### Voicebox Compatibility
- **Composite Cap:** Voicebox enforces a hard **`30.0 s`** maximum reference audio
  duration (`0.5 s` container tolerance). Every composite in this workflow is
  capped at **`<= 28.0 s`** for comfortable margin across resamplers/containers.
- **Format:** `24,000 Hz` mono, 16-bit signed PCM WAV.
- **Preprocessing Pipeline (aligned with `backend/utils/audio.py`):**
  1. DC offset removal.
  2. High-quality resampling (`soxr_hq`) to `24 kHz` mono.
  3. Leading/trailing silence trim (`top_db = 40.0`) with bounded edge padding
     (`<= 100 ms`, never exceeding `9.5 s`).
  4. Anti-click squared-cosine fade-in (`10 ms`) and fade-out (`30 ms`).
  5. Peak normalization to **`-1 dBFS`** (`~0.891` linear).
  6. `min_rms >= 0.01` validation, zero post-scale clipping, and `200 ms` silence
     gaps between clips in composites.

### Held-Out Evaluation Isolation
- Held-out reference clips live strictly under `eval_refs/`.
- `scripts/voice_splice_and_judge.py` enforces an isolation check that aborts if
  any composite or clone prompt ever attempts to include an `eval_ref` clip.
- Prompt clips live under `samples/` and are indexed in `voice_bundle.json`.

## Reproducible Nix DevShell

Enter the self-contained tooling shell from the repository root:

```bash
nix develop .#voice-lab
```

To type-check and lint the orchestration script:

```bash
nix develop .#voice-lab --command mypy --strict scripts/voice_splice_and_judge.py
nix develop .#voice-lab --command ruff check scripts/voice_splice_and_judge.py
```

The `voice-lab` shell provides `python312`, `uv`, `ffmpeg`, `sox`,
`libsndfile`, `soxr`, `yt-dlp`, `jq`, `curl`, `mypy`, `ruff`, plus CUDA
`/run/opengl-driver/lib` runtime library paths. If `VOICE_LAB_DIR` is set to a
directory containing `.omni/lib/python*/site-packages/nvidia/*/lib`, those
shared libraries are automatically prepended to `LD_LIBRARY_PATH`.

## Running Splice, Verify & Benchmark

### 1. Splice Clips & Rebuild Bundle Manifest

```bash
nix develop .#voice-lab --command python3 scripts/voice_splice_and_judge.py splice \
  --plan <path-to-splice-plan.json> \
  --bundle-dir <path-to-omnivoice-design> \
  --tools-python <path-to-tools-venv>/bin/python \
  --hf-home <path-to-local-hf-cache> \
  --whisper-model small.en
```

This writes:
- Clean prompt WAVs under `samples/`
- Held-out evaluation WAVs under `eval_refs/`
- Voicebox-compliant (`<= 28.0 s`) composites:
  - `samples/design_aha_composite.wav`
  - `samples/design_remielle_composite.wav`
  - `samples/design_furina_composite.wav`
  - `samples/design_composite.wav`
- Updated `voice_bundle.json`, host-path-free `README.md`, and `SHA256SUMS.txt`
  (**zero automated uploads**).

### 2. Verify Integrity & Constraints

```bash
nix develop .#voice-lab --command python3 scripts/voice_splice_and_judge.py verify \
  --bundle-dir <path-to-omnivoice-design>
cd <path-to-omnivoice-design> && sha256sum -c SHA256SUMS.txt
```

### 3. Generate-and-Judge Benchmark

```bash
nix develop .#voice-lab --command python3 scripts/voice_splice_and_judge.py benchmark \
  --bundle-dir <path-to-omnivoice-design> \
  --work-dir <scratch-eval-outputs> \
  --omni-python <path-to-omni-venv>/bin/python \
  --tools-python <path-to-tools-venv>/bin/python \
  --hf-home <path-to-local-hf-cache> \
  --num-step 24 \
  --ollama-url http://127.0.0.1:11434 \
  --report-md docs/voice-cloning-eval-report.md \
  --report-json docs/voice-cloning-eval-report.json
```

Pipeline execution order guarantees clean GPU VRAM handoff:
1. **OmniVoice** synthesizes all test lines in an isolated subprocess (GPU memory
   is fully released on process exit).
2. **Whisper + Parselmouth + pyloudnorm** compute WER, F0 mean/std delta vs held-out
   references, speaking rate (words/sec), pause ratio, integrated LUFS, peak dBFS,
   and clipping counts on CPU.
3. **Resemblyzer** computes speaker cosine similarity against each persona's
   held-out `eval_refs/` on CPU.
4. **Ollama cross-model judges** dynamically query `/api/tags`, call `/api/chat`
   with a static KV-cacheable `system` message, `"think": false`, structured JSON
   schema `"format"`, streaming NDJSON (`240 s` per-chunk / `600 s` overall cap),
   `"keep_alive": "5m"` (evicting via `keep_alive: 0` only when switching models
   and after the final judge), and automatic `num_gpu = 10` for `>24 GiB` MoE
   models on 24 GB GPUs (overridable via `--num-gpu`).
5. **Optional Gemini multimodal audio judge** (`gemini-4-neon` default,
   overridable via `--gemini-model`) automatically activates when
   `GEMINI_API_KEY` is exported in the environment (sending the key strictly in
   the `x-goog-api-key` header and never printing or logging it).

To re-run only the cross-model LLM judges against already-recorded objective
metrics without re-synthesizing audio:

```bash
nix develop .#voice-lab --command python3 scripts/voice_splice_and_judge.py benchmark \
  --judge-only \
  --bundle-dir <path-to-omnivoice-design> \
  --work-dir <scratch-eval-outputs> \
  --omni-python <path-to-omni-venv>/bin/python \
  --tools-python <path-to-tools-venv>/bin/python \
  --report-md docs/voice-cloning-eval-report.md \
  --report-json docs/voice-cloning-eval-report.json
```

## Iterating With Cross-Model Feedback

1. Inspect `docs/voice-cloning-eval-report.md` and compare single-clip prompts
   against per-persona composites (`<= 28.0 s`).
2. If **cosine similarity** drops or **F0 delta** drifts, swap lower-SNR clips
   out of the persona's composite and keep clips with matched speaking register.
3. If **Whisper WER** rises above `0.05`, verify exact punctuation and casing
   in `ref_text` against the Whisper transcript, or increase `--num-step` (e.g.,
   `24 -> 32`).
4. If an Ollama judge reports VRAM OOM (e.g., a 44 GB `Q8_0` model on a 24 GB
   card), keep a smaller quant alongside a distinct second model in Ollama and
   confirm `keep_alive: 0` evicted the previous model before judging.
5. Re-run `verify` and `sha256sum -c SHA256SUMS.txt` after every bundle update.
   Never upload bundles automatically — manual private uploads are strictly
   opt-in via `publish_to_hf.sh`.
