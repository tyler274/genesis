#!/usr/bin/env python3
"""Generate UI locale JSON bundles via the Gemini Interactions API.

Loads the English baseline strings from `crates/genesis-i18n/src/locales.rs`,
constructs strict structured-output requests for `POST /v1beta/interactions`,
verifies `{placeholder}` preservation on every translated value, and writes
`{out_dir}/{lang}.json` matching the `genesis_i18n::LocaleBundle` schema.

Usage:
    python3 scripts/translate-locales-gemini.py --dry-run --langs he,ar,ja,vi,yo
    GEMINI_API_KEY=... python3 scripts/translate-locales-gemini.py --langs sw,am,yo
"""

from __future__ import annotations

import argparse
import json
import os
import re
import sys
import urllib.error
import urllib.request
from pathlib import Path
from typing import Final, Sequence, TypedDict

DEFAULT_BASE_URL: Final[str] = "https://generativelanguage.googleapis.com"
DEFAULT_MODEL: Final[str] = "gemini-4-neon"
RECOMMENDED_MODELS: Final[tuple[str, ...]] = ("gemini-4-neon", "gemini-4-helium")
DEFAULT_OUT_DIR: Final[Path] = Path("crates/genesis-i18n/generated-locales")
DEFAULT_LOCALES_RS: Final[Path] = Path("crates/genesis-i18n/src/locales.rs")

RTL_LANGS: Final[frozenset[str]] = frozenset(
    {"ar", "arz", "ary", "he", "arc", "syr", "ur", "fa", "ps", "ckb", "bal", "sd", "ks", "dv", "ug", "yi"}
)

PLACEHOLDER_RE: Final[re.Pattern[str]] = re.compile(r"\{([a-zA-Z0-9_]+)\}")
ENTRY_RE: Final[re.Pattern[str]] = re.compile(r'^\s*"([^"]+)"\s*=>\s*"((?:\\.|[^"\\])*)"\s*,?\s*$')


class InteractionsPayload(TypedDict):
    model: str
    system_instruction: str
    input: str
    response_format: dict[str, object]


class LocaleBundlePayload(TypedDict):
    lang: str
    direction: str
    strings: dict[str, str]


def parse_english_strings(locales_rs_path: Path) -> dict[str, str]:
    """Extracts the baseline `en` key/value pairs from `locales.rs`."""
    text = locales_rs_path.read_text(encoding="utf-8")
    marker = 'locale!("en", TextDirection::Ltr, {'
    start = text.find(marker)
    if start < 0:
        raise ValueError(f"Could not locate English locale block in {locales_rs_path}")
    end = text.find("}),", start)
    if end < 0:
        raise ValueError(f"Could not locate end of English locale block in {locales_rs_path}")

    strings: dict[str, str] = {}
    for line in text[start + len(marker) : end].splitlines():
        match = ENTRY_RE.match(line)
        if match:
            key = match.group(1)
            raw_val = match.group(2)
            value = json.loads(f'"{raw_val}"')
            if isinstance(value, str):
                strings[key] = value
    if not strings:
        raise ValueError(f"Extracted zero English UI strings from {locales_rs_path}")
    return strings


def extract_placeholders(value: str) -> set[str]:
    """Returns the set of `{name}` format placeholders in `value`."""
    return set(PLACEHOLDER_RE.findall(value))


def validate_placeholders(source: dict[str, str], translated: dict[str, str]) -> list[str]:
    """Returns human-readable errors for any missing or altered `{placeholder}` tokens."""
    errors: list[str] = []
    for key, src_val in source.items():
        if key not in translated:
            errors.append(f"missing key '{key}'")
            continue
        expected = extract_placeholders(src_val)
        actual = extract_placeholders(translated[key])
        if expected != actual:
            errors.append(
                f"key '{key}': placeholder mismatch (expected {sorted(expected)}, got {sorted(actual)})"
            )
    return errors


def text_direction_for(lang: str) -> str:
    """Returns `'rtl'` or `'ltr'` for a BCP-47 language tag."""
    normalized = lang.strip().replace("_", "-").lower()
    base = normalized.split("-", maxsplit=1)[0]
    return "rtl" if normalized in RTL_LANGS or base in RTL_LANGS else "ltr"


def build_interactions_payload(
    lang: str,
    english_strings: dict[str, str],
    model: str,
) -> InteractionsPayload:
    """Constructs a Gemini Interactions API request payload for translating UI strings."""
    properties: dict[str, object] = {key: {"type": "string"} for key in english_strings}
    schema: dict[str, object] = {
        "type": "object",
        "properties": properties,
        "required": list(english_strings.keys()),
    }
    system_instruction = (
        "You are an expert software localization translator. "
        "Translate every English UI string into the target BCP-47 language naturally and concisely. "
        "Preserve all format placeholders such as {count} verbatim. "
        "For Semitic languages (Hebrew, Aramaic, Syriac, Arabic) use standard readable orthography. "
        "For tonal languages (Vietnamese, Yoruba, Igbo, Hausa, Thai, Lao, Chinese) preserve all tone marks."
    )
    user_input = (
        f"Target BCP-47 language: {lang}\n"
        f"Direction: {text_direction_for(lang)}\n"
        "Translate the values of this JSON object and return ONLY valid JSON with identical keys:\n"
        f"{json.dumps(english_strings, ensure_ascii=False, indent=2)}"
    )
    return {
        "model": model,
        "system_instruction": system_instruction,
        "input": user_input,
        "response_format": schema,
    }


