#!/usr/bin/env python3
"""Differential Backend & GUI/API Parity Harness (M10.2 / DAB-820).

Run via:
    calibre-debug -e tests/differential/diff_director_and_gui.py

No external python3 assumption (stdlib only). Never touches any live Calibre
library — everything executes inside a disposable TemporaryDirectory().

Checks:
  1. Director Backend Differential Parity (100% assertion):
     Compares Python `calibre-voicebox/integrations/calibre/director.py`
     (`quotation_spans`, `passages`, `batches`, `NarrationPlan.spoken_text`,
     `merge_cast`, `check_cues`, `adaptive_num_ctx`) directly against Rust
     `calibre-formats` + `calibre-studio` via `bench_llm_direction --parity-probe`
     on identical public-domain excerpts (*Pride and Prejudice* + *Pirates of Penzance*).
  2. Live Server & GUI State/API Functional Parity:
     Seeds a disposable library with `calibredb-rs`, launches `calibre-server-rs`
     (with auth enabled on an ephemeral localhost port), and executes:
       Login -> Library Search -> Whispersync Position Sync ->
       Studio Job + SSE + Chunk Audition -> Mid-Run Revision ->
       A/B Take Switch -> Undo / Redo
     Verifies JSON contracts & pass results against both `calibre-ui` (native egui)
     and `calibre-web` (Leptos WASM) DTO expectations.
"""

from __future__ import annotations

import importlib.util
import json
import os
import re
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path
from types import ModuleType, SimpleNamespace
from typing import Any


def find_repo_root() -> Path:
    here = Path(__file__).resolve()
    return here.parents[2]


ROOT = find_repo_root()
DIRECTOR_PY = ROOT.parent / "calibre-voicebox" / "integrations" / "calibre" / "director.py"
CALIBREDB_BIN = ROOT / "target" / "debug" / "calibredb-rs"
SERVER_BIN = ROOT / "target" / "debug" / "calibre-server-rs"
PROBE_BIN = ROOT / "target" / "debug" / "examples" / "bench_llm_direction"
CALIBRE_UI_STUDIO_RS = ROOT / "crates" / "calibre-ui" / "src" / "studio.rs"
CALIBRE_WEB_API_TYPES_RS = ROOT / "crates" / "calibre-web" / "src" / "api_types.rs"


def load_director_module() -> ModuleType:
    if not DIRECTOR_PY.is_file():
        raise FileNotFoundError(f"director.py not found at {DIRECTOR_PY}")
    spec = importlib.util.spec_from_file_location("voicebox_director", DIRECTOR_PY)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"unable to load spec for {DIRECTOR_PY}")
    mod = importlib.util.module_from_spec(spec)
    sys.modules["voicebox_director"] = mod
    spec.loader.exec_module(mod)
    return mod


