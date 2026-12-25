#!/usr/bin/env python3
"""Differential harness: Python Calibre vs `calibredb-rs` on a disposable library.

Safety: NEVER touches a live Calibre library. Everything runs inside a fresh
`tempfile.TemporaryDirectory()`.

When Python `calibredb` is on PATH and not blocked by a running Calibre GUI
single-instance lock, compares `calibredb list --for-machine` and
`calibredb search` directly. When `calibredb` reports the running-GUI
single-instance lock, falls back to `calibre-debug` + `LibraryDatabase` on the
same disposable library to still verify real Calibre 9.x parity and measure
startup latency.
"""

from __future__ import annotations

import json
import os
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parents[2]
DEFAULT_BIN = ROOT / "target" / "debug" / "calibredb-rs"


def run(cmd: list[str], env: dict[str, str] | None = None) -> tuple[int, str, str, float]:
    t0 = time.perf_counter()
    proc = subprocess.run(
        cmd,
        capture_output=True,
        text=True,
        env=env,
        check=False,
    )
    elapsed_ms = (time.perf_counter() - t0) * 1000.0
    return proc.returncode, proc.stdout, proc.stderr, elapsed_ms


def seed_disposable_library(rs_bin: Path, lib_dir: Path, fixture_dir: Path) -> None:
    fixtures = [
        (
            "i_robot.txt",
            "Chapter 1\n\nI am a robot.\n",
            [
                "--title", "I, Robot",
                "--authors", "Isaac Asimov",
                "--tags", "sci-fi,classic",
                "--series", "Robots",
                "--series-index", "1",
                "--isbn", "9780553294385",
            ],
        ),
        (
            "foundation.md",
            "# Psychohistory\n\nHari Seldon smiled.\n",
            [
                "--title", "Foundation",
                "--authors", "Isaac Asimov",
                "--tags", "sci-fi,galactic,classic",
                "--series", "Foundation",
                "--series-index", "1",
                "--publisher", "Gnome Press",
            ],
        ),
        (
            "left_hand.html",
            "<html><body><h1>Winter</h1><p>Genly Ai stepped into the snow.</p></body></html>",
            [
                "--title", "The Left Hand of Darkness",
                "--authors", "Ursula K. Le Guin",
                "--tags", "sci-fi,anthropology",
                "--isbn", "9780441478125",
            ],
        ),
    ]
    for fname, body, flags in fixtures:
        fpath = fixture_dir / fname
        fpath.write_text(body, encoding="utf-8")
        rc, out, err, _ = run([str(rs_bin), "--with-library", str(lib_dir), "add", *flags, str(fpath)])
        if rc != 0:
            raise RuntimeError(f"calibredb-rs add failed: {err or out}")


def python_calibredb_probe(
    lib_dir: Path,
) -> tuple[str, list[dict[str, Any]] | None, dict[str, str] | None, list[float]]:
    """Returns (mode, list_rows, search_map, latencies_ms)."""
    calibredb = shutil.which("calibredb")
    fields = "title,authors,tags,series,series_index,isbn,publisher"
    queries = [
        "author:Asimov",
        "tag:classic",
        "author:Asimov AND tag:classic",
        "series:Foundation",
        "formats:TXT",
        'title:"Left Hand"',
    ]

    if calibredb:
        rc, out, err, first_ms = run(
            [calibredb, "--with-library", str(lib_dir), "list", "--for-machine", "--fields", fields]
        )
        combined = (out + "\n" + err).lower()
        if rc == 0 and out.strip().startswith("["):
            rows = json.loads(out)
            search_map: dict[str, str] = {}
            for q in queries:
                src, sout, serr, _ = run([calibredb, "--with-library", str(lib_dir), "search", q])
                if src != 0:
                    raise RuntimeError(f"python calibredb search failed for {q!r}: {serr or sout}")
                search_map[q] = sout.strip()
            latencies = [first_ms]
            for _ in range(4):
                _, _, _, ms = run(
                    [calibredb, "--with-library", str(lib_dir), "list", "--for-machine", "--fields", "title,authors"]
                )
                latencies.append(ms)
            return "calibredb", rows, search_map, latencies
        if "another calibre program" not in combined:
            raise RuntimeError(f"unexpected calibredb failure (rc={rc}): {err or out}")

    calibre_debug = shutil.which("calibre-debug")
    if not calibre_debug:
        return "unavailable", None, None, []

    # Fallback when the host's running Calibre GUI holds `singleinstance('db')`.
    script = r"""
import json, sys, time
t0 = time.perf_counter()
from calibre.library import db as open_db
lib_path = sys.argv[1]
queries = json.loads(sys.argv[2])
cache = open_db(lib_path).new_api
rows = []
for bid in sorted(cache.all_book_ids()):
    mi = cache.get_metadata(bid)
    ids = dict(mi.identifiers or {})
    rows.append({
        "id": int(bid),
        "title": mi.title or "",
        "authors": " & ".join(mi.authors or []),
        "tags": sorted(mi.tags or []),
        "series": mi.series,
        "series_index": float(mi.series_index) if mi.series_index is not None else 1.0,
        "isbn": ids.get("isbn", ""),
        "publisher": mi.publisher or None,
    })
search_map = {}
for q in queries:
    matched = sorted(cache.search(q))
    search_map[q] = ",".join(str(i) for i in matched)
print(json.dumps({"rows": rows, "search": search_map, "elapsed_ms": (time.perf_counter() - t0) * 1000.0}))
"""
    latencies = []
    payload = None
    for i in range(3):
        rc, out, err, wall_ms = run([calibre_debug, "-c", script, str(lib_dir), json.dumps(queries)])
        if rc != 0:
            raise RuntimeError(f"calibre-debug fallback failed (rc={rc}): {err or out}")
        payload = json.loads(out.strip().splitlines()[-1])
        latencies.append(wall_ms)
    assert payload is not None
    return "calibre-debug (GUI lock active)", payload["rows"], payload["search"], latencies


