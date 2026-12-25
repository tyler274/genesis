#!/usr/bin/env python3
"""Multi-clip voice splicing, Voicebox-compliant compositing, and cross-model judging.

Runs inside ``nix develop .#voice-lab`` (orchestration uses only the Python standard
library; DSP/Whisper/OmniVoice/Resemblyzer steps delegate to configured Python venvs
so ``mypy --strict`` passes cleanly with zero third-party stub requirements).

Strictly non-uploading: this script never pushes files to Hugging Face or any remote.
"""

from __future__ import annotations

import argparse
import base64
import hashlib
import json
import math
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
import wave
from collections.abc import Sequence
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import Final, TypedDict

# ---------------------------------------------------------------------------
# Voicebox + OmniVoice invariants
# ---------------------------------------------------------------------------

TARGET_SAMPLE_RATE: Final[int] = 24_000
TARGET_CHANNELS: Final[int] = 1
TARGET_SAMPLE_WIDTH: Final[int] = 2  # 16-bit PCM
MIN_CLIP_DURATION_S: Final[float] = 3.0
MAX_CLIP_DURATION_S: Final[float] = 10.0
PREFERRED_MIN_CLIP_S: Final[float] = 4.0
PREFERRED_MAX_CLIP_S: Final[float] = 9.5
MAX_COMPOSITE_DURATION_S: Final[float] = 28.0  # strictly under Voicebox's 30.0 s cap
VOICEBOX_HARD_CAP_S: Final[float] = 30.0
COMPOSITE_GAP_MS: Final[int] = 200
PEAK_TARGET_DBFS: Final[float] = -1.0
PEAK_TARGET_LINEAR: Final[float] = 10.0 ** (PEAK_TARGET_DBFS / 20.0)  # ~0.89125
MIN_RMS_LINEAR: Final[float] = 0.01  # matches Voicebox validate_reference_audio
DEFAULT_TRIM_TOP_DB: Final[float] = 40.0
DEFAULT_EDGE_PAD_MS: Final[int] = 100
DEFAULT_FADE_IN_MS: Final[int] = 10
DEFAULT_FADE_OUT_MS: Final[int] = 30
MIN_SNR_DB: Final[float] = 15.0

DEFAULT_OLLAMA_BASE_URL: Final[str] = "http://127.0.0.1:11434"
PREFERRED_OLLAMA_JUDGE_PRIMARY: Final[tuple[str, ...]] = (
    "hf.co/MobiusDevelopment/Qwen4-35B-A3B-Uncensored-A8E4-128K",
    "MobiusDevelopment/Qwen4-35B-A3B-A8E4-128K:latest",
    "MobiusDevelopment/Qwen4-35B-A3B-Uncensored-A8E4-128K:latest",
)
DEFAULT_GEMINI_BASE_URL: Final[str] = "https://generativelanguage.googleapis.com"
DEFAULT_GEMINI_MODEL: Final[str] = "gemini-4-neon"
LARGE_MODEL_SIZE_THRESHOLD_BYTES: Final[int] = 24 * 1024 * 1024 * 1024  # 24 GiB
LARGE_MODEL_DEFAULT_NUM_GPU: Final[int] = 10

VOICE_JUDGE_SYSTEM_PROMPT: Final[str] = (
    "You are an expert audio and TTS evaluation judge. Analyze sanitized "
    "voice-cloning synthesis metrics comparing OmniVoice prompts against "
    "held-out reference clips (strictly no private paths or PII). "
    "Score each criterion from 1.0 to 10.0 and respond ONLY with a JSON object "
    "matching the requested schema."
)

VOICE_JUDGE_RESPONSE_SCHEMA: Final[dict[str, object]] = {
    "type": "object",
    "required": ["scores", "verdict", "recommendations"],
    "properties": {
        "scores": {
            "type": "object",
            "required": [
                "intelligibility",
                "speaker_consistency",
                "prosody_match",
                "loudness_hygiene",
                "voicebox_compliance",
            ],
            "properties": {
                "intelligibility": {"type": "number"},
                "speaker_consistency": {"type": "number"},
                "prosody_match": {"type": "number"},
                "loudness_hygiene": {"type": "number"},
                "voicebox_compliance": {"type": "number"},
            },
        },
        "verdict": {"type": "string"},
        "recommendations": {
            "type": "array",
            "items": {"type": "string"},
        },
    },
}

PRIVATE_PATH_PATTERNS: Final[tuple[str, ...]] = (
    "/home/luluco",
    "/tmp/design-voice-ingest",
    "GEMINI_API_KEY=",
)

EVAL_TEST_LINES: Final[tuple[tuple[str, str], ...]] = (
    (
        "narrative",
        "Lantern light drifted softly across the harbor while distant bells welcomed the midnight tide.",
    ),
    (
        "expressive",
        "Wait—did you really believe the curtain had fallen? The finest act hasn't even begun!",
    ),
)


# ---------------------------------------------------------------------------
# Typed schemas
# ---------------------------------------------------------------------------


class ClipSpecDict(TypedDict):
    clip_id: str
    persona: str
    role: str  # "prompt" | "eval_ref"
    register: str
    output_name: str
    source_path: str
    start_s: float
    end_s: float
    expected_text: str
    source_label: str


class BundleExtraRef(TypedDict):
    id: str
    path: str
    transcript: str


class BundleStyleSample(TypedDict, total=False):
    id: str
    persona: str
    register: str
    path: str
    duration_s: float
    transcript: str
    sha256: str
    snr_db: float
    rms: float
    peak_dbfs: float
    source_url: str
    source_window_s: list[float]


class CompositeSpecDict(TypedDict):
    composite_id: str
    output_path: str
    clip_ids: list[str]
    duration_s: float
    gap_ms: int
    transcript: str
    sha256: str


@dataclass(frozen=True)
class WavMetrics:
    sample_rate: int
    channels: int
    sample_width_bytes: int
    num_frames: int
    duration_s: float
    rms: float
    peak_linear: float
    peak_dbfs: float
    clipping_count: int
    snr_db: float
    pause_ratio: float


@dataclass(frozen=True)
class SplicedClipRecord:
    clip_id: str
    persona: str
    role: str
    register: str
    rel_path: str
    source_label: str
    source_window_s: tuple[float, float]
    duration_s: float
    sample_rate: int
    channels: int
    bit_depth: int
    rms: float
    peak_dbfs: float
    snr_db: float
    clipping_count: int
    transcript: str
    expected_text: str
    whisper_wer_vs_expected: float | None
    sha256: str
    accepted: bool
    reject_reason: str | None = None


@dataclass(frozen=True)
class SynthesisResult:
    case_id: str
    persona: str
    prompt_label: str
    prompt_rel_path: str
    prompt_duration_s: float
    line_id: str
    target_text: str
    engine: str
    wall_s: float
    audio_duration_s: float
    rtf: float
    wav_rel_path: str
    speaker_cosine_vs_eval: float | None
    whisper_asr: str
    whisper_wer: float | None
    f0_mean_hz: float | None
    f0_std_hz: float | None
    ref_f0_mean_hz: float | None
    ref_f0_std_hz: float | None
    f0_mean_delta_hz: float | None
    f0_std_delta_hz: float | None
    speaking_rate_wps: float | None
    pause_ratio: float
    lufs: float | None
    peak_dbfs: float
    clipping_count: int
    error: str | None = None


@dataclass(frozen=True)
class JudgeVerdict:
    judge_model: str
    status: str  # "ok" | "skipped" | "error"
    latency_s: float
    ttft_s: float | None = None
    num_gpu: int | None = None
    scores: dict[str, float] = field(default_factory=dict)
    verdict: str = ""
    recommendations: list[str] = field(default_factory=list)
    raw_excerpt: str = ""
    error: str | None = None


# ---------------------------------------------------------------------------
# Pure stdlib helpers
# ---------------------------------------------------------------------------


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def normalize_words(text: str) -> str:
    cleaned = text.lower().replace("\u2019", "'").replace("'", "")
    tokens = re.findall(r"[a-z0-9]+", cleaned)
    return " ".join(tokens)


def word_error_rate(reference: str, hypothesis: str) -> float:
    ref_words = normalize_words(reference).split()
    hyp_words = normalize_words(hypothesis).split()
    if not ref_words:
        return 0.0 if not hyp_words else 1.0
    m = len(ref_words)
    n = len(hyp_words)
    dp: list[list[int]] = [[0] * (n + 1) for _ in range(m + 1)]
    for i in range(m + 1):
        dp[i][0] = i
    for j in range(n + 1):
        dp[0][j] = j
    for i in range(1, m + 1):
        for j in range(1, n + 1):
            cost = 0 if ref_words[i - 1] == hyp_words[j - 1] else 1
            dp[i][j] = min(
                dp[i - 1][j] + 1,
                dp[i][j - 1] + 1,
                dp[i - 1][j - 1] + cost,
            )
    return round(dp[m][n] / m, 4)


def sanitize_text(text: str) -> str:
    out = text
    for pat in PRIVATE_PATH_PATTERNS:
        out = out.replace(pat, "<redacted>")
    return out


def assert_no_private_paths(content: str, label: str) -> None:
    for pat in PRIVATE_PATH_PATTERNS:
        if pat in content:
            raise ValueError(f"Privacy check failed in {label}: found forbidden substring {pat!r}")