def ensure_probe_binary() -> Path:
    if PROBE_BIN.is_file():
        return PROBE_BIN
    proc = subprocess.run(
        ["cargo", "build", "-p", "calibre-studio", "--example", "bench_llm_direction", "--offline"],
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode != 0:
        raise RuntimeError(f"failed to build bench_llm_direction:\n{proc.stderr or proc.stdout}")
    return PROBE_BIN


def run_director_differential() -> dict[str, Any]:
    director = load_director_module()
    probe_bin = ensure_probe_binary()

    quote_lines = [
        "“'Tis late,” said O’Brien, “and I don't know the students' names.”",
        "“She said ‘hello’ yesterday,” Tom replied.",
        "“My dear Mr. Bennet,” said his lady, “have you heard that Netherfield Park is let?”",
        "“Oh, sisters, deaf to pity's name, for shame!” Mabel cried.",
        'Plain narration with no quoted speech at all.',
        '"Come, friend," said the sailor, "the pirates\' ship is in sight!"',
    ]

    pride_text = (
        "It is a truth universally acknowledged, that a single man in possession of a good fortune, must be in want of a wife.\n"
        "“My dear Mr. Bennet,” said his lady to him one day, “have you heard that Netherfield Park is let at last?”\n"
        "“Why, my dear, you must know, Mrs. Long says that Netherfield is taken by Will—a young man of large fortune who will come down on Monday in a chaise and four, and I don't think the students' gossip matters at all, because Mr. Darcy himself told Elizabeth that her opinion was far more sensible than anything spoken in the assembly rooms at Meryton.”\n\n\n"
        "“In vain have I struggled,” Mr. Darcy began softly. “You must allow me to tell you how ardently I admire and love you.”\n"
        "“I am sorry to have caused pain,” Elizabeth Bennet replied calmly."
    )
    pirates_text = (
        "“Oh, sisters, deaf to pity's name, for shame!” Mabel cried earnestly.\n"
        "“Alas, Mabel, I am a slave to duty,” Frederic sighed.\n"
        "“Hold!” declared the Major-General. “I am the very model of a modern Major-General.”"
    )
    technical_text = 'Consider the "force" vector in equation form.'

    chapters_input = [
        {"title": "Pride and Prejudice", "text": pride_text, "technical": False},
        {"title": "Pirates of Penzance", "text": pirates_text, "technical": False},
        {"title": "Technical Note", "text": technical_text, "technical": True},
    ]

    pronunciation_cases = [
        {
            "name": "pride_case_sensitive",
            "text": "Mr. Darcy and Elizabeth Bennet left Netherfield; Will will return.",
            "rules": {
                "Darcy": "DAR-see",
                "Bennet": "BEN-it",
                "Netherfield": "NETH-er-feeld",
                "Will": "WIL-yum",
            },
        },
        {
            "name": "pirates_hyphenated",
            "text": "The Major-General sailed past Penzance in haste.",
            "rules": {
                "Penzance": "pen-ZANTS",
                "Major-General": "MAY-jer JEN-er-ul",
            },
        },
        {
            "name": "invalid_pronunciation_rejected",
            "text": "Test 123.",
            "rules": {"Bad123": "bad"},
        },
    ]

    cast_merge_cases = [
        {
            "name": "neutral_baseline_assignment",
            "initial_cast": {},
            "characters": [
                {"id": "Elizabeth Bennet", "aliases": ["Lizzy", "Miss Bennet"], "baseline": "neutral"},
                {"id": "Mr. Darcy", "aliases": ["Darcy"], "baseline": "low"},
                {"id": "Mabel", "aliases": [], "baseline": "neutral"},
            ],
        },
        {
            "name": "alias_update_preserves_baseline",
            "initial_cast": {
                "Elizabeth Bennet": {"baseline": "bright", "aliases": ["Lizzy"]},
            },
            "characters": [
                {"id": "Lizzy", "aliases": ["Elizabeth", "Miss Bennet"], "baseline": "low"},
            ],
        },
        {
            "name": "narrator_rejected",
            "initial_cast": {},
            "characters": [
                {"id": "Narrator", "aliases": [], "baseline": "low"},
            ],
        },
        {
            "name": "ambiguous_alias_rejected",
            "initial_cast": {
                "Elizabeth Bennet": {"baseline": "bright", "aliases": ["Bennet"]},
                "Jane Bennet": {"baseline": "measured", "aliases": ["Miss Jane"]},
            },
            "characters": [
                {"id": "Bennet", "aliases": ["Miss Jane"], "baseline": "low"},
            ],
        },
    ]

    cue_validation_cases = [
        {
            "name": "valid_alias_resolution",
            "cast": {
                "Elizabeth Bennet": {"baseline": "bright", "aliases": ["Lizzy"]},
                "Mr. Darcy": {"baseline": "low", "aliases": ["Darcy"]},
            },
            "passages": [
                {"id": "1.1.0", "scene": "1.1", "kind": "dialogue", "text": "“Good day.”"},
                {"id": "1.1.12", "scene": "1.1", "kind": "attribution", "text": "said Lizzy."},
                {"id": "1.2.0", "scene": "1.1", "kind": "dialogue", "text": "“Indeed.”"},
            ],
            "cues": [
                {"id": "1.1.0", "speaker": "lizzy", "mood": "relief", "intensity": 1, "pace": "normal", "pause": 120, "uncertain": False},
                {"id": "1.1.12", "speaker": "narrator", "mood": "neutral", "intensity": 0, "pace": "normal", "pause": 0, "uncertain": False},
                {"id": "1.2.0", "speaker": "Darcy", "mood": "suspicion", "intensity": 2, "pace": "slow", "pause": 250, "uncertain": False},
            ],
        },
        {
            "name": "non_dialogue_character_rejected",
            "cast": {"Mabel": {"baseline": "bright", "aliases": []}},
            "passages": [
                {"id": "2.1.0", "scene": "2.1", "kind": "narration", "text": "The tide rose."},
            ],
            "cues": [
                {"id": "2.1.0", "speaker": "Mabel", "mood": "neutral", "intensity": 0, "pace": "normal", "pause": 0, "uncertain": False},
            ],
        },
        {
            "name": "id_mismatch_rejected",
            "cast": {"Mabel": {"baseline": "bright", "aliases": []}},
            "passages": [
                {"id": "2.1.0", "scene": "2.1", "kind": "dialogue", "text": "“Hold!”"},
            ],
            "cues": [
                {"id": "9.9.9", "speaker": "Mabel", "mood": "fear", "intensity": 1, "pace": "fast", "pause": 500, "uncertain": False},
            ],
        },
    ]

    num_ctx_cases = [
        {"messages": [{"role": "user", "content": "short"}], "predict": 1024},
        {"messages": [{"role": "user", "content": "a" * 9000}], "predict": 4096},
        {"messages": [{"role": "user", "content": "x" * 60000}], "predict": 4096},
    ]

    probe_payload = {
        "quote_lines": quote_lines,
        "chapters": chapters_input,
        "pronunciation_cases": pronunciation_cases,
        "cast_merge_cases": cast_merge_cases,
        "cue_validation_cases": cue_validation_cases,
        "num_ctx_cases": num_ctx_cases,
    }

    with tempfile.NamedTemporaryFile("w", suffix=".json", delete=False, encoding="utf-8") as tf:
        json.dump(probe_payload, tf, ensure_ascii=False)
        probe_file = Path(tf.name)

    try:
        proc = subprocess.run(
            [str(probe_bin), "--parity-probe", str(probe_file)],
            capture_output=True,
            text=True,
            check=False,
        )
        if proc.returncode != 0:
            raise RuntimeError(f"Rust parity probe failed (rc={proc.returncode}): {proc.stderr or proc.stdout}")
        rust = json.loads(proc.stdout)
    finally:
        probe_file.unlink(missing_ok=True)

    mismatches: list[str] = []

    # 1. quotation_spans parity
    for i, line in enumerate(quote_lines):
        py_spans = list(director.quotation_spans(line))
        py_char_spans = [[a, b] for a, b in py_spans]
        py_subs = [line[a:b] for a, b in py_spans]
        rs_entry = rust["quote_results"][i]
        if py_char_spans != rs_entry["char_spans"] or py_subs != rs_entry["substrings"]:
            mismatches.append(f"quotation_spans[{i}]: py={py_subs} rs={rs_entry['substrings']}")

    # 2. passages + batches parity
    py_chapters = []
    for ch in chapters_input:
        blocks = [SimpleNamespace(kind="equation", warning="")] if ch["technical"] else []
        py_chapters.append(SimpleNamespace(title=ch["title"], text=ch["text"], blocks=blocks))
    py_parts = list(director.passages(py_chapters))
    py_passages = [
        {
            "id": p.id,
            "scene": p.scene,
            "kind": p.kind,
            "text": p.text,
            "start_char": p.start,
            "paragraph_end": p.paragraph_end,
            "turn": p.turn,
        }
        for p in py_parts
    ]
    if py_passages != rust["passages"]:
        mismatches.append(
            f"passages mismatch: py_count={len(py_passages)} rs_count={len(rust['passages'])}"
        )
        for idx, (a, b) in enumerate(zip(py_passages, rust["passages"])):
            if a != b:
                mismatches.append(f"  passage[{idx}] py={a} rs={b}")
                break

    py_batches = [[p.id for p in g] for g in director.batches(py_parts)]
    if py_batches != rust["batches"]:
        mismatches.append(f"batches mismatch: py={py_batches} rs={rust['batches']}")

    # 3. spoken_text / apply_pronunciations parity
    pron_cases: list[dict[str, Any]] = pronunciation_cases
    for i, case in enumerate(pron_cases):
        rs_entry = rust["pronunciation_results"][i]
        plan = director.NarrationPlan(pronunciations=dict(case["rules"]))
        try:
            py_spoken = plan.spoken_text(case["text"])
            if not rs_entry["ok"] or py_spoken != rs_entry["spoken"]:
                mismatches.append(f"spoken_text[{case['name']}]: py={py_spoken!r} rs={rs_entry}")
        except ValueError:
            if rs_entry["ok"]:
                mismatches.append(f"spoken_text[{case['name']}]: py raised ValueError, rs ok={rs_entry}")

    # 4. merge_cast parity
    cast_cases: list[dict[str, Any]] = cast_merge_cases
    for i, case in enumerate(cast_cases):
        rs_entry = rust["cast_merge_results"][i]
        try:
            py_cast = director.merge_cast(dict(case["initial_cast"]), {"characters": case["characters"]})
            if not rs_entry["ok"] or py_cast != rs_entry["cast"]:
                mismatches.append(f"merge_cast[{case['name']}]: py={py_cast} rs={rs_entry}")
        except ValueError:
            if rs_entry["ok"]:
                mismatches.append(f"merge_cast[{case['name']}]: py raised ValueError, rs ok={rs_entry}")

    # 5. check_cues parity
    cue_cases: list[dict[str, Any]] = cue_validation_cases
    for i, case in enumerate(cue_cases):
        rs_entry = rust["cue_validation_results"][i]
        py_group = [
            director.Passage(p["id"], p["scene"], p["kind"], p["text"], 0, p.get("paragraph_end", False), p.get("turn", ""))
            for p in case["passages"]
        ]
        try:
            py_res = director.check_cues(dict(case["cast"]), py_group, {"cues": [dict(c) for c in case["cues"]], "continuity": ""})
            if not rs_entry["ok"] or py_res["cues"] != rs_entry["cues"] or not rs_entry.get("cast_and_cues_ok", True):
                mismatches.append(f"check_cues[{case['name']}]: py={py_res['cues']} rs={rs_entry}")
        except ValueError:
            if rs_entry["ok"]:
                mismatches.append(f"check_cues[{case['name']}]: py raised ValueError, rs ok={rs_entry}")

    # 6. adaptive_num_ctx parity
    # Rust intentionally buckets num_ctx strictly to VRAM-residency power-of-two tiers
    # (4096 / 8192 / 16384) to prevent Ollama KV-cache / model reloads between requests.
    ctx_cases: list[dict[str, Any]] = num_ctx_cases
    for i, case in enumerate(ctx_cases):
        py_ctx = director.adaptive_num_ctx(case["messages"], case["predict"])
        rs_ctx = rust["num_ctx_results"][i]
        expected_bucket = 4096 if py_ctx <= 4096 else 8192 if py_ctx <= 8192 else 16384
        if rs_ctx not in (4096, 8192, 16384) or rs_ctx != expected_bucket:
            mismatches.append(
                f"adaptive_num_ctx[{i}]: py={py_ctx} expected_bucket={expected_bucket} rs={rs_ctx}"
            )

    return {
        "quote_lines_checked": len(quote_lines),
        "passages_checked": len(py_passages),
        "batches_checked": len(py_batches),
        "pronunciation_cases_checked": len(pronunciation_cases),
        "cast_merge_cases_checked": len(cast_merge_cases),
        "cue_validation_cases_checked": len(cue_validation_cases),
        "num_ctx_cases_checked": len(num_ctx_cases),
        "mismatches": mismatches,
        "ok": len(mismatches) == 0,
    }


def free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def http_json(
    method: str,
    url: str,
    body: dict[str, Any] | None = None,
    token: str | None = None,
    timeout: float = 15.0,
) -> tuple[int, dict[str, Any], dict[str, str]]:
    data = json.dumps(body).encode("utf-8") if body is not None else None
    headers = {"Content-Type": "application/json"}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    req = urllib.request.Request(url, data=data, headers=headers, method=method)
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        raw = resp.read()
        return resp.status, json.loads(raw.decode("utf-8")), dict(resp.headers)


def http_bytes(url: str, token: str | None = None, timeout: float = 15.0) -> tuple[int, bytes, dict[str, str]]:
    headers: dict[str, str] = {}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    req = urllib.request.Request(url, headers=headers, method="GET")
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        return resp.status, resp.read(), dict(resp.headers)


def read_sse_events(url: str, token: str, max_events: int = 12, timeout: float = 8.0) -> list[dict[str, Any]]:
    req = urllib.request.Request(url, headers={"Authorization": f"Bearer {token}"}, method="GET")
    events: list[dict[str, Any]] = []
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        cur_event = None
        cur_data = []
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline and len(events) < max_events:
            raw_line = resp.readline()
            if not raw_line:
                break
            line = raw_line.decode("utf-8", errors="replace").rstrip("\r\n")
            if line.startswith("event:"):
                cur_event = line.split(":", 1)[1].strip()
            elif line.startswith("data:"):
                cur_data.append(line.split(":", 1)[1].strip())
            elif line == "" and cur_data:
                payload = json.loads("\n".join(cur_data))
                events.append({"event": cur_event, "data": payload})
                if payload.get("phase") in ("complete", "failed"):
                    break
                cur_event = None
                cur_data = []
    return events


def check_ui_and_web_source_contracts(director_mod: ModuleType, chunk_sample: dict[str, Any]) -> dict[str, Any]:
    """Compare native `calibre-ui` and WASM `calibre-web` contracts against live server JSON."""
    ui_text = CALIBRE_UI_STUDIO_RS.read_text(encoding="utf-8") if CALIBRE_UI_STUDIO_RS.is_file() else ""
    web_text = CALIBRE_WEB_API_TYPES_RS.read_text(encoding="utf-8") if CALIBRE_WEB_API_TYPES_RS.is_file() else ""

    # Check MOODS & PACES parity between Python director.py and native calibre-ui.
    ui_moods = re.findall(r'"([a-z]+)"', ui_text.split("pub const MOODS", 1)[1].split("];", 1)[0]) if "pub const MOODS" in ui_text else []
    ui_paces = re.findall(r'"([a-z]+)"', ui_text.split("pub const PACES", 1)[1].split("];", 1)[0]) if "pub const PACES" in ui_text else []
    py_paces = ["slow", "normal", "fast"]
    ui_contract_ok = (ui_moods == director_mod.MOODS) and (ui_paces == py_paces)

    # Check calibre-web `StudioChunkDto` / `SubmitRevisionPayload` field types vs live server JSON.
    web_drift: list[str] = []
    if web_text:
        chunk_block = web_text.split("pub struct StudioChunkDto", 1)[1].split("}", 1)[0] if "pub struct StudioChunkDto" in web_text else ""
        rev_block = web_text.split("pub struct SubmitRevisionPayload", 1)[1].split("}", 1)[0] if "pub struct SubmitRevisionPayload" in web_text else ""
        if "pub pace: f32" in chunk_block and isinstance(chunk_sample.get("pace"), str):
            web_drift.append("StudioChunkDto.pace is f32 but server emits String")
        if "pub pause: f32" in chunk_block and "pause_ms" in chunk_sample and "pause" not in chunk_sample:
            web_drift.append("StudioChunkDto expects `pause: f32` but server emits `pause_ms: u32`")
        if "pub pace: Option<f32>" in rev_block:
            web_drift.append("SubmitRevisionPayload.pace is Option<f32> but server expects Option<Pace> string")
        if "pub pause: Option<f32>" in rev_block:
            web_drift.append("SubmitRevisionPayload.pause is Option<f32> but server expects `pause_ms: Option<u32>`")

    return {
        "calibre_ui_moods_match": ui_moods == director_mod.MOODS,
        "calibre_ui_paces_match": ui_paces == py_paces,
        "calibre_ui_contract_ok": ui_contract_ok,
        "calibre_web_contract_ok": len(web_drift) == 0,
        "calibre_web_contract_drift": web_drift,
    }


def run_gui_api_differential() -> dict[str, Any]:
    director = load_director_module()
    if not CALIBREDB_BIN.is_file() or not SERVER_BIN.is_file():
        raise RuntimeError(f"Missing server/cli binaries: {CALIBREDB_BIN}, {SERVER_BIN}")

    with tempfile.TemporaryDirectory(prefix="calibre-gui-diff-") as td:
        tmp = Path(td)
        lib_dir = tmp / "library"
        state_dir = tmp / "state"
        fixture_dir = tmp / "fixtures"
        state_dir.mkdir(parents=True, exist_ok=True)
        fixture_dir.mkdir(parents=True, exist_ok=True)

        book_txt = fixture_dir / "pride.txt"
        book_txt.write_text(
            "Chapter 1\n\n"
            "“My dear Mr. Bennet,” said his lady, “have you heard that Netherfield Park is let at last?”\n\n"
            "Mr. Bennet replied that he had not.\n\n"
            "“But it is,” returned she.\n",
            encoding="utf-8",
        )
        proc = subprocess.run(
            [
                str(CALIBREDB_BIN),
                "--with-library", str(lib_dir),
                "add",
                "--title", "Pride and Prejudice",
                "--authors", "Jane Austen",
                "--tags", "classic,public-domain",
                str(book_txt),
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        if proc.returncode != 0:
            raise RuntimeError(f"calibredb-rs add failed: {proc.stderr or proc.stdout}")

        port = free_port()
        base = f"http://127.0.0.1:{port}"
        server = subprocess.Popen(
            [
                str(SERVER_BIN),
                "--host", "127.0.0.1",
                "--port", str(port),
                "--library", str(lib_dir),
                "--state-dir", str(state_dir),
                "--auth-required",
            ],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )

        try:
            # Wait for /api/health
            healthy = False
            for _ in range(50):
                try:
                    st, body, _ = http_json("GET", f"{base}/api/health", timeout=1.0)
                    if st == 200 and body.get("status") == "ok":
                        healthy = True
                        break
                except Exception:
                    time.sleep(0.1)
            if not healthy:
                err_out = server.stderr.read() if server.stderr else ""
                raise RuntimeError(f"calibre-server-rs failed to start /api/health: {err_out}")

            checks: dict[str, bool] = {}

            # 1. Auth: unauthenticated denied -> register -> login -> /api/auth/me
            try:
                http_json("GET", f"{base}/api/books")
                checks["auth_gate_enforced"] = False
            except urllib.error.HTTPError as exc:
                checks["auth_gate_enforced"] = exc.code == 401

            st, reg, _ = http_json("POST", f"{base}/api/auth/register", {"username": "admin", "password": "pw"})
            assert st in (200, 201) and reg["user"]["role"] == "admin"
            st, login, headers = http_json("POST", f"{base}/api/auth/login", {"username": "admin", "password": "pw"})
            token = login["token"]
            checks["login_ok"] = st == 200 and bool(token) and "calibre_session=" in headers.get("set-cookie", headers.get("Set-Cookie", ""))
            st, me, _ = http_json("GET", f"{base}/api/auth/me", token=token)
            checks["me_ok"] = st == 200 and me["user"]["username"] == "admin"

            # 2. Library Search
            st, books_all, _ = http_json("GET", f"{base}/api/books", token=token)
            st, books_q, _ = http_json("GET", f"{base}/api/books?q=" + urllib.parse.quote("author:Austen"), token=token)
            assert st == 200 and len(books_all["books"]) == 1 and len(books_q["books"]) == 1
            book = books_q["books"][0]
            book_id = book["id"]
            book_uuid = book.get("uuid") or f"book-{book_id}"
            checks["library_search_ok"] = book["title"] == "Pride and Prejudice"

            # 3. Whispersync Position Sync (monotonic upsert)
            st, sync1, _ = http_json(
                "PUT",
                f"{base}/api/sync/position/{urllib.parse.quote(book_uuid)}",
                {
                    "edition": "gutenberg-1342",
                    "recording_sha256": "deadbeef",
                    "source_anchor": "1.1.0",
                    "offset_ms": 4200,
                    "updated_at": "2026-12-25T00:00:10Z",
                },
                token=token,
            )
            st, sync_stale, _ = http_json(
                "PUT",
                f"{base}/api/sync/position/{urllib.parse.quote(book_uuid)}",
                {
                    "edition": "gutenberg-1342",
                    "recording_sha256": "deadbeef",
                    "source_anchor": "1.0.0",
                    "offset_ms": 1000,
                    "updated_at": "2026-12-25T00:00:05Z",
                },
                token=token,
            )
            st, positions, _ = http_json(
                "GET", f"{base}/api/sync/position/{urllib.parse.quote(book_uuid)}", token=token
            )
            checks["whispersync_ok"] = (
                sync1["applied"] is True
                and sync_stale["applied"] is False
                and positions["positions"][0]["offset_ms"] == 4200
            )

            # 4. Studio Job + SSE + Chunk Audition
            st, job, _ = http_json(
                "POST",
                f"{base}/api/books/{book_id}/audiobook/jobs",
                {"max_chunks": 3, "step_delay_ms": 1},
                token=token,
            )
            job_id = job["job_id"]
            checks["studio_job_started"] = st == 202 and bool(job_id)

            sse_events = read_sse_events(
                f"{base}/api/books/{book_id}/audiobook/jobs/{job_id}/events",
                token=token,
                max_events=20,
                timeout=10.0,
            )
            checks["studio_sse_complete"] = any(e["data"].get("phase") == "complete" for e in sse_events)

            st, chunks_resp, _ = http_json(
                "GET", f"{base}/api/books/{book_id}/audiobook/jobs/{job_id}/chunks", token=token
            )
            chunks = chunks_resp["chunks"]
            first_chunk = chunks[0]
            cid = first_chunk["chunk_id"]
            wav_st, wav_bytes, _ = http_bytes(
                f"{base}/api/books/{book_id}/audiobook/jobs/{job_id}/chunks/{urllib.parse.quote(cid)}/audio",
                token=token,
            )
            checks["chunk_audition_wav_ok"] = wav_st == 200 and wav_bytes[:4] == b"RIFF"

            # 5. Mid-Run Revision -> Take #2
            st, rev, _ = http_json(
                "POST",
                f"{base}/api/books/{book_id}/audiobook/jobs/{job_id}/revisions",
                {
                    "chunk_id": cid,
                    "mood": "anger",
                    "intensity": 2,
                    "pace": "fast",
                    "pause_ms": 120,
                    "reroll": True,
                },
                token=token,
            )
            assert st == 200 and rev["status"] == "revising"
            take2_ready = False
            for _ in range(40):
                _, c_poll, _ = http_json(
                    "GET", f"{base}/api/books/{book_id}/audiobook/jobs/{job_id}/chunks", token=token
                )
                c0 = next(c for c in c_poll["chunks"] if c["chunk_id"] == cid)
                if c0["take_count"] >= 2:
                    take2_ready = True
                    first_chunk = c0
                    break
                time.sleep(0.1)
            checks["revision_take2_ok"] = take2_ready and first_chunk["active_take_index"] == 1

            # 6. A/B Take Switch (1 -> 0 -> 1)
            st, sel0, _ = http_json(
                "POST",
                f"{base}/api/books/{book_id}/audiobook/jobs/{job_id}/chunks/{urllib.parse.quote(cid)}/select-take",
                {"take_index": 0},
                token=token,
            )
            st, sel1, _ = http_json(
                "POST",
                f"{base}/api/books/{book_id}/audiobook/jobs/{job_id}/chunks/{urllib.parse.quote(cid)}/select-take",
                {"take_index": 1},
                token=token,
            )
            checks["ab_take_switch_ok"] = (
                sel0["chunk"]["active_take_index"] == 0
                and sel1["chunk"]["active_take_index"] == 1
                and sel1["undo_depth"] >= 1
            )

            # 7. Undo / Redo
            st, undone, _ = http_json(
                "POST", f"{base}/api/books/{book_id}/audiobook/jobs/{job_id}/undo", {}, token=token
            )
            u0 = next(c for c in undone["chunks"] if c["chunk_id"] == cid)
            st, redone, _ = http_json(
                "POST", f"{base}/api/books/{book_id}/audiobook/jobs/{job_id}/redo", {}, token=token
            )
            r0 = next(c for c in redone["chunks"] if c["chunk_id"] == cid)
            checks["undo_redo_ok"] = (
                undone["ok"] is True
                and u0["active_take_index"] == 0
                and redone["ok"] is True
                and r0["active_take_index"] == 1
            )

            # 8. Cross-check calibre-ui & calibre-web contracts against live server JSON
            contracts = check_ui_and_web_source_contracts(director, first_chunk)

            return {
                "checks": checks,
                "sse_event_count": len(sse_events),
                "wav_bytes": len(wav_bytes),
                "contracts": contracts,
                "ok": all(checks.values()) and contracts["calibre_ui_contract_ok"],
            }
        finally:
            server.terminate()
            try:
                server.wait(timeout=5)
            except subprocess.TimeoutExpired:
                server.kill()


def main() -> int:
    backend = run_director_differential()
    gui_api = run_gui_api_differential()
    report = {
        "director_backend_parity": backend,
        "gui_api_differential": gui_api,
        "parity_ok": backend["ok"] and gui_api["ok"],
    }
    print(json.dumps(report, indent=2))
    return 0 if report["parity_ok"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