def extract_model_output_text(response_obj: object) -> str:
    """Extracts `.steps[].content[].text` where `type == 'model_output'`."""
    if not isinstance(response_obj, dict):
        raise ValueError("Gemini response must be a JSON object")
    steps = response_obj.get("steps")
    if isinstance(steps, list):
        chunks: list[str] = []
        for step in steps:
            if not isinstance(step, dict):
                continue
            step_is_model = step.get("type") == "model_output"
            contents = step.get("content")
            if not isinstance(contents, list):
                continue
            for item in contents:
                if not isinstance(item, dict):
                    continue
                item_type = item.get("type")
                text = item.get("text")
                if isinstance(text, str) and (
                    step_is_model or item_type in ("model_output", "text")
                ):
                    chunks.append(text)
        joined = "".join(chunks).strip()
        if joined:
            return joined
    raise ValueError("Gemini response missing model_output text in .steps[].content[]")


def call_gemini_interactions(
    base_url: str,
    api_key: str,
    payload: InteractionsPayload,
) -> dict[str, str]:
    """Calls `POST {base_url}/v1beta/interactions` and parses the JSON string map."""
    url = f"{base_url.rstrip('/')}/v1beta/interactions"
    data = json.dumps(payload).encode("utf-8")
    req = urllib.request.Request(
        url=url,
        data=data,
        method="POST",
        headers={
            "Content-Type": "application/json",
            "x-goog-api-key": api_key,
        },
    )
    try:
        with urllib.request.urlopen(req, timeout=120) as resp:
            raw_body = resp.read().decode("utf-8")
    except urllib.error.HTTPError as exc:
        err_body = exc.read().decode("utf-8", errors="replace")
        raise RuntimeError(f"Gemini API HTTP {exc.code}: {err_body}") from exc

    envelope: object = json.loads(raw_body)
    text = extract_model_output_text(envelope)
    parsed: object = json.loads(text)
    if not isinstance(parsed, dict):
        raise ValueError("Translated JSON output must be an object mapping keys to strings")
    result: dict[str, str] = {}
    for key, val in parsed.items():
        if isinstance(key, str) and isinstance(val, str):
            result[key] = val
    return result


def parse_args(argv: Sequence[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Translate genesis-i18n UI locale packs via Gemini Interactions API."
    )
    parser.add_argument(
        "--langs",
        required=True,
        help="Comma-separated BCP-47 language codes (e.g. he,ar,ja,vi,yo).",
    )
    parser.add_argument(
        "--model",
        default=DEFAULT_MODEL,
        help=f"Gemini model ID (default: {DEFAULT_MODEL}; recommended: {', '.join(RECOMMENDED_MODELS)}).",
    )
    parser.add_argument(
        "--base-url",
        default=DEFAULT_BASE_URL,
        help=f"Gemini API base URL (default: {DEFAULT_BASE_URL}).",
    )
    parser.add_argument(
        "--out-dir",
        type=Path,
        default=DEFAULT_OUT_DIR,
        help=f"Output directory for {{lang}}.json bundles (default: {DEFAULT_OUT_DIR}).",
    )
    parser.add_argument(
        "--locales-rs",
        type=Path,
        default=DEFAULT_LOCALES_RS,
        help=f"Path to locales.rs baseline (default: {DEFAULT_LOCALES_RS}).",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="Print Gemini Interactions API request payloads without calling the API.",
    )
    return parser.parse_args(argv)


def main(argv: Sequence[str] | None = None) -> int:
    args = parse_args(argv)
    langs: list[str] = [item.strip() for item in str(args.langs).split(",") if item.strip()]
    if not langs:
        print("error: --langs must specify at least one language code", file=sys.stderr)
        return 2

    locales_rs: Path = args.locales_rs
    english_strings = parse_english_strings(locales_rs)
    model: str = str(args.model)
    base_url: str = str(args.base_url)
    out_dir: Path = args.out_dir
    dry_run: bool = bool(args.dry_run)

    if dry_run:
        dry_run_requests: list[dict[str, object]] = []
        for lang in langs:
            payload = build_interactions_payload(lang, english_strings, model)
            dry_run_requests.append(
                {
                    "endpoint": f"{base_url.rstrip('/')}/v1beta/interactions",
                    "lang": lang,
                    "direction": text_direction_for(lang),
                    "key_count": len(english_strings),
                    "payload": payload,
                }
            )
        print(json.dumps(dry_run_requests, ensure_ascii=False, indent=2))
        return 0

    api_key = os.environ.get("GEMINI_API_KEY", "").strip()
    if not api_key:
        print("error: GEMINI_API_KEY environment variable is required", file=sys.stderr)
        return 2

    out_dir.mkdir(parents=True, exist_ok=True)
    for lang in langs:
        payload = build_interactions_payload(lang, english_strings, model)
        translated = call_gemini_interactions(base_url, api_key, payload)
        errors = validate_placeholders(english_strings, translated)
        if errors:
            print(f"error: validation failed for '{lang}': {'; '.join(errors)}", file=sys.stderr)
            return 1
        bundle: LocaleBundlePayload = {
            "lang": lang,
            "direction": text_direction_for(lang),
            "strings": translated,
        }
        out_path = out_dir / f"{lang}.json"
        out_path.write_text(json.dumps(bundle, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
        print(f"wrote {out_path} ({len(translated)} keys)")

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