def read_wav_pcm16_stats(path: Path) -> WavMetrics:
    with wave.open(str(path), "rb") as wf:
        channels = wf.getnchannels()
        sample_width = wf.getsampwidth()
        sample_rate = wf.getframerate()
        num_frames = wf.getnframes()
        raw = wf.readframes(num_frames)
    duration_s = num_frames / sample_rate if sample_rate > 0 else 0.0
    if sample_width != 2 or num_frames == 0:
        return WavMetrics(
            sample_rate=sample_rate,
            channels=channels,
            sample_width_bytes=sample_width,
            num_frames=num_frames,
            duration_s=round(duration_s, 4),
            rms=0.0,
            peak_linear=0.0,
            peak_dbfs=-120.0,
            clipping_count=0,
            snr_db=0.0,
            pause_ratio=1.0,
        )

    import array

    samples_i16 = array.array("h")
    samples_i16.frombytes(raw)
    if sys.byteorder != "little":
        samples_i16.byteswap()
    scale = 1.0 / 32768.0
    mono: list[float]
    if channels == 1:
        mono = [s * scale for s in samples_i16]
    else:
        mono = [
            sum(samples_i16[i : i + channels]) * (scale / channels)
            for i in range(0, len(samples_i16), channels)
        ]

    n_total = len(mono)
    sum_sq = 0.0
    peak = 0.0
    clipping = 0
    for s in mono:
        a = abs(s)
        sum_sq += s * s
        peak = max(peak, a)
        if a >= 0.999:
            clipping += 1

    rms = math.sqrt(sum_sq / n_total) if n_total > 0 else 0.0
    peak_dbfs = 20.0 * math.log10(peak) if peak > 1e-9 else -120.0

    frame_len = max(1, sample_rate // 50)  # 20 ms frames
    n_win = n_total // frame_len
    frame_rms: list[float] = []
    silence_thresh = 10.0 ** (-40.0 / 20.0)
    silent_frames = 0
    for w in range(n_win):
        start = w * frame_len
        end = start + frame_len
        f_sq = 0.0
        for s in mono[start:end]:
            f_sq += s * s
        fr = math.sqrt(f_sq / frame_len)
        frame_rms.append(fr)
        if fr < silence_thresh:
            silent_frames += 1

    pause_ratio = (silent_frames / n_win) if n_win > 0 else 1.0
    if frame_rms:
        sorted_rms = sorted(frame_rms)
        p10 = max(sorted_rms[int(0.10 * (len(sorted_rms) - 1))], 1e-6)
        p90 = max(sorted_rms[int(0.90 * (len(sorted_rms) - 1))], 1e-6)
        snr_db = 20.0 * math.log10(p90 / p10)
    else:
        snr_db = 0.0

    return WavMetrics(
        sample_rate=sample_rate,
        channels=channels,
        sample_width_bytes=sample_width,
        num_frames=num_frames,
        duration_s=round(duration_s, 4),
        rms=round(rms, 6),
        peak_linear=round(peak, 6),
        peak_dbfs=round(peak_dbfs, 2),
        clipping_count=clipping,
        snr_db=round(snr_db, 2),
        pause_ratio=round(pause_ratio, 4),
    )


def concat_pcm16_wavs(
    input_paths: Sequence[Path],
    output_path: Path,
    gap_ms: int = COMPOSITE_GAP_MS,
    peak_target: float = PEAK_TARGET_LINEAR,
) -> float:
    """Concatenates 24 kHz mono 16-bit PCM WAVs with silence gaps and peak normalization."""
    import array

    chunks: list[array.array[int]] = []
    gap_samples = int(TARGET_SAMPLE_RATE * gap_ms / 1000)
    silence = array.array("h", [0] * gap_samples)

    for idx, wav_path in enumerate(input_paths):
        with wave.open(str(wav_path), "rb") as wf:
            if wf.getframerate() != TARGET_SAMPLE_RATE or wf.getnchannels() != TARGET_CHANNELS or wf.getsampwidth() != TARGET_SAMPLE_WIDTH:
                raise ValueError(
                    f"Composite input {wav_path.name} must be {TARGET_SAMPLE_RATE} Hz mono 16-bit PCM"
                )
            arr = array.array("h")
            arr.frombytes(wf.readframes(wf.getnframes()))
            if sys.byteorder != "little":
                arr.byteswap()
        if idx > 0 and gap_samples > 0:
            chunks.append(silence)
        chunks.append(arr)

    combined = array.array("h")
    for ch in chunks:
        combined.extend(ch)

    if not combined:
        raise ValueError("Cannot build empty composite WAV")

    max_abs = max(abs(v) for v in combined)
    if max_abs > 0:
        gain = (peak_target * 32767.0) / float(max_abs)
        scaled = array.array(
            "h",
            [max(-32767, min(32767, round(v * gain))) for v in combined],
        )
    else:
        scaled = combined

    duration_s = len(scaled) / float(TARGET_SAMPLE_RATE)
    if duration_s > MAX_COMPOSITE_DURATION_S:
        raise ValueError(
            f"Composite {output_path.name} duration {duration_s:.2f}s exceeds cap {MAX_COMPOSITE_DURATION_S:.2f}s"
        )

    output_path.parent.mkdir(parents=True, exist_ok=True)
    tmp_path = output_path.with_suffix(".wav.tmp")
    out_bytes = scaled
    if sys.byteorder != "little":
        out_bytes = array.array("h", scaled)
        out_bytes.byteswap()
    with wave.open(str(tmp_path), "wb") as wf:
        wf.setnchannels(TARGET_CHANNELS)
        wf.setsampwidth(TARGET_SAMPLE_WIDTH)
        wf.setframerate(TARGET_SAMPLE_RATE)
        wf.writeframes(out_bytes.tobytes())
    os.replace(tmp_path, output_path)
    return round(duration_s, 3)


def run_python_helper(
    python_bin: Path,
    code: str,
    payload: dict[str, object],
    env_overrides: dict[str, str] | None = None,
    timeout_s: int = 600,
) -> dict[str, object]:
    """Runs a self-contained JSON-in/JSON-out snippet inside a specialized Python env."""
    env = os.environ.copy()
    if env_overrides:
        env.update(env_overrides)
    with tempfile.NamedTemporaryFile("w", suffix=".json", delete=False, encoding="utf-8") as fin:
        json.dump(payload, fin)
        in_path = Path(fin.name)
    out_path = in_path.with_suffix(".out.json")
    try:
        proc = subprocess.run(
            [str(python_bin), "-c", code, str(in_path), str(out_path)],
            env=env,
            capture_output=True,
            text=True,
            timeout=timeout_s,
            check=False,
        )
        if proc.returncode != 0:
            raise RuntimeError(
                f"Helper ({python_bin.name}) failed (exit {proc.returncode}): "
                f"{proc.stderr.strip()[-1200:] or proc.stdout.strip()[-1200:]}"
            )
        raw = json.loads(out_path.read_text(encoding="utf-8"))
        if not isinstance(raw, dict):
            raise TypeError(f"Helper returned non-object JSON: {type(raw).__name__}")
        return raw
    finally:
        in_path.unlink(missing_ok=True)
        out_path.unlink(missing_ok=True)


# ---------------------------------------------------------------------------
# Subprocess DSP / Whisper / OmniVoice / Resemblyzer snippets
# ---------------------------------------------------------------------------

_SPLICE_DSP_CODE: Final[str] = r"""
import json, sys, os
from pathlib import Path
import numpy as np
import soundfile as sf
import librosa

cfg = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
out_rows = []
sr_target = int(cfg["sample_rate"])
peak_target = float(cfg["peak_target"])
trim_top_db = float(cfg["trim_top_db"])
edge_pad_ms = int(cfg["edge_pad_ms"])
fade_in_ms = int(cfg["fade_in_ms"])
fade_out_ms = int(cfg["fade_out_ms"])
max_dur_s = float(cfg["max_dur_s"])

for item in cfg["clips"]:
    src = Path(item["source_path"])
    dst = Path(item["dst_path"])
    start_s = float(item["start_s"])
    end_s = float(item["end_s"])
    data, sr = sf.read(str(src), dtype="float32")
    if data.ndim > 1:
        data = data.mean(axis=1)
    i0 = max(0, int(round(start_s * sr)))
    i1 = min(len(data), int(round(end_s * sr)))
    seg = data[i0:i1].astype(np.float32, copy=True)
    if seg.size == 0:
        out_rows.append({"clip_id": item["clip_id"], "ok": False, "reason": "empty_slice"})
        continue

    # DC offset removal
    seg = seg - float(np.mean(seg))

    # Resample to target 24 kHz mono
    if sr != sr_target:
        seg = librosa.resample(seg, orig_sr=sr, target_sr=sr_target, res_type="soxr_hq")

    # Voicebox silence trim with bounded edge padding
    trimmed, _ = librosa.effects.trim(seg, top_db=trim_top_db)
    if 0 < trimmed.size < seg.size:
        pad_each = int(sr_target * edge_pad_ms / 1000)
        headroom = (seg.size - trimmed.size) // 2
        pad = min(pad_each, max(headroom, 0))
        if pad > 0:
            trimmed = np.pad(trimmed, (pad, pad), mode="constant")
        seg = trimmed

    # Cap gently if trim padding overshot max_dur_s
    max_samples = int(round(max_dur_s * sr_target))
    if seg.size > max_samples:
        seg = seg[:max_samples]

    # Measure raw clipping before peak scaling
    raw_clips = int(np.sum(np.abs(seg) >= 0.999))

    # Cosine fade-in / fade-out (Voicebox-aligned anti-click)
    fi = min(int(sr_target * fade_in_ms / 1000), seg.size // 4)
    fo = min(int(sr_target * fade_out_ms / 1000), seg.size // 4)
    if fi > 0:
        seg[:fi] *= np.sin(np.linspace(0.0, np.pi / 2.0, fi, dtype=np.float32)) ** 2
    if fo > 0:
        seg[-fo:] *= np.cos(np.linspace(0.0, np.pi / 2.0, fo, dtype=np.float32)) ** 2

    # Peak normalize to -1 dBFS (~0.891)
    peak = float(np.max(np.abs(seg))) if seg.size else 0.0
    if peak > 1e-6:
        seg = seg * (peak_target / peak)
    seg = np.clip(seg, -peak_target, peak_target)

    dst.parent.mkdir(parents=True, exist_ok=True)
    tmp = str(dst) + ".tmp"
    sf.write(tmp, seg, sr_target, subtype="PCM_16", format="WAV")
    os.replace(tmp, str(dst))
    out_rows.append({
        "clip_id": item["clip_id"],
        "ok": True,
        "duration_s": round(seg.size / sr_target, 4),
        "raw_clips": raw_clips,
    })

Path(sys.argv[2]).write_text(json.dumps({"results": out_rows}), encoding="utf-8")
"""

_WHISPER_AND_METRICS_CODE: Final[str] = r"""
import json, sys, os, re
from pathlib import Path
import numpy as np
import soundfile as sf
import parselmouth
import pyloudnorm as pyln
from faster_whisper import WhisperModel

cfg = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
os.environ["HF_HOME"] = cfg["hf_home"]
os.environ["HF_HUB_OFFLINE"] = "1"

model = WhisperModel(
    cfg.get("whisper_model", "small.en"),
    device="cpu",
    compute_type="int8",
    cpu_threads=4,
    local_files_only=True,
)

def analyze_one(wav_path: str, transcribe: bool) -> dict:
    y, sr = sf.read(wav_path, dtype="float32")
    if y.ndim > 1:
        y = y.mean(axis=1)
    dur = float(len(y) / sr) if sr > 0 else 0.0
    peak = float(np.max(np.abs(y))) if y.size else 0.0
    peak_dbfs = float(20.0 * np.log10(max(peak, 1e-9)))
    clips = int(np.sum(np.abs(y) >= 0.999))

    # F0 pitch via Parselmouth
    f0_mean = None
    f0_std = None
    if dur >= 0.4:
        snd = parselmouth.Sound(y, sampling_frequency=sr)
        pitch = snd.to_pitch(time_step=0.01, pitch_floor=70.0, pitch_ceiling=600.0)
        freq = pitch.selected_array["frequency"]
        voiced = freq[freq > 0]
        if voiced.size >= 5:
            f0_mean = round(float(np.mean(voiced)), 2)
            f0_std = round(float(np.std(voiced)), 2)

    # Integrated loudness via pyloudnorm (ITU-R BS.1770)
    lufs = None
    if dur >= 0.45:
        try:
            meter = pyln.Meter(sr)
            val = float(meter.integrated_loudness(y))
            if np.isfinite(val):
                lufs = round(val, 2)
        except Exception:
            lufs = None

    # Pause ratio (20 ms frames below -40 dBFS)
    fl = max(1, sr // 50)
    nw = len(y) // fl
    if nw > 0:
        fr = np.sqrt(np.mean(y[:nw * fl].reshape(nw, fl) ** 2, axis=1))
        pause_ratio = round(float(np.mean(fr < 0.01)), 4)
    else:
        pause_ratio = 1.0

    asr_text = ""
    if transcribe:
        segs, _ = model.transcribe(
            wav_path,
            language="en",
            beam_size=5,
            condition_on_previous_text=False,
        )
        asr_text = " ".join(s.text.strip() for s in segs).strip()

    words = re.findall(r"[a-z0-9]+", asr_text.lower().replace("'", "").replace("\u2019", ""))
    wps = round(len(words) / dur, 3) if dur > 0 and transcribe else None

    return {
        "wav_path": wav_path,
        "duration_s": round(dur, 4),
        "peak_dbfs": round(peak_dbfs, 2),
        "clipping_count": clips,
        "f0_mean_hz": f0_mean,
        "f0_std_hz": f0_std,
        "lufs": lufs,
        "pause_ratio": pause_ratio,
        "asr": asr_text,
        "speaking_rate_wps": wps,
    }

results = [
    analyze_one(item["wav_path"], bool(item.get("transcribe", True)))
    for item in cfg["files"]
]
Path(sys.argv[2]).write_text(json.dumps({"results": results}), encoding="utf-8")
"""

_OMNIVOICE_SYNTH_CODE: Final[str] = r"""
import json, sys, os, time
from pathlib import Path
import numpy as np
import soundfile as sf
import torch
from omnivoice import OmniVoice

cfg = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
model_dir = cfg["model_dir"]
device = "cuda" if torch.cuda.is_available() else "cpu"
dtype = torch.float16 if device == "cuda" else torch.float32

t_load = time.perf_counter()
model = OmniVoice.from_pretrained(model_dir, device_map=device, dtype=dtype)
load_s = time.perf_counter() - t_load
sr = int(getattr(model, "sampling_rate", 24000))

out_rows = []
for job in cfg["jobs"]:
    out_wav = Path(job["out_wav"])
    out_wav.parent.mkdir(parents=True, exist_ok=True)
    ref_audio = job["ref_audio"]
    ref_text = job["ref_text"]
    text = job["text"]
    t0 = time.perf_counter()
    try:
        with torch.inference_mode():
            audio_out = model.generate(
                text=text,
                language="en",
                ref_audio=ref_audio,
                ref_text=ref_text,
                num_step=int(cfg.get("num_step", 24)),
            )
        wall_s = time.perf_counter() - t0
        if isinstance(audio_out, list):
            arr = audio_out[0]
        else:
            arr = audio_out
        if hasattr(arr, "detach"):
            arr = arr.detach().float().cpu().numpy()
        arr = np.asarray(arr, dtype=np.float32).squeeze()
        if arr.ndim > 1:
            arr = arr.mean(axis=0)
        peak = float(np.max(np.abs(arr))) if arr.size else 0.0
        if peak > 0.89125:
            arr = arr * (0.89125 / peak)
        tmp = str(out_wav) + ".tmp"
        sf.write(tmp, arr, sr, subtype="PCM_16", format="WAV")
        os.replace(tmp, str(out_wav))
        dur = float(arr.size / sr) if sr > 0 else 0.0
        out_rows.append({
            "case_id": job["case_id"],
            "wall_s": round(wall_s, 3),
            "audio_duration_s": round(dur, 3),
            "rtf": round(wall_s / dur, 3) if dur > 0 else 0.0,
            "error": None,
        })
    except Exception as exc:
        out_rows.append({
            "case_id": job["case_id"],
            "wall_s": round(time.perf_counter() - t0, 3),
            "audio_duration_s": 0.0,
            "rtf": 0.0,
            "error": f"{type(exc).__name__}: {exc}",
        })

del model
if torch.cuda.is_available():
    torch.cuda.empty_cache()

Path(sys.argv[2]).write_text(
    json.dumps({"device": device, "load_s": round(load_s, 3), "results": out_rows}),
    encoding="utf-8",
)
"""

_RESEMBLYZER_CODE: Final[str] = r"""
import json, sys
from pathlib import Path
import numpy as np
from resemblyzer import VoiceEncoder, preprocess_wav

cfg = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
encoder = VoiceEncoder(device="cpu")

cache = {}
def embed(p: str) -> np.ndarray:
    if p not in cache:
        cache[p] = encoder.embed_utterance(preprocess_wav(Path(p)))
    return cache[p]

scores = {}
for item in cfg["pairs"]:
    refs = [embed(r) for r in item["ref_paths"]]
    hyp = embed(item["hyp_path"])
    if refs:
        sims = [float(np.dot(r, hyp)) for r in refs]
        scores[item["case_id"]] = round(float(np.mean(sims)), 4)
    else:
        scores[item["case_id"]] = None

Path(sys.argv[2]).write_text(json.dumps({"scores": scores}), encoding="utf-8")
"""


# ---------------------------------------------------------------------------
# Ollama & optional Gemini cross-model judges
# ---------------------------------------------------------------------------


def ollama_list_models(base_url: str, timeout_s: int = 10) -> dict[str, int]:
    """Returns mapping of installed Ollama model name -> model size in bytes."""
    req = urllib.request.Request(f"{base_url.rstrip('/')}/api/tags", method="GET")
    with urllib.request.urlopen(req, timeout=timeout_s) as resp:
        data = json.loads(resp.read().decode("utf-8"))
    models: dict[str, int] = {}
    if isinstance(data, dict) and isinstance(data.get("models"), list):
        for entry in data["models"]:
            if isinstance(entry, dict) and isinstance(entry.get("name"), str):
                raw_size = entry.get("size", 0)
                size_bytes = int(raw_size) if isinstance(raw_size, (int, float)) else 0
                models[entry["name"]] = size_bytes
    return models


def choose_num_gpu(model_size_bytes: int, override_num_gpu: int | None) -> int | None:
    if override_num_gpu is not None:
        return override_num_gpu
    if model_size_bytes > LARGE_MODEL_SIZE_THRESHOLD_BYTES:
        return LARGE_MODEL_DEFAULT_NUM_GPU
    return None


def ollama_evict(base_url: str, model_name: str) -> bool:
    payload = json.dumps({"model": model_name, "prompt": "", "keep_alive": 0, "stream": False}).encode("utf-8")
    req = urllib.request.Request(
        f"{base_url.rstrip('/')}/api/generate",
        data=payload,
        headers={"Content-Type": "application/json"},
        method="POST",
    )
    try:
        with urllib.request.urlopen(req, timeout=20):
            pass
    except (urllib.error.URLError, TimeoutError):
        return False
    try:
        ps_req = urllib.request.Request(f"{base_url.rstrip('/')}/api/ps", method="GET")
        with urllib.request.urlopen(ps_req, timeout=10) as resp:
            ps_data = json.loads(resp.read().decode("utf-8"))
        loaded = ps_data.get("models", []) if isinstance(ps_data, dict) else []
        return isinstance(loaded, list) and not any(
            isinstance(m, dict) and m.get("name") == model_name for m in loaded
        )
    except (urllib.error.URLError, TimeoutError, json.JSONDecodeError):
        return False


def select_ollama_judges(installed: Sequence[str], max_models: int = 2) -> list[str]:
    chosen: list[str] = []
    for pref in PREFERRED_OLLAMA_JUDGE_PRIMARY:
        if pref in installed and pref not in chosen:
            chosen.append(pref)
            break
    for name in installed:
        if name not in chosen:
            chosen.append(name)
        if len(chosen) >= max_models:
            break
    return chosen


def _as_dict_list(value: object) -> list[dict[str, object]]:
    if not isinstance(value, list):
        return []
    return [row for row in value if isinstance(row, dict)]


def _as_float(value: object, default: float = 0.0) -> float:
    return float(value) if isinstance(value, (int, float)) else default


def _as_int(value: object, default: int = 0) -> int:
    return int(value) if isinstance(value, (int, float)) and not isinstance(value, bool) else default


def _as_opt_float(value: object) -> float | None:
    return float(value) if isinstance(value, (int, float)) else None


def parse_judge_json(raw_text: str) -> tuple[dict[str, float], str, list[str]]:
    cleaned = raw_text.strip()
    start = cleaned.find("{")
    end = cleaned.rfind("}")
    if start < 0 or end <= start:
        return {}, "", []
    try:
        obj = json.loads(cleaned[start : end + 1])
    except json.JSONDecodeError:
        return {}, "", []
    if not isinstance(obj, dict):
        return {}, "", []
    scores: dict[str, float] = {}
    raw_scores = obj.get("scores")
    if isinstance(raw_scores, dict):
        for k, v in raw_scores.items():
            if isinstance(k, str) and isinstance(v, (int, float)):
                scores[k] = round(float(v), 2)
    raw_verdict = obj.get("verdict")
    verdict: str = raw_verdict if isinstance(raw_verdict, str) else ""
    recs: list[str] = []
    raw_recs = obj.get("recommendations")
    if isinstance(raw_recs, list):
        recs = [str(r) for r in raw_recs if isinstance(r, str)][:5]
    return scores, verdict, recs


def run_ollama_judge(
    base_url: str,
    model_name: str,
    summary_json: str,
    *,
    num_gpu: int | None = None,
    chunk_timeout_s: int = 240,
    total_timeout_s: int = 600,
) -> JudgeVerdict:
    options: dict[str, object] = {
        "temperature": 0.1,
        "num_ctx": 4096,
        "num_predict": 1024,
    }
    if num_gpu is not None:
        options["num_gpu"] = num_gpu

    body = json.dumps(
        {
            "model": model_name,
            "messages": [
                {"role": "system", "content": VOICE_JUDGE_SYSTEM_PROMPT},
                {
                    "role": "user",
                    "content": (
                        "Evaluate these voice-cloning synthesis metrics and return JSON "
                        "matching the schema with scores (1.0-10.0), a concise 1-2 sentence "
                        "verdict, and 3 actionable recommendations.\n\n"
                        f"METRICS:\n{summary_json}"
                    ),
                },
            ],
            "stream": True,
            "think": False,
            "format": VOICE_JUDGE_RESPONSE_SCHEMA,
            "keep_alive": "5m",
            "options": options,
        }
    ).encode("utf-8")
    req = urllib.request.Request(
        f"{base_url.rstrip('/')}/api/chat",
        data=body,
        headers={"Content-Type": "application/json"},
        method="POST",
    )
    t0 = time.perf_counter()
    ttft_s: float | None = None
    chunks: list[str] = []
    try:
        with urllib.request.urlopen(req, timeout=chunk_timeout_s) as resp:
            while True:
                if time.perf_counter() - t0 > total_timeout_s:
                    raise TimeoutError(f"Exceeded overall streaming cap ({total_timeout_s}s)")
                line = resp.readline()
                if not line:
                    break
                text_line = line.decode("utf-8", errors="replace").strip()
                if not text_line:
                    continue
                obj = json.loads(text_line)
                if not isinstance(obj, dict):
                    continue
                raw_err = obj.get("error")
                if raw_err is not None and raw_err != "":
                    raise RuntimeError(str(raw_err))
                msg = obj.get("message")
                if isinstance(msg, dict) and isinstance(msg.get("content"), str):
                    piece = msg["content"]
                    if piece:
                        if ttft_s is None:
                            ttft_s = round(time.perf_counter() - t0, 2)
                        chunks.append(piece)
                if obj.get("done") is True:
                    break
        latency = round(time.perf_counter() - t0, 2)
        response_text = "".join(chunks)
        scores, verdict, recs = parse_judge_json(response_text)
        return JudgeVerdict(
            judge_model=model_name,
            status="ok" if scores else "error",
            latency_s=latency,
            ttft_s=ttft_s,
            num_gpu=num_gpu,
            scores=scores,
            verdict=sanitize_text(verdict),
            recommendations=[sanitize_text(r) for r in recs],
            raw_excerpt=sanitize_text(response_text[:400]),
            error=None if scores else "Judge response did not contain valid JSON scores",
        )
    except urllib.error.HTTPError as exc:
        err_body = exc.read().decode("utf-8", errors="replace")[:300]
        return JudgeVerdict(
            judge_model=model_name,
            status="error",
            latency_s=round(time.perf_counter() - t0, 2),
            ttft_s=ttft_s,
            num_gpu=num_gpu,
            error=sanitize_text(f"HTTP {exc.code}: {err_body}"),
        )
    except (urllib.error.URLError, TimeoutError, json.JSONDecodeError, RuntimeError) as exc:
        return JudgeVerdict(
            judge_model=model_name,
            status="error",
            latency_s=round(time.perf_counter() - t0, 2),
            ttft_s=ttft_s,
            num_gpu=num_gpu,
            error=sanitize_text(f"{type(exc).__name__}: {exc}"),
        )


def run_gemini_audio_judge(
    wav_paths: Sequence[Path],
    summary_json: str,
    model_name: str = DEFAULT_GEMINI_MODEL,
    timeout_s: int = 120,
) -> JudgeVerdict:
    """Optional multimodal Gemini audio judging hook when GEMINI_API_KEY is configured."""
    api_key = os.environ.get("GEMINI_API_KEY", "").strip()
    if not api_key:
        return JudgeVerdict(
            judge_model=f"gemini:{model_name}",
            status="skipped",
            latency_s=0.0,
            verdict="Skipped: GEMINI_API_KEY is not set in the environment.",
        )

    parts: list[dict[str, object]] = [
        {
            "text": (
                "Evaluate these synthesized voice-clone WAV samples alongside the objective metrics. "
                'Return ONLY JSON: {"scores": {"intelligibility": 0.0, "speaker_consistency": 0.0, '
                '"prosody_match": 0.0, "loudness_hygiene": 0.0, "voicebox_compliance": 0.0}, '
                '"verdict": "...", "recommendations": ["..."]}.\n\n'
                f"METRICS:\n{summary_json}"
            )
        }
    ]
    for p in wav_paths[:4]:
        if p.is_file() and p.stat().st_size <= 4_000_000:
            encoded = base64.b64encode(p.read_bytes()).decode("ascii")
            parts.append(
                {
                    "inline_data": {
                        "mime_type": "audio/wav",
                        "data": encoded,
                    }
                }
            )

    payload = json.dumps(
        {
            "contents": [{"parts": parts}],
            "generationConfig": {"temperature": 0.1, "responseMimeType": "application/json"},
        }
    ).encode("utf-8")
    url = f"{DEFAULT_GEMINI_BASE_URL}/v1beta/models/{model_name}:generateContent"
    req = urllib.request.Request(
        url,
        data=payload,
        headers={
            "Content-Type": "application/json",
            "x-goog-api-key": api_key,
        },
        method="POST",
    )
    t0 = time.perf_counter()
    try:
        with urllib.request.urlopen(req, timeout=timeout_s) as resp:
            data = json.loads(resp.read().decode("utf-8"))
        latency = round(time.perf_counter() - t0, 2)
        text = ""
        candidates = data.get("candidates", []) if isinstance(data, dict) else []
        if isinstance(candidates, list) and candidates:
            content = candidates[0].get("content", {})
            cparts = content.get("parts", []) if isinstance(content, dict) else []
            if isinstance(cparts, list) and cparts:
                text = str(cparts[0].get("text", ""))
        scores, verdict, recs = parse_judge_json(text)
        return JudgeVerdict(
            judge_model=f"gemini:{model_name}",
            status="ok" if scores else "error",
            latency_s=latency,
            scores=scores,
            verdict=sanitize_text(verdict),
            recommendations=[sanitize_text(r) for r in recs],
            error=None if scores else "Gemini response missing valid JSON scores",
        )
    except urllib.error.HTTPError as exc:
        err_body = exc.read().decode("utf-8", errors="replace")[:300]
        return JudgeVerdict(
            judge_model=f"gemini:{model_name}",
            status="error",
            latency_s=round(time.perf_counter() - t0, 2),
            error=sanitize_text(f"HTTP {exc.code}: {err_body}"),
        )
    except (urllib.error.URLError, TimeoutError, json.JSONDecodeError) as exc:
        return JudgeVerdict(
            judge_model=f"gemini:{model_name}",
            status="error",
            latency_s=round(time.perf_counter() - t0, 2),
            error=sanitize_text(f"{type(exc).__name__}: {exc}"),
        )


# ---------------------------------------------------------------------------
# Bundle update & verification
# ---------------------------------------------------------------------------


def write_bundle_sha256sums(bundle_dir: Path) -> int:
    entries: list[str] = []
    for path in sorted(bundle_dir.rglob("*")):
        if not path.is_file():
            continue
        rel = path.relative_to(bundle_dir).as_posix()
        if rel == "SHA256SUMS.txt":
            continue
        digest = sha256_file(path)
        entries.append(f"{digest}  {rel}")
    out = "\n".join(entries) + "\n"
    (bundle_dir / "SHA256SUMS.txt").write_text(out, encoding="utf-8")
    return len(entries)


def render_bundle_readme(
    voice_id: str,
    upstream_repo: str,
    upstream_revision: str,
    primary_ref: str,
    primary_transcript: str,
    primary_dur_s: float,
    style_records: Sequence[SplicedClipRecord],
    eval_records: Sequence[SplicedClipRecord],
    composites: Sequence[CompositeSpecDict],
) -> str:
    """Renders a clean, host-path-free README.md for the OmniVoice Design bundle."""
    lines: list[str] = [
        "---",
        "license: cc-by-nc-4.0",
        "tags:",
        "  - text-to-speech",
        "  - omnivoice",
        "  - voice-cloning",
        "  - personal-use",
        "---",
        "",
        "# Design — OmniVoice Personal Voice Bundle",
        "",
        "> **Personal / Non-Commercial Usage Only.** This repository packages the **Design** personal voice bundle for private local text-to-speech synthesis. Commercial use, redistribution, or impersonation is strictly prohibited.",
        "",
        "## Overview",
        "",
        "- **Voice Name:** `Design`",
        f"- **Voice ID:** `{voice_id}`",
        "- **Engine:** `omnivoice`",
        f"- **Upstream Base Model:** [`{upstream_repo}`](https://huggingface.co/{upstream_repo}) @ revision `{upstream_revision}`",
        "- **License:** `CC-BY-NC-4.0` (Personal Non-Commercial Use Only)",
        "- **Audio Spec:** 24 kHz mono, 16-bit PCM WAV, DC-removed, silence-trimmed (`40 dB`), cosine fade-in/out (10 ms / 30 ms), `-1 dBFS` peak normalized",
        "- **Duration Guarantees:** Every individual prompt/eval clip is `3.0–10.0 s` (OmniVoice recommendation); every composite is `<= 28.0 s` (strictly below Voicebox's `30.0 s` hard cap).",
        "",
        "## Repository Layout",
        "",
        "| Path | Role / Register | Duration (s) | SNR (dB) | Peak (dBFS) |",
        "| --- | --- | ---: | ---: | ---: |",
        f"| `{primary_ref}` | Primary reference (`aha`) | {primary_dur_s:.2f} | — | -1.00 |",
    ]
    for rec in style_records:
        if rec.accepted and rec.rel_path != primary_ref:
            lines.append(
                f"| `{rec.rel_path}` | Prompt (`{rec.persona}` / `{rec.register}`) | {rec.duration_s:.2f} | {rec.snr_db:.1f} | {rec.peak_dbfs:.2f} |"
            )
    for comp in composites:
        lines.append(
            f"| `{comp['output_path']}` | Composite (`{comp['composite_id']}`, 200 ms gaps) | {comp['duration_s']:.2f} | — | -1.00 |"
        )
    for rec in eval_records:
        if rec.accepted:
            lines.append(
                f"| `{rec.rel_path}` | Held-out eval ref (`{rec.persona}` / `{rec.register}`) | {rec.duration_s:.2f} | {rec.snr_db:.1f} | {rec.peak_dbfs:.2f} |"
            )

    lines.extend(
        [
            "",
            "> **Eval isolation:** Files under `eval_refs/` are strictly held out for objective evaluation (speaker cosine similarity, WER, F0 delta) and are **never** included in clone prompts or composites.",
            "",
            "## Prompt Transcripts",
            "",
            f"- **Primary (`{primary_ref}`):** `{primary_transcript}`",
        ]
    )
    for rec in style_records:
        if rec.accepted and rec.rel_path != primary_ref:
            lines.append(f"- **`{rec.clip_id}` (`{rec.rel_path}`):** `{rec.transcript}`")

    lines.extend(
        [
            "",
            "## Composites (Voicebox `<= 28.0 s` Compliant)",
            "",
        ]
    )
    for comp in composites:
        lines.append(
            f"- **`{comp['output_path']}` ({comp['duration_s']:.2f} s, clips: `{', '.join(comp['clip_ids'])}`):** `{comp['transcript']}`"
        )

    lines.extend(
        [
            "",
            "## Held-Out Evaluation References (`eval_refs/`)",
            "",
        ]
    )
    for rec in eval_records:
        if rec.accepted:
            lines.append(
                f"- **`{rec.clip_id}` (`{rec.rel_path}`, {rec.duration_s:.2f} s):** `{rec.transcript}`"
            )

    lines.extend(
        [
            "",
            "## Integrity Verification",
            "",
            "```bash",
            "sha256sum -c SHA256SUMS.txt",
            "```",
            "",
            "## Publishing (Manual Only)",
            "",
            "No automated scripts upload this bundle. Manual private uploads can use:",
            "",
            "```bash",
            "./publish_to_hf.sh <your-username>/omnivoice-design",
            "```",
            "",
            "## Attribution & Licensing",
            "",
            f"- **Base TTS Model:** [`{upstream_repo}`](https://huggingface.co/{upstream_repo}) (revision `{upstream_revision}`), licensed **CC-BY-NC-4.0**.",
            "- **Audio Tokenizer:** `weights/audio_tokenizer/` from `bosonai/higgs-audio-v2-tokenizer` under the Boson Higgs Audio 2 Community License.",
            "- **Intended Use:** Strictly personal, non-commercial local synthesis only.",
            "",
        ]
    )
    content = "\n".join(lines)
    assert_no_private_paths(content, "bundle README.md")
    return content


def cmd_splice(args: argparse.Namespace) -> int:
    bundle_dir = Path(args.bundle_dir).resolve()
    plan_path = Path(args.plan).resolve()
    plan_raw = json.loads(plan_path.read_text(encoding="utf-8"))
    specs: list[ClipSpecDict] = plan_raw["clips"]
    composite_plan: dict[str, list[str]] = plan_raw["composites"]

    samples_dir = bundle_dir / "samples"
    eval_dir = bundle_dir / "eval_refs"
    samples_dir.mkdir(parents=True, exist_ok=True)
    eval_dir.mkdir(parents=True, exist_ok=True)

    # 1. DSP slice + trim + fade + normalize all candidate clips
    dsp_jobs: list[dict[str, object]] = []
    for sp in specs:
        out_dir = samples_dir if sp["role"] == "prompt" else eval_dir
        dsp_jobs.append(
            {
                "clip_id": sp["clip_id"],
                "source_path": sp["source_path"],
                "dst_path": str(out_dir / sp["output_name"]),
                "start_s": sp["start_s"],
                "end_s": sp["end_s"],
            }
        )

    dsp_out = run_python_helper(
        Path(args.tools_python),
        _SPLICE_DSP_CODE,
        {
            "sample_rate": TARGET_SAMPLE_RATE,
            "peak_target": PEAK_TARGET_LINEAR,
            "trim_top_db": DEFAULT_TRIM_TOP_DB,
            "edge_pad_ms": DEFAULT_EDGE_PAD_MS,
            "fade_in_ms": DEFAULT_FADE_IN_MS,
            "fade_out_ms": DEFAULT_FADE_OUT_MS,
            "max_dur_s": PREFERRED_MAX_CLIP_S,
            "clips": dsp_jobs,
        },
        env_overrides={"HF_HOME": args.hf_home},
    )
    dsp_map: dict[str, dict[str, object]] = {}
    for row in _as_dict_list(dsp_out.get("results")):
        clip_id_val = row.get("clip_id")
        if isinstance(clip_id_val, str):
            dsp_map[clip_id_val] = row

    # 2. Whisper auto-transcription + objective verification
    whisper_files: list[dict[str, object]] = []
    for sp in specs:
        out_dir = samples_dir if sp["role"] == "prompt" else eval_dir
        dst = out_dir / sp["output_name"]
        if dst.is_file():
            whisper_files.append({"wav_path": str(dst), "transcribe": True})

    w_out = run_python_helper(
        Path(args.tools_python),
        _WHISPER_AND_METRICS_CODE,
        {"hf_home": args.hf_home, "whisper_model": args.whisper_model, "files": whisper_files},
    )
    w_map: dict[str, dict[str, object]] = {}
    for row in _as_dict_list(w_out.get("results")):
        wav_val = row.get("wav_path")
        if isinstance(wav_val, str):
            w_map[wav_val] = row

    # 3. Validate each clip strictly against OmniVoice + Voicebox rules
    records: list[SplicedClipRecord] = []
    accepted_by_id: dict[str, SplicedClipRecord] = {}
    for sp in specs:
        out_dir = samples_dir if sp["role"] == "prompt" else eval_dir
        dst = out_dir / sp["output_name"]
        rel = dst.relative_to(bundle_dir).as_posix()
        dsp_info = dsp_map.get(sp["clip_id"], {})
        raw_clips = _as_int(dsp_info.get("raw_clips"), 0)
        if not dsp_info.get("ok") or not dst.is_file():
            records.append(
                SplicedClipRecord(
                    clip_id=sp["clip_id"],
                    persona=sp["persona"],
                    role=sp["role"],
                    register=sp["register"],
                    rel_path=rel,
                    source_label=sp["source_label"],
                    source_window_s=(sp["start_s"], sp["end_s"]),
                    duration_s=0.0,
                    sample_rate=0,
                    channels=0,
                    bit_depth=0,
                    rms=0.0,
                    peak_dbfs=-120.0,
                    snr_db=0.0,
                    clipping_count=raw_clips,
                    transcript="",
                    expected_text=sp["expected_text"],
                    whisper_wer_vs_expected=None,
                    sha256="",
                    accepted=False,
                    reject_reason=str(dsp_info.get("reason", "slice_failed")),
                )
            )
            continue

        metrics = read_wav_pcm16_stats(dst)
        w_info = w_map.get(str(dst), {})
        asr = str(w_info.get("asr", "")).strip()
        wer = word_error_rate(sp["expected_text"], asr) if sp["expected_text"].strip() else None

        reject_reason: str | None = None
        if not (MIN_CLIP_DURATION_S <= metrics.duration_s <= MAX_CLIP_DURATION_S):
            reject_reason = f"duration_out_of_range({metrics.duration_s:.2f}s)"
        elif metrics.rms < MIN_RMS_LINEAR:
            reject_reason = f"low_rms({metrics.rms:.4f})"
        elif metrics.snr_db < MIN_SNR_DB:
            reject_reason = f"low_snr({metrics.snr_db:.1f}dB)"
        elif metrics.clipping_count > 0 or raw_clips > 25:
            reject_reason = f"clipping(raw={raw_clips},post={metrics.clipping_count})"
        elif len(asr.split()) < 4:
            reject_reason = f"transcript_too_short({len(asr.split())} words)"

        accepted = reject_reason is None
        if not accepted and dst.is_file():
            dst.unlink()
        digest = sha256_file(dst) if accepted and dst.is_file() else ""
        rec = SplicedClipRecord(
            clip_id=sp["clip_id"],
            persona=sp["persona"],
            role=sp["role"],
            register=sp["register"],
            rel_path=rel,
            source_label=sp["source_label"],
            source_window_s=(sp["start_s"], sp["end_s"]),
            duration_s=metrics.duration_s,
            sample_rate=metrics.sample_rate,
            channels=metrics.channels,
            bit_depth=metrics.sample_width_bytes * 8,
            rms=metrics.rms,
            peak_dbfs=metrics.peak_dbfs,
            snr_db=metrics.snr_db,
            clipping_count=metrics.clipping_count,
            transcript=asr,
            expected_text=sp["expected_text"],
            whisper_wer_vs_expected=wer,
            sha256=digest,
            accepted=accepted,
            reject_reason=reject_reason,
        )
        records.append(rec)
        if accepted:
            accepted_by_id[rec.clip_id] = rec
            print(
                f"  [OK] {rec.role:8s} {rec.clip_id:20s} {rec.duration_s:5.2f}s "
                f"snr={rec.snr_db:4.1f}dB rms={rec.rms:.3f} | {rec.transcript}"
            )
        else:
            print(f"  [REJECT] {rec.clip_id:20s} reason={rec.reject_reason}")

    # 4. Build Voicebox-compliant <= 28.0 s composites (NEVER mixing eval_refs!)
    composites_out: list[CompositeSpecDict] = []
    for comp_id, clip_ids in composite_plan.items():
        chosen_recs: list[SplicedClipRecord] = []
        for cid in clip_ids:
            if cid not in accepted_by_id:
                raise RuntimeError(f"Composite '{comp_id}' references missing/rejected clip '{cid}'")
            rec = accepted_by_id[cid]
            if rec.role != "prompt":
                raise RuntimeError(
                    f"Eval isolation violation: composite '{comp_id}' tried to include non-prompt clip '{cid}'"
                )
            chosen_recs.append(rec)

        out_name = "design_composite.wav" if comp_id == "design" else f"design_{comp_id}_composite.wav"
        out_path = samples_dir / out_name
        dur_s = concat_pcm16_wavs(
            [bundle_dir / r.rel_path for r in chosen_recs],
            out_path,
            gap_ms=COMPOSITE_GAP_MS,
            peak_target=PEAK_TARGET_LINEAR,
        )
        comp_spec: CompositeSpecDict = {
            "composite_id": comp_id,
            "output_path": out_path.relative_to(bundle_dir).as_posix(),
            "clip_ids": [r.clip_id for r in chosen_recs],
            "duration_s": dur_s,
            "gap_ms": COMPOSITE_GAP_MS,
            "transcript": " ".join(r.transcript for r in chosen_recs),
            "sha256": sha256_file(out_path),
        }
        composites_out.append(comp_spec)
        print(f"  [COMP] {comp_spec['output_path']:36s} {dur_s:5.2f}s (<= {MAX_COMPOSITE_DURATION_S:.1f}s)")

    # 5. Update voice_bundle.json preserving existing upstream fields & keeping eval_refs isolated
    manifest_path = bundle_dir / "voice_bundle.json"
    existing: dict[str, object] = json.loads(manifest_path.read_text(encoding="utf-8"))
    primary_ref = str(existing.get("primary_reference", "samples/design_ref.wav"))
    primary_transcript = str(existing.get("primary_transcript", ""))
    primary_metrics = read_wav_pcm16_stats(bundle_dir / primary_ref)

    prompt_records = [r for r in records if r.role == "prompt" and r.accepted]
    eval_records = [r for r in records if r.role == "eval_ref" and r.accepted]

    # Ensure legacy design_ref, design_trick, design_vacation remain documented cleanly
    extra_refs: list[BundleExtraRef] = []
    for extra_id, extra_name, extra_text in (
        ("trick", "samples/design_trick.wav", "Let me show you a new trick. Close your eyes."),
        ("vacation", "samples/design_vacation.wav", "A one-minute break still counts as a vacation, doesn't it?"),
    ):
        if (bundle_dir / extra_name).is_file():
            extra_refs.append({"id": extra_id, "path": extra_name, "transcript": extra_text})

    style_samples: list[BundleStyleSample] = [
        {
            "id": "aha",
            "persona": "aha",
            "register": "primary_playful",
            "path": primary_ref,
            "duration_s": round(primary_metrics.duration_s, 2),
            "transcript": primary_transcript,
            "sha256": sha256_file(bundle_dir / primary_ref),
            "snr_db": primary_metrics.snr_db,
            "rms": primary_metrics.rms,
            "peak_dbfs": primary_metrics.peak_dbfs,
        }
    ]
    for r in prompt_records:
        if r.rel_path == primary_ref:
            continue
        entry: BundleStyleSample = {
            "id": r.clip_id,
            "persona": r.persona,
            "register": r.register,
            "path": r.rel_path,
            "duration_s": round(r.duration_s, 2),
            "transcript": r.transcript,
            "sha256": r.sha256,
            "snr_db": r.snr_db,
            "rms": r.rms,
            "peak_dbfs": r.peak_dbfs,
            "source_window_s": [r.source_window_s[0], r.source_window_s[1]],
        }
        if r.source_label.startswith("https://"):
            entry["source_url"] = r.source_label
        style_samples.append(entry)

    design_comp = next((c for c in composites_out if c["composite_id"] == "design"), None)
    personas_map: dict[str, dict[str, object]] = {}
    for persona_key in ("aha", "remielle", "furina"):
        p_clips = [s for s in style_samples if s.get("persona") == persona_key]
        p_comp = next((c for c in composites_out if c["composite_id"] == persona_key), None)
        personas_map[persona_key] = {
            "id": persona_key,
            "display_name": persona_key.capitalize(),
            "composite_reference": p_comp["output_path"] if p_comp else None,
            "composite_transcript": p_comp["transcript"] if p_comp else None,
            "composite_duration_s": p_comp["duration_s"] if p_comp else None,
            "composite_gap_ms": COMPOSITE_GAP_MS,
            "clips": p_clips,
        }

    eval_manifest = [
        {
            "id": r.clip_id,
            "persona": r.persona,
            "register": r.register,
            "path": r.rel_path,
            "duration_s": round(r.duration_s, 2),
            "transcript": r.transcript,
            "sha256": r.sha256,
            "snr_db": r.snr_db,
            "rms": r.rms,
            "peak_dbfs": r.peak_dbfs,
        }
        for r in eval_records
    ]

    # Build fresh sha256 map across all bundle files except SHA256SUMS.txt
    sha_map: dict[str, str] = {}
    for fpath in sorted(bundle_dir.rglob("*")):
        if not fpath.is_file():
            continue
        rel = fpath.relative_to(bundle_dir).as_posix()
        if rel in {"SHA256SUMS.txt", "voice_bundle.json", "README.md", "publish_to_hf.sh"}:
            continue
        sha_map[rel] = sha256_file(fpath)

    updated_manifest: dict[str, object] = {
        "voice_id": existing.get("voice_id", "design-omnivoice"),
        "display_name": existing.get("display_name", "Design"),
        "engine": existing.get("engine", "omnivoice"),
        "primary_reference": primary_ref,
        "primary_transcript": primary_transcript,
        "extra_references": extra_refs,
        "license": existing.get("license", "CC-BY-NC-4.0 (Personal Non-Commercial Use Only)"),
        "upstream_repo": existing.get("upstream_repo", "k2-fsa/OmniVoice"),
        "upstream_revision": existing.get("upstream_revision", "3fc979d1cd72492cd679c5ac2611e0d7ac047ba1"),
        "gguf_quant": existing.get("gguf_quant", "gguf/omnivoice-q8_0.gguf"),
        "lora_adapter": existing.get("lora_adapter", None),
        "composite_reference": design_comp["output_path"] if design_comp else "",
        "composite_transcript": design_comp["transcript"] if design_comp else "",
        "composite_gap_ms": COMPOSITE_GAP_MS,
        "composite_duration_s": design_comp["duration_s"] if design_comp else 0.0,
        "composites": composites_out,
        "personas": personas_map,
        "style_samples": style_samples,
        "eval_references": eval_manifest,
        "sha256": sha_map,
    }
    manifest_json = json.dumps(updated_manifest, indent=2) + "\n"
    assert_no_private_paths(manifest_json, "voice_bundle.json")
    manifest_path.write_text(manifest_json, encoding="utf-8")

    # 6. Rewrite README.md (zero host paths!) and SHA256SUMS.txt
    readme_text = render_bundle_readme(
        voice_id=str(updated_manifest["voice_id"]),
        upstream_repo=str(updated_manifest["upstream_repo"]),
        upstream_revision=str(updated_manifest["upstream_revision"]),
        primary_ref=primary_ref,
        primary_transcript=primary_transcript,
        primary_dur_s=primary_metrics.duration_s,
        style_records=prompt_records,
        eval_records=eval_records,
        composites=composites_out,
    )
    (bundle_dir / "README.md").write_text(readme_text, encoding="utf-8")
    count = write_bundle_sha256sums(bundle_dir)

    if args.splice_summary_out:
        summary_path = Path(args.splice_summary_out)
        summary_path.parent.mkdir(parents=True, exist_ok=True)
        summary_path.write_text(
            json.dumps(
                {
                    "records": [asdict(r) for r in records],
                    "composites": composites_out,
                    "sha256_entries": count,
                },
                indent=2,
            )
            + "\n",
            encoding="utf-8",
        )
    print(f"Updated voice_bundle.json, README.md, and SHA256SUMS.txt ({count} files).")
    return 0


def cmd_verify(args: argparse.Namespace) -> int:
    bundle_dir = Path(args.bundle_dir).resolve()
    manifest = json.loads((bundle_dir / "voice_bundle.json").read_text(encoding="utf-8"))
    errors: list[str] = []

    readme = (bundle_dir / "README.md").read_text(encoding="utf-8")
    try:
        assert_no_private_paths(readme, "README.md")
        assert_no_private_paths(json.dumps(manifest), "voice_bundle.json")
    except ValueError as exc:
        errors.append(str(exc))

    for wav_path in sorted((bundle_dir / "samples").glob("*.wav")):
        m = read_wav_pcm16_stats(wav_path)
        if m.sample_rate != TARGET_SAMPLE_RATE or m.channels != TARGET_CHANNELS or m.sample_width_bytes != TARGET_SAMPLE_WIDTH:
            errors.append(f"{wav_path.name}: expected 24kHz mono PCM16, got {m.sample_rate}Hz ch={m.channels} w={m.sample_width_bytes}")
        is_comp = "composite" in wav_path.name
        if is_comp:
            if m.duration_s > MAX_COMPOSITE_DURATION_S:
                errors.append(f"{wav_path.name}: composite {m.duration_s:.2f}s > {MAX_COMPOSITE_DURATION_S:.2f}s")
        else:
            if not (MIN_CLIP_DURATION_S <= m.duration_s <= MAX_CLIP_DURATION_S):
                errors.append(f"{wav_path.name}: clip {m.duration_s:.2f}s outside [{MIN_CLIP_DURATION_S}, {MAX_CLIP_DURATION_S}]")
        if m.rms < MIN_RMS_LINEAR:
            errors.append(f"{wav_path.name}: rms {m.rms:.4f} < {MIN_RMS_LINEAR}")

    eval_dir = bundle_dir / "eval_refs"
    if eval_dir.is_dir():
        for wav_path in sorted(eval_dir.glob("*.wav")):
            m = read_wav_pcm16_stats(wav_path)
            if not (MIN_CLIP_DURATION_S <= m.duration_s <= MAX_CLIP_DURATION_S):
                errors.append(f"eval_refs/{wav_path.name}: duration {m.duration_s:.2f}s outside [3.0, 10.0]")
            if m.rms < MIN_RMS_LINEAR:
                errors.append(f"eval_refs/{wav_path.name}: rms {m.rms:.4f} < {MIN_RMS_LINEAR}")

    if errors:
        for err in errors:
            print(f"[FAIL] {err}", file=sys.stderr)
        return 1
    print("All bundle WAV constraints and privacy checks PASSED.")
    return 0


def _write_benchmark_reports(
    *,
    report_md: Path,
    report_json: Path,
    device: str,
    load_s: float,
    num_step: int,
    qwen_runtime_note: str,
    composites_info: list[dict[str, object]],
    results: Sequence[SynthesisResult],
    judges: Sequence[JudgeVerdict],
) -> None:
    report_payload: dict[str, object] = {
        "schema_version": 1,
        "engine": "omnivoice",
        "device": device,
        "model_load_s": round(load_s, 3),
        "num_step": num_step,
        "qwen3_tts_status": qwen_runtime_note,
        "composites": composites_info,
        "results": [asdict(r) for r in results],
        "judges": [asdict(j) for j in judges],
    }
    report_json_str = json.dumps(report_payload, indent=2) + "\n"
    assert_no_private_paths(report_json_str, "voice-cloning-eval-report.json")
    report_json.parent.mkdir(parents=True, exist_ok=True)
    report_json.write_text(report_json_str, encoding="utf-8")

    md_lines: list[str] = [
        "# Voice Cloning Multi-Clip Splicing & Cross-Model Evaluation Report (M24)",
        "",
        "## Environment & Scope",
        "",
        f"- **Synthesis Engine:** `omnivoice` (local bundle weights on `{device}`, `num_step={num_step}`, model load `{load_s:.2f} s`)",
        f"- **Secondary Engine Check (`Qwen3-TTS 1.7B Base`):** {qwen_runtime_note}",
        "- **Uploads:** **NONE** (strictly local bundle & evaluation)",
        "- **Eval Isolation:** Held-out reference clips live under `eval_refs/` and are never mixed into prompt clips or composites.",
        "",
        "## Voicebox-Compliant Composites (`<= 28.0 s`)",
        "",
        "| Composite | File | Duration (s) | Voicebox `< 30 s` | Clips |",
        "| :--- | :--- | ---: | :---: | :--- |",
    ]
    for c in composites_info:
        dur = float(c.get("duration_s", 0.0))  # type: ignore[arg-type]
        ok = "PASS" if dur <= MAX_COMPOSITE_DURATION_S else "FAIL"
        clips_list = c.get("clip_ids", [])
        clips_str = ", ".join(str(x) for x in clips_list) if isinstance(clips_list, list) else ""
        md_lines.append(
            f"| `{c.get('composite_id')}` | `{c.get('path')}` | {dur:.2f} | {ok} | `{clips_str}` |"
        )

    md_lines.extend(
        [
            "",
            "## Objective Synthesis Metrics vs Held-Out References",
            "",
            "| Case | Prompt (s) | RTF | Cosine Sim | Whisper WER | F0 ΔMean (Hz) | F0 ΔStd (Hz) | Rate (w/s) | Pause | LUFS | Peak (dBFS) | Clip |",
            "| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |",
        ]
    )
    for r in results:
        cos_s = f"{r.speaker_cosine_vs_eval:.4f}" if r.speaker_cosine_vs_eval is not None else "—"
        wer_s = f"{r.whisper_wer:.3f}" if r.whisper_wer is not None else "—"
        dm_s = f"{r.f0_mean_delta_hz:+.1f}" if r.f0_mean_delta_hz is not None else "—"
        ds_s = f"{r.f0_std_delta_hz:+.1f}" if r.f0_std_delta_hz is not None else "—"
        wps_s = f"{r.speaking_rate_wps:.2f}" if r.speaking_rate_wps is not None else "—"
        lufs_s = f"{r.lufs:.1f}" if r.lufs is not None else "—"
        md_lines.append(
            f"| `{r.case_id}` | {r.prompt_duration_s:.2f} | {r.rtf:.2f}x | {cos_s} | {wer_s} | {dm_s} | {ds_s} | {wps_s} | {r.pause_ratio:.2f} | {lufs_s} | {r.peak_dbfs:.2f} | {r.clipping_count} |"
        )

    md_lines.extend(
        [
            "",
            "## Cross-Model LLM Judge Results",
            "",
        ]
    )
    for j in judges:
        timing_bits = [f"`{j.status}`", f"{j.latency_s:.2f} s"]
        if j.ttft_s is not None:
            timing_bits.append(f"TTFT {j.ttft_s:.2f} s")
        if j.num_gpu is not None:
            timing_bits.append(f"`num_gpu={j.num_gpu}`")
        md_lines.append(f"### `{j.judge_model}` ({', '.join(timing_bits)})")
        md_lines.append("")
        if j.error:
            md_lines.append(f"> Error: `{j.error}`")
            md_lines.append("")
        if j.verdict:
            md_lines.append(f"**Verdict:** {j.verdict}")
            md_lines.append("")
        if j.scores:
            md_lines.append("| Criterion | Score (/10) |")
            md_lines.append("| :--- | ---: |")
            for k, v in j.scores.items():
                md_lines.append(f"| `{k}` | {v:.1f} |")
            md_lines.append("")
        if j.recommendations:
            md_lines.append("**Recommendations:**")
            for rec in j.recommendations:
                md_lines.append(f"- {rec}")
            md_lines.append("")

    md_lines.extend(
        [
            "## Notes",
            "",
            "- Companion structured metrics live in `docs/voice-cloning-eval-report.json`.",
            "- Local source paths and API credentials are intentionally excluded.",
            "",
        ]
    )
    report_md_str = "\n".join(md_lines)
    assert_no_private_paths(report_md_str, "voice-cloning-eval-report.md")
    report_md.parent.mkdir(parents=True, exist_ok=True)
    report_md.write_text(report_md_str, encoding="utf-8")
    print(f"Wrote {report_md} and {report_json}.")


def _run_judges_pass(
    *,
    ollama_url: str,
    override_num_gpu: int | None,
    gemini_model: str,
    gemini_wavs: Sequence[Path],
    device: str,
    num_step: int,
    composites_info: Sequence[dict[str, object]],
    results: Sequence[SynthesisResult],
) -> list[JudgeVerdict]:
    compact_metrics = json.dumps(
        {
            "engine": "omnivoice",
            "device": device,
            "num_step": num_step,
            "composites": [
                {"id": c.get("composite_id"), "duration_s": c.get("duration_s")}
                for c in composites_info
            ],
            "results": [
                {
                    "case": r.case_id,
                    "persona": r.persona,
                    "prompt_dur_s": r.prompt_duration_s,
                    "rtf": r.rtf,
                    "cosine": r.speaker_cosine_vs_eval,
                    "wer": r.whisper_wer,
                    "f0_mean_delta_hz": r.f0_mean_delta_hz,
                    "f0_std_delta_hz": r.f0_std_delta_hz,
                    "wps": r.speaking_rate_wps,
                    "pause_ratio": r.pause_ratio,
                    "lufs": r.lufs,
                    "peak_dbfs": r.peak_dbfs,
                    "clipping": r.clipping_count,
                    "error": r.error,
                }
                for r in results
            ],
        },
        separators=(",", ":"),
    )
    judges: list[JudgeVerdict] = []
    try:
        installed_map = ollama_list_models(ollama_url)
        selected = select_ollama_judges(list(installed_map.keys()), max_models=2)
        print(f"Running Ollama cross-model judges: {selected}")
        active_model: str | None = None
        for model_name in selected:
            if active_model is not None and active_model != model_name:
                ollama_evict(ollama_url, active_model)
            model_size = installed_map.get(model_name, 0)
            num_gpu = choose_num_gpu(model_size, override_num_gpu)
            verdict = run_ollama_judge(
                ollama_url,
                model_name,
                compact_metrics,
                num_gpu=num_gpu,
            )
            active_model = model_name
            ttft_label = f"{verdict.ttft_s:.2f}s" if verdict.ttft_s is not None else "n/a"
            print(
                f"  [JUDGE] {model_name}: status={verdict.status} "
                f"num_gpu={num_gpu} ttft={ttft_label} latency={verdict.latency_s:.2f}s"
            )
            judges.append(verdict)
        if active_model is not None:
            ollama_evict(ollama_url, active_model)
    except (urllib.error.URLError, TimeoutError, json.JSONDecodeError) as exc:
        judges.append(
            JudgeVerdict(
                judge_model="ollama",
                status="error",
                latency_s=0.0,
                error=sanitize_text(f"Failed to query Ollama /api/tags: {exc}"),
            )
        )

    judges.append(run_gemini_audio_judge(gemini_wavs, compact_metrics, model_name=gemini_model))
    return judges


def cmd_benchmark(args: argparse.Namespace) -> int:
    bundle_dir = Path(args.bundle_dir).resolve()
    work_dir = Path(args.work_dir).resolve()
    work_dir.mkdir(parents=True, exist_ok=True)
    report_md = Path(args.report_md).resolve()
    report_json = Path(args.report_json).resolve()
    override_num_gpu: int | None = int(args.num_gpu) if args.num_gpu is not None else None
    gemini_model = str(args.gemini_model)

    if args.judge_only:
        if not report_json.is_file():
            raise FileNotFoundError(f"--judge-only requires existing report JSON: {report_json}")
        saved = json.loads(report_json.read_text(encoding="utf-8"))
        device = str(saved.get("device", "unknown"))
        load_s = float(saved.get("model_load_s", 0.0))
        num_step = int(saved.get("num_step", args.num_step))
        qwen_note = str(saved.get("qwen3_tts_status", ""))
        composites_info = list(saved.get("composites", []))
        saved_results = [
            SynthesisResult(**row)
            for row in saved.get("results", [])
            if isinstance(row, dict)
        ]
        gemini_wavs = [work_dir / f"{r.case_id}.wav" for r in saved_results if r.error is None][:4]
        judges = _run_judges_pass(
            ollama_url=str(args.ollama_url),
            override_num_gpu=override_num_gpu,
            gemini_model=gemini_model,
            gemini_wavs=gemini_wavs,
            device=device,
            num_step=num_step,
            composites_info=composites_info,
            results=saved_results,
        )
        _write_benchmark_reports(
            report_md=report_md,
            report_json=report_json,
            device=device,
            load_s=load_s,
            num_step=num_step,
            qwen_runtime_note=qwen_note,
            composites_info=composites_info,
            results=saved_results,
            judges=judges,
        )
        return 0

    manifest = json.loads((bundle_dir / "voice_bundle.json").read_text(encoding="utf-8"))
    composites_by_id: dict[str, dict[str, object]] = {}
    for c in manifest.get("composites", []):
        if isinstance(c, dict) and isinstance(c.get("composite_id"), str):
            composites_by_id[c["composite_id"]] = c

    eval_refs_by_persona: dict[str, list[Path]] = {}
    for e in manifest.get("eval_references", []):
        if isinstance(e, dict) and isinstance(e.get("persona"), str) and isinstance(e.get("path"), str):
            p = bundle_dir / e["path"]
            if p.is_file():
                eval_refs_by_persona.setdefault(e["persona"], []).append(p)

    # Choose prompts across all 3 personas + multi-persona composite
    prompt_cases: list[tuple[str, str, str, str]] = []
    for comp_id, target_persona in (
        ("aha", "aha"),
        ("remielle", "remielle"),
        ("furina", "furina"),
        ("design", "aha"),
    ):
        comp = composites_by_id.get(comp_id)
        if comp:
            prompt_cases.append(
                (comp_id, target_persona, str(comp["output_path"]), str(comp["transcript"]))
            )

    # Also test single primary reference clip (aha_single) for direct single-vs-composite comparison
    prompt_cases.append(
        (
            "aha_single",
            "aha",
            str(manifest["primary_reference"]),
            str(manifest["primary_transcript"]),
        )
    )

    jobs: list[dict[str, object]] = []
    job_meta: dict[str, tuple[str, str, str, str, str, str]] = {}
    for prompt_label, persona, ref_rel, ref_text in prompt_cases:
        ref_abs = bundle_dir / ref_rel
        for line_id, line_text in EVAL_TEST_LINES:
            case_id = f"{prompt_label}__{line_id}"
            out_wav = work_dir / f"{case_id}.wav"
            jobs.append(
                {
                    "case_id": case_id,
                    "ref_audio": str(ref_abs),
                    "ref_text": ref_text,
                    "text": line_text,
                    "out_wav": str(out_wav),
                }
            )
            job_meta[case_id] = (prompt_label, persona, ref_rel, line_id, line_text, str(out_wav))

    # 1. Check optional Qwen3-TTS / Voicebox runtime availability
    qwen_runtime_note = "weights cached locally, runtime wheel `qwen_tts` not installed in active venv (skipped)"
    if shutil.which("qwen-tts"):
        qwen_runtime_note = "qwen-tts CLI detected on PATH"

    # 2. Run OmniVoice synthesis (dedicated subprocess -> guaranteed VRAM release on exit!)
    print(f"Synthesizing {len(jobs)} benchmark lines via OmniVoice...")
    synth_out = run_python_helper(
        Path(args.omni_python),
        _OMNIVOICE_SYNTH_CODE,
        {
            "model_dir": str(bundle_dir / "weights"),
            "num_step": int(args.num_step),
            "jobs": jobs,
        },
        env_overrides={"HF_HOME": args.hf_home, "HF_HUB_OFFLINE": "1"},
        timeout_s=900,
    )
    device = str(synth_out.get("device", "unknown"))
    load_s = _as_float(synth_out.get("load_s"), 0.0)
    synth_map: dict[str, dict[str, object]] = {}
    for row in _as_dict_list(synth_out.get("results")):
        cid_val = row.get("case_id")
        if isinstance(cid_val, str):
            synth_map[cid_val] = row

    # 3. Objective metrics via .tools (Whisper WER, Parselmouth F0, pyloudnorm LUFS, pause ratio)
    all_metric_files: list[dict[str, object]] = []
    seen_refs: set[str] = set()
    for paths in eval_refs_by_persona.values():
        for rp in paths:
            s = str(rp)
            if s not in seen_refs:
                seen_refs.add(s)
                all_metric_files.append({"wav_path": s, "transcribe": False})
    for case_id, (_, _, _, _, _, out_wav_str) in job_meta.items():
        if Path(out_wav_str).is_file() and not synth_map.get(case_id, {}).get("error"):
            all_metric_files.append({"wav_path": out_wav_str, "transcribe": True})

    print(f"Computing Whisper WER, F0, LUFS, and pause metrics for {len(all_metric_files)} WAVs...")
    m_out = run_python_helper(
        Path(args.tools_python),
        _WHISPER_AND_METRICS_CODE,
        {"hf_home": args.hf_home, "whisper_model": args.whisper_model, "files": all_metric_files},
        timeout_s=600,
    )
    m_map: dict[str, dict[str, object]] = {}
    for row in _as_dict_list(m_out.get("results")):
        wp_val = row.get("wav_path")
        if isinstance(wp_val, str):
            m_map[wp_val] = row

    # Compute reference F0 baselines per persona
    ref_f0_mean: dict[str, float | None] = {}
    ref_f0_std: dict[str, float | None] = {}
    for persona, rpaths in eval_refs_by_persona.items():
        means: list[float] = []
        stds: list[float] = []
        for p in rpaths:
            entry_m = m_map.get(str(p))
            if entry_m is not None:
                mv = _as_opt_float(entry_m.get("f0_mean_hz"))
                sv = _as_opt_float(entry_m.get("f0_std_hz"))
                if mv is not None:
                    means.append(mv)
                if sv is not None:
                    stds.append(sv)
        ref_f0_mean[persona] = round(sum(means) / len(means), 2) if means else None
        ref_f0_std[persona] = round(sum(stds) / len(stds), 2) if stds else None

    # 4. Speaker cosine similarity via Resemblyzer (CPU, zero VRAM impact!)
    pairs: list[dict[str, object]] = []
    for case_id, (_, persona, _, _, _, out_wav_str) in job_meta.items():
        rpaths = eval_refs_by_persona.get(persona, [])
        if Path(out_wav_str).is_file() and rpaths and not synth_map.get(case_id, {}).get("error"):
            pairs.append(
                {
                    "case_id": case_id,
                    "ref_paths": [str(p) for p in rpaths],
                    "hyp_path": out_wav_str,
                }
            )
    print(f"Computing Resemblyzer speaker cosine similarity for {len(pairs)} outputs...")
    sim_out = run_python_helper(
        Path(args.omni_python),
        _RESEMBLYZER_CODE,
        {"pairs": pairs},
        timeout_s=300,
    )
    sim_scores: dict[str, float | None] = {}
    raw_sim = sim_out.get("scores", {})
    if isinstance(raw_sim, dict):
        for k, v in raw_sim.items():
            if isinstance(k, str):
                sim_scores[k] = _as_opt_float(v)

    # 5. Assemble synthesis results
    results: list[SynthesisResult] = []
    for case_id, (prompt_label, persona, ref_rel, line_id, line_text, out_wav_str) in job_meta.items():
        s_row = synth_map.get(case_id, {})
        m_row = m_map.get(out_wav_str, {})
        ref_dur = read_wav_pcm16_stats(bundle_dir / ref_rel).duration_s
        asr = str(m_row.get("asr", ""))
        err = str(s_row["error"]) if s_row.get("error") else None
        wer = word_error_rate(line_text, asr) if (err is None and asr) else None

        f0_m = _as_opt_float(m_row.get("f0_mean_hz"))
        f0_s = _as_opt_float(m_row.get("f0_std_hz"))
        rf0_m = ref_f0_mean.get(persona)
        rf0_s = ref_f0_std.get(persona)
        d_m = round(f0_m - rf0_m, 2) if (f0_m is not None and rf0_m is not None) else None
        d_s = round(f0_s - rf0_s, 2) if (f0_s is not None and rf0_s is not None) else None

        results.append(
            SynthesisResult(
                case_id=case_id,
                persona=persona,
                prompt_label=prompt_label,
                prompt_rel_path=ref_rel,
                prompt_duration_s=ref_dur,
                line_id=line_id,
                target_text=line_text,
                engine="omnivoice",
                wall_s=_as_float(s_row.get("wall_s"), 0.0),
                audio_duration_s=_as_float(s_row.get("audio_duration_s"), 0.0),
                rtf=_as_float(s_row.get("rtf"), 0.0),
                wav_rel_path=f"eval_outputs/{case_id}.wav",
                speaker_cosine_vs_eval=sim_scores.get(case_id),
                whisper_asr=asr,
                whisper_wer=wer,
                f0_mean_hz=f0_m,
                f0_std_hz=f0_s,
                ref_f0_mean_hz=rf0_m,
                ref_f0_std_hz=rf0_s,
                f0_mean_delta_hz=d_m,
                f0_std_delta_hz=d_s,
                speaking_rate_wps=_as_opt_float(m_row.get("speaking_rate_wps")),
                pause_ratio=_as_float(m_row.get("pause_ratio"), 0.0),
                lufs=_as_opt_float(m_row.get("lufs")),
                peak_dbfs=_as_float(m_row.get("peak_dbfs"), -120.0),
                clipping_count=_as_int(m_row.get("clipping_count"), 0),
                error=err,
            )
        )

    full_composites_info: list[dict[str, object]] = [
        {
            "composite_id": c.get("composite_id"),
            "path": c.get("output_path"),
            "duration_s": c.get("duration_s"),
            "clip_ids": c.get("clip_ids"),
            "sha256": c.get("sha256"),
        }
        for c in _as_dict_list(manifest.get("composites"))
    ]
    gemini_wavs = [Path(job_meta[r.case_id][5]) for r in results if r.error is None][:4]
    judges = _run_judges_pass(
        ollama_url=str(args.ollama_url),
        override_num_gpu=override_num_gpu,
        gemini_model=gemini_model,
        gemini_wavs=gemini_wavs,
        device=device,
        num_step=int(args.num_step),
        composites_info=full_composites_info,
        results=results,
    )
    _write_benchmark_reports(
        report_md=report_md,
        report_json=report_json,
        device=device,
        load_s=load_s,
        num_step=int(args.num_step),
        qwen_runtime_note=qwen_runtime_note,
        composites_info=full_composites_info,
        results=results,
        judges=judges,
    )
    return 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Voice splicing, Voicebox-compliant compositing, and cross-model judging."
    )
    sub = parser.add_subparsers(dest="command", required=True)

    p_splice = sub.add_parser("splice", help="Slice clips, verify transcripts, rebuild composites & manifest.")
    p_splice.add_argument("--plan", required=True, help="Path to JSON splice plan.")
    p_splice.add_argument("--bundle-dir", required=True, help="Path to omnivoice-design bundle directory.")
    p_splice.add_argument("--tools-python", required=True, help="Python executable with librosa/soundfile/faster-whisper/parselmouth/pyloudnorm.")
    p_splice.add_argument("--hf-home", default="", help="Local HF cache root for offline Whisper models.")
    p_splice.add_argument("--whisper-model", default="small.en", help="Local faster-whisper model name.")
    p_splice.add_argument("--splice-summary-out", default="", help="Optional JSON path for splice summary.")

    p_verify = sub.add_parser("verify", help="Verify bundle clip durations, composites, PCM format, and privacy.")
    p_verify.add_argument("--bundle-dir", required=True, help="Path to omnivoice-design bundle directory.")

    p_bench = sub.add_parser("benchmark", help="Synthesize test lines, compute objective metrics, and run cross-model judges.")
    p_bench.add_argument("--bundle-dir", required=True, help="Path to omnivoice-design bundle directory.")
    p_bench.add_argument("--work-dir", required=True, help="Scratch directory for synthesized WAV outputs.")
    p_bench.add_argument("--omni-python", required=True, help="Python executable with torch/omnivoice/resemblyzer.")
    p_bench.add_argument("--tools-python", required=True, help="Python executable with faster-whisper/parselmouth/pyloudnorm.")
    p_bench.add_argument("--hf-home", default="", help="Local HF cache root for offline Whisper models.")
    p_bench.add_argument("--whisper-model", default="small.en", help="Local faster-whisper model name.")
    p_bench.add_argument("--num-step", type=int, default=24, help="OmniVoice diffusion steps.")
    p_bench.add_argument("--ollama-url", default=DEFAULT_OLLAMA_BASE_URL, help="Local Ollama HTTP base URL.")
    p_bench.add_argument("--num-gpu", type=int, default=None, help="Explicit Ollama num_gpu override (defaults to 10 for >24 GiB models).")
    p_bench.add_argument("--judge-only", action="store_true", help="Re-run LLM judges using existing metrics from --report-json without re-synthesizing.")
    p_bench.add_argument("--gemini-model", default=DEFAULT_GEMINI_MODEL, help="Gemini model name for optional multimodal audio judging.")
    p_bench.add_argument("--report-md", default="docs/voice-cloning-eval-report.md", help="Output markdown report path.")
    p_bench.add_argument("--report-json", default="docs/voice-cloning-eval-report.json", help="Output JSON report path.")

    return parser


def main(argv: Sequence[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    if args.command == "splice":
        return cmd_splice(args)
    if args.command == "verify":
        return cmd_verify(args)
    if args.command == "benchmark":
        return cmd_benchmark(args)
    parser.error(f"Unknown command: {args.command}")
    return 2


if __name__ == "__main__":
    raise SystemExit(main())