def normalize_row(row: dict[str, Any]) -> dict[str, Any]:
    return {
        "id": int(row["id"]),
        "title": row.get("title", ""),
        "authors": row.get("authors", ""),
        "tags": sorted(row.get("tags") or []),
        "series": row.get("series") or None,
        "series_index": float(row.get("series_index", 1.0)),
        "isbn": row.get("isbn", ""),
        "publisher": row.get("publisher") or None,
    }


def main() -> int:
    rs_bin = Path(sys.argv[1]) if len(sys.argv) > 1 else DEFAULT_BIN
    if not rs_bin.is_file():
        print(f"error: calibredb-rs binary not found at {rs_bin}", file=sys.stderr)
        return 2

    fields = "title,authors,tags,series,series_index,isbn,publisher"
    queries = [
        "author:Asimov",
        "tag:classic",
        "author:Asimov AND tag:classic",
        "series:Foundation",
        "formats:TXT",
        'title:"Left Hand"',
    ]

    with tempfile.TemporaryDirectory(prefix="calibre-diff-") as td:
        tmp = Path(td)
        lib_dir = tmp / "library"
        fixture_dir = tmp / "fixtures"
        fixture_dir.mkdir(parents=True, exist_ok=True)
        seed_disposable_library(rs_bin, lib_dir, fixture_dir)

        rc, rs_out, rs_err, _ = run(
            [str(rs_bin), "--with-library", str(lib_dir), "list", "--for-machine", "--fields", fields]
        )
        if rc != 0:
            raise RuntimeError(f"calibredb-rs list failed: {rs_err or rs_out}")
        rs_rows = [normalize_row(r) for r in json.loads(rs_out)]

        rs_search: dict[str, str] = {}
        for q in queries:
            src, sout, serr, _ = run([str(rs_bin), "--with-library", str(lib_dir), "search", q])
            if src != 0:
                raise RuntimeError(f"calibredb-rs search failed for {q!r}: {serr or sout}")
            rs_search[q] = sout.strip()

        rs_latencies: list[float] = []
        for _ in range(5):
            _, _, _, ms = run(
                [str(rs_bin), "--with-library", str(lib_dir), "list", "--for-machine", "--fields", "title,authors"]
            )
            rs_latencies.append(ms)

        py_mode, py_rows_raw, py_search, py_latencies = python_calibredb_probe(lib_dir)

        report: dict[str, Any] = {
            "mode": py_mode,
            "books": len(rs_rows),
            "rs_binary": str(rs_bin),
            "rs_median_ms": round(statistics.median(rs_latencies), 2),
            "rs_min_ms": round(min(rs_latencies), 2),
            "rs_max_ms": round(max(rs_latencies), 2),
            "search_results": rs_search,
            "parity_ok": True,
        }

        if py_rows_raw is not None and py_search is not None:
            py_rows = [normalize_row(r) for r in py_rows_raw]
            if rs_rows != py_rows:
                report["parity_ok"] = False
                report["metadata_diff"] = {"rust": rs_rows, "python": py_rows}
            if rs_search != py_search:
                report["parity_ok"] = False
                report["search_diff"] = {"rust": rs_search, "python": py_search}
            report["py_median_ms"] = round(statistics.median(py_latencies), 2)
            report["py_min_ms"] = round(min(py_latencies), 2)
            report["py_max_ms"] = round(max(py_latencies), 2)
            if report["rs_median_ms"] > 0:
                report["speedup_x"] = round(report["py_median_ms"] / report["rs_median_ms"], 2)
        else:
            report["note"] = "Neither Python calibredb nor calibre-debug available on PATH; verified Rust only."

        print(json.dumps(report, indent=2))
        return 0 if report["parity_ok"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
