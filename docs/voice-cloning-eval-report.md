# Voice Cloning Multi-Clip Splicing & Cross-Model Evaluation Report (M24)

## Environment & Scope

- **Synthesis Engine:** `omnivoice` (local bundle weights on `cuda`, `num_step=24`, model load `6.03 s`)
- **Secondary Engine Check (`Qwen3-TTS 1.7B Base`):** weights cached locally, runtime wheel `qwen_tts` not installed in active venv (skipped)
- **Uploads:** **NONE** (strictly local bundle & evaluation)
- **Eval Isolation:** Held-out reference clips live under `eval_refs/` and are never mixed into prompt clips or composites.

## Voicebox-Compliant Composites (`<= 28.0 s`)

| Composite | File | Duration (s) | Voicebox `< 30 s` | Clips |
| :--- | :--- | ---: | :---: | :--- |
| `aha` | `samples/design_aha_composite.wav` | 22.76 | PASS | `aha_2, aha_3, aha_4, aha_6` |
| `remielle` | `samples/design_remielle_composite.wav` | 24.17 | PASS | `remielle_playful, remielle_night, remielle_intimate, remielle_warm` |
| `furina` | `samples/design_furina_composite.wav` | 24.63 | PASS | `furina_etiquette, furina_star, furina_lonely, furina_happy` |
| `design` | `samples/design_composite.wav` | 23.62 | PASS | `aha_2, remielle_playful, remielle_warm, furina_etiquette` |

## Objective Synthesis Metrics vs Held-Out References

| Case | Prompt (s) | RTF | Cosine Sim | Whisper WER | F0 ΔMean (Hz) | F0 ΔStd (Hz) | Rate (w/s) | Pause | LUFS | Peak (dBFS) | Clip |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `aha__narrative` | 22.76 | 0.80x | 0.8376 | 0.000 | -4.2 | -36.5 | 1.65 | 0.30 | -17.8 | -3.16 | 0 |
| `aha__expressive` | 22.76 | 0.12x | 0.8365 | 0.000 | +92.1 | +11.7 | 2.07 | 0.38 | -15.3 | -2.74 | 0 |
| `remielle__narrative` | 24.17 | 0.13x | 0.7983 | 0.000 | -43.4 | -10.7 | 2.05 | 0.12 | -16.6 | -1.00 | 0 |
| `remielle__expressive` | 24.17 | 0.15x | 0.7884 | 0.000 | +2.0 | +2.6 | 2.50 | 0.23 | -15.6 | -1.44 | 0 |
| `furina__narrative` | 24.63 | 0.13x | 0.9257 | 0.000 | +29.5 | +22.3 | 1.86 | 0.24 | -18.0 | -3.69 | 0 |
| `furina__expressive` | 24.63 | 0.16x | 0.9168 | 0.000 | +49.2 | +23.7 | 2.27 | 0.28 | -17.6 | -2.65 | 0 |
| `design__narrative` | 23.62 | 0.16x | 0.8551 | 0.000 | -39.3 | -11.8 | 2.04 | 0.24 | -17.0 | -1.97 | 0 |
| `design__expressive` | 23.62 | 0.15x | 0.8505 | 0.000 | +58.0 | +33.1 | 2.47 | 0.27 | -15.3 | -1.72 | 0 |
| `aha_single__narrative` | 7.99 | 0.13x | 0.7780 | 0.000 | -59.7 | -38.6 | 2.06 | 0.23 | -24.5 | -5.90 | 0 |
| `aha_single__expressive` | 7.99 | 0.12x | 0.8205 | 0.000 | -21.1 | -30.2 | 2.25 | 0.36 | -24.9 | -8.01 | 0 |

## Cross-Model LLM Judge Results

### `MobiusDevelopment/Qwen4-35B-A3B-A8E4-128K:latest` (`ok`, 142.21 s, TTFT 102.74 s, `num_gpu=10`)

**Verdict:** Perfect WER (0.0%) across all 10 cases and zero clipping confirm clean synthesis and compliant voicebox usage, but speaker similarity is inconsistent (cosine 0.778–0.926) and F0 mean deltas up to 92 Hz indicate significant pitch drift, especially in expressive prompts and short-reference conditions.

| Criterion | Score (/10) |
| :--- | ---: |
| `intelligibility` | 9.5 |
| `speaker_consistency` | 7.2 |
| `prosody_match` | 6.5 |
| `loudness_hygiene` | 6.8 |
| `voicebox_compliance` | 9.0 |

**Recommendations:**
- Increase reference prompt duration for weaker personas (e.g., aha_single at ~8 s yields cosine 0.778 and −59.7 Hz F0 shift); target ≥15 s of clean, varied speech to stabilize speaker embedding extraction.
- Add per-prompt F0 normalization or pitch-contour conditioning to reduce the large mean-delta deviations (up to 92.12 Hz in aha__expressive), which suggest the model is not anchoring to the reference speaker's fundamental pitch range.
- Normalize output loudness across all cases—aha_single outputs sit at −24.5 LUFS while others cluster near −16 LUFS, creating an ~8 LU gap that will cause audible level jumps in any concatenated or batch-delivered content.

### `qwen3.8:27b` (`ok`, 123.99 s, TTFT 58.45 s)

**Verdict:** The synthesis achieves perfect intelligibility and zero clipping, but exhibits significant instability in pitch variance and loudness levels, particularly in single-prompt scenarios. Speaker consistency is strong for 'furina' but degrades for 'aha' and 'remielle' when prompt duration is reduced.

| Criterion | Score (/10) |
| :--- | ---: |
| `intelligibility` | 10.0 |
| `speaker_consistency` | 8.2 |
| `prosody_match` | 6.5 |
| `loudness_hygiene` | 8.5 |
| `voicebox_compliance` | 10.0 |

**Recommendations:**
- Increase the minimum prompt duration threshold to at least 20 seconds to stabilize F0 standard deviation and prevent pitch drift in short-form synthesis.
- Implement dynamic loudness normalization to address the 8 LUFS variance observed between composite and single-prompt cases, ensuring consistent perceived volume.
- Refine the pitch control mechanism for the 'aha' persona to reduce excessive F0 mean deltas (up to 92 Hz) in expressive modes, which may compromise naturalness.

### `gemini:gemini-4-neon` (`skipped`, 0.00 s)

**Verdict:** Skipped: GEMINI_API_KEY is not set in the environment.

## Notes

- Companion structured metrics live in `docs/voice-cloning-eval-report.json`.
- Local source paths and API credentials are intentionally excluded.
