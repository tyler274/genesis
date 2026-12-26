#![deny(warnings)]
//! Release-mode format parsing & coalescing benchmarks (DAB-1408).
//! Run with: `cargo test --release -p calibre-formats --test perf_benchmarks --offline -- --ignored --nocapture`

use std::time::Instant;

use calibre_formats::{
    Block, BlockKind, BookFormat, Chapter, Document, coalesce_reader_blocks,
    inspect_comic_archive, parse_bytes, write_cbz_bytes, write_epub_bytes,
};
use tempfile::TempDir;

fn build_synthetic_epub(chapter_count: usize, paras_per_ch: usize) -> Vec<u8> {
    let mut chapters = Vec::with_capacity(chapter_count);
    for ch in 0..chapter_count {
        let mut blocks = Vec::with_capacity(paras_per_ch + 1);
        blocks.push(Block::new(
            format!("ch{ch}:h"),
            BlockKind::Heading,
            format!("ch{ch:03}.xhtml"),
            format!("Chapter {}: The Chronicle Continues", ch + 1),
        ));
        for p in 0..paras_per_ch {
            let mut b = Block::new(
                format!("ch{ch}:p{p}"),
                BlockKind::Paragraph,
                format!("ch{ch:03}.xhtml"),
                format!(
                    "In chapter {ch}, passage {p}, the archive preserves luminous ink across distant stars while travelers study ancient maps and quietly verify each careful citation."
                ),
            );
            b.emphasis = p % 5 == 0;
            b.strong = p % 11 == 0;
            blocks.push(b);
        }
        chapters.push(Chapter::from_blocks(format!("Chapter {}", ch + 1), blocks));
    }
    let doc = Document::new("Synthetic Benchmark Chronicle", "Genesis Bench", chapters);
    write_epub_bytes(&doc).expect("write epub")
}

fn minimal_png(seed: u8) -> Vec<u8> {
    // Valid 1x1 PNG with deterministic chunk payload padding (~4 KiB) to resemble small comic pages.
    let mut buf = vec![
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, // PNG signature
        0x00, 0x00, 0x00, 0x0D, b'I', b'H', b'D', b'R',
        0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01,
        0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53, 0xDE,
    ];
    buf.extend(std::iter::repeat_n(seed, 4096));
    buf
}

fn build_synthetic_cbz(pages: usize) -> Vec<u8> {
    let owned: Vec<(String, Vec<u8>)> = (0..pages)
        .map(|i| (format!("{i:04}.png"), minimal_png((i % 251) as u8)))
        .collect();
    let refs: Vec<(&str, &[u8])> = owned
        .iter()
        .map(|(n, b)| (n.as_str(), b.as_slice()))
        .collect();
    write_cbz_bytes(&refs, None).expect("write cbz")
}

#[test]
fn perf_smoke_epub_and_cbz_roundtrip() {
    let epub = build_synthetic_epub(2, 4);
    let doc = parse_bytes(&epub, BookFormat::Epub, "smoke.epub", None).expect("parse epub");
    assert_eq!(doc.chapters.len(), 2);
    let coalesced = coalesce_reader_blocks(&doc.chapters[0].blocks);
    assert!(!coalesced.is_empty());
}

#[test]
#[ignore = "release-mode benchmark; run via scripts/run-perf-bench.sh"]
fn bench_epub_and_cbz_parse_throughput() {
    let epub = build_synthetic_epub(120, 40);
    let epub_mb = epub.len() as f64 / (1024.0 * 1024.0);

    let parse_iters = 5;
    let mut total_parse_ms = 0.0;
    let mut last_doc = None;
    for _ in 0..parse_iters {
        let t0 = Instant::now();
        let doc = parse_bytes(&epub, BookFormat::Epub, "bench-120ch.epub", None).expect("parse epub");
        total_parse_ms += t0.elapsed().as_secs_f64() * 1000.0;
        last_doc = Some(doc);
    }
    let avg_parse_ms = total_parse_ms / parse_iters as f64;
    let throughput_mbs = epub_mb / (avg_parse_ms / 1000.0);
    println!(
        "BENCH calibre_formats.epub_120ch_parse: bytes={} mean={avg_parse_ms:.3}ms throughput={throughput_mbs:.2}MB/s",
        epub.len()
    );

    let doc = last_doc.expect("parsed doc");
    let coal_iters = 20;
    let t_coal = Instant::now();
    let mut block_total = 0usize;
    for _ in 0..coal_iters {
        for ch in &doc.chapters {
            block_total += coalesce_reader_blocks(&ch.blocks).len();
        }
    }
    let avg_coal_ms = (t_coal.elapsed().as_secs_f64() * 1000.0) / coal_iters as f64;
    println!(
        "BENCH calibre_formats.coalesce_120ch: mean={avg_coal_ms:.3}ms guard={block_total}"
    );

    let cbz = build_synthetic_cbz(100);
    let tmp = TempDir::new().expect("tempdir");
    let cbz_path = tmp.path().join("bench-100p.cbz");
    std::fs::write(&cbz_path, &cbz).expect("write cbz file");

    let cbz_iters = 10;
    let t_cbz = Instant::now();
    let mut pages_total = 0usize;
    for _ in 0..cbz_iters {
        let manifest = inspect_comic_archive(&cbz_path).expect("inspect cbz");
        pages_total += manifest.pages.len();
    }
    let avg_cbz_ms = (t_cbz.elapsed().as_secs_f64() * 1000.0) / cbz_iters as f64;
    println!(
        "BENCH calibre_formats.cbz_100p_manifest: bytes={} mean={avg_cbz_ms:.3}ms guard={pages_total}",
        cbz.len()
    );
}
