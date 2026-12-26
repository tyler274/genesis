//! Public-domain Project Gutenberg CI corpus verification.
//!
//! Reads fixtures downloaded into `.cache/gutenberg/` by
//! `scripts/fetch-gutenberg-fixtures.sh` and verifies SHA-256 digests against
//! `tests/fixtures/gutenberg-manifest.json`, clean parsing, chapter extraction,
//! dialogue/narration splitting, and `check_spans` invariants.
//!
//! Behavior when `.cache/gutenberg/` is missing:
//! - If `CI=true` (or `CI=1`), **fails** so CI cannot silently skip corpus verification.
//! - Otherwise, skips cleanly so offline local test runs remain green.

use std::path::{Path, PathBuf};

use genesis_formats::{PassageKind, check_spans, parse_file, passages};
use serde::Deserialize;
use sha2::{Digest, Sha256};

#[derive(Debug, Deserialize)]
struct Manifest {
    fixtures: Vec<FixtureEntry>,
}

#[derive(Debug, Deserialize)]
struct FixtureEntry {
    id: u32,
    title: String,
    author: String,
    format: String,
    filename: String,
    sha256: String,
    bytes: usize,
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

fn is_ci_strict() -> bool {
    std::env::var("CI")
        .map(|v| matches!(v.as_str(), "true" | "1" | "TRUE"))
        .unwrap_or(false)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

#[test]
fn gutenberg_public_domain_corpus_parse_and_spans() {
    let root = repo_root();
    let manifest_path = root.join("tests/fixtures/gutenberg-manifest.json");
    let manifest_raw = std::fs::read_to_string(&manifest_path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", manifest_path.display()));
    let manifest: Manifest = serde_json::from_str(&manifest_raw)
        .unwrap_or_else(|e| panic!("failed to parse {}: {e}", manifest_path.display()));
    assert_eq!(manifest.fixtures.len(), 6, "expected 6 Gutenberg fixtures");

    let cache_dir = std::env::var_os("GUTENBERG_CACHE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join(".cache/gutenberg"));

    if !cache_dir.is_dir() {
        if is_ci_strict() {
            panic!(
                "CI=true but Gutenberg cache dir {} is missing; run scripts/fetch-gutenberg-fixtures.sh",
                cache_dir.display()
            );
        }
        eprintln!(
            "Skipping gutenberg_corpus: {} not present (run scripts/fetch-gutenberg-fixtures.sh).",
            cache_dir.display()
        );
        return;
    }

    println!(
        "\n{:<6} | {:<34} | {:>4} | {:>4} | {:>7} | {:>9} | {:>8} | {:>8} | {:<10}",
        "PG#", "Title", "Fmt", "Chs", "Blocks", "Chars", "Passages", "Dialogue", "CheckSpans"
    );
    println!("{}", "-".repeat(114));

    let mut verified = 0usize;
    for entry in &manifest.fixtures {
        let path = cache_dir.join(&entry.filename);
        if !path.is_file() {
            if is_ci_strict() {
                panic!(
                    "CI=true but Gutenberg fixture {} is missing; run scripts/fetch-gutenberg-fixtures.sh",
                    path.display()
                );
            }
            eprintln!(
                "Skipping PG #{} ({}): {} not fetched.",
                entry.id,
                entry.title,
                path.display()
            );
            return;
        }

        let raw = std::fs::read(&path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
        let actual_sha = sha256_hex(&raw);
        assert_eq!(
            actual_sha, entry.sha256,
            "SHA-256 mismatch for PG #{} ({})",
            entry.id, entry.filename
        );
        if entry.bytes > 0 {
            assert_eq!(
                raw.len(),
                entry.bytes,
                "byte-size mismatch for PG #{} ({})",
                entry.id,
                entry.filename
            );
        }

        let doc = parse_file(&path, None)
            .unwrap_or_else(|e| panic!("failed to parse PG #{} ({}): {e}", entry.id, entry.title));
        assert!(
            !doc.chapters.is_empty(),
            "PG #{} ({}) produced zero chapters",
            entry.id,
            entry.title
        );

        let mut total_blocks = 0usize;
        let mut total_chars = 0usize;
        let mut total_passages = 0usize;
        let mut dialogue_passages = 0usize;

        for (idx, ch) in doc.chapters.iter().enumerate() {
            total_blocks += ch.blocks.len();
            total_chars += ch.text.chars().count();
            let ch_passages = passages(std::slice::from_ref(ch));
            check_spans(
                &ch.text,
                &ch_passages,
                &format!("pg{} ch[{idx}] ({})", entry.id, ch.title),
            )
            .unwrap_or_else(|e| {
                panic!(
                    "check_spans failed for PG #{} ({}) chapter {idx}: {e}",
                    entry.id, entry.title
                )
            });
            total_passages += ch_passages.len();
            dialogue_passages += ch_passages
                .iter()
                .filter(|p| p.kind == PassageKind::Dialogue)
                .count();
        }

        assert!(total_blocks > 0, "PG #{} produced zero blocks", entry.id);
        assert!(total_chars > 10_000, "PG #{} unexpectedly short ({total_chars} chars)", entry.id);
        assert!(total_passages > 0, "PG #{} produced zero passages", entry.id);

        if entry.format == "epub" {
            assert!(
                dialogue_passages > 0,
                "expected dialogue passages in PG #{} ({})",
                entry.id,
                entry.title
            );
        } else if entry.id == 808 {
            let has_pirates = doc
                .chapters
                .iter()
                .any(|c| c.text.contains("Pirates of Penzance"));
            assert!(
                has_pirates,
                "expected PG #808 ({}) to contain Pirates of Penzance",
                entry.author
            );
        }

        let display_title = if entry.title.chars().count() > 34 {
            let mut t: String = entry.title.chars().take(31).collect();
            t.push_str("...");
            t
        } else {
            entry.title.clone()
        };
        println!(
            "{:<6} | {:<34} | {:>4} | {:>4} | {:>7} | {:>9} | {:>8} | {:>8} | {:<10}",
            format!("#{}", entry.id),
            display_title,
            doc.format,
            doc.chapters.len(),
            total_blocks,
            total_chars,
            total_passages,
            dialogue_passages,
            "OK"
        );
        verified += 1;
    }

    println!("{}", "-".repeat(114));
    println!("Verified {verified} / {} Project Gutenberg fixtures.", manifest.fixtures.len());
    assert_eq!(verified, manifest.fixtures.len());
}
