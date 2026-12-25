//! Local-only real-library validation suite (`#[ignore]`).
//!
//! Strictly READ-ONLY against `/home/luluco/Documents/Books/Books/`.
//! Never copies, mutates, or commits copyrighted book files.
//! Gracefully skips if the local corpus directory is absent so public CI stays green.

use std::path::{Path, PathBuf};
use std::time::Instant;

use calibre_formats::parse_file;
use calibre_reader::{
    AlignedSpan, BookKey, Edition, RepairEvidence, Timeline, align_chapters,
    align_transcript_to_chapter, build_readalong_bundle, parse_m4b_chapters, repair_from_bundle,
    sha256_bytes, TimedWord,
};

const CORPUS_ROOT: &str = "/home/luluco/Documents/Books/Books";

fn corpus_path(rel: &str) -> PathBuf {
    Path::new(CORPUS_ROOT).join(rel)
}

fn corpus_available() -> bool {
    Path::new(CORPUS_ROOT).is_dir()
}

fn validate_matched_pair(label: &str, ebook_rel: &str, m4b_rel: &str) {
    let ebook_path = corpus_path(ebook_rel);
    let m4b_path = corpus_path(m4b_rel);
    assert!(ebook_path.exists(), "missing ebook: {}", ebook_path.display());
    assert!(m4b_path.exists(), "missing m4b: {}", m4b_path.display());

    let t0 = Instant::now();
    let doc = parse_file(&ebook_path, None).expect("parse ebook");
    let ebook_ms = t0.elapsed().as_millis();

    let t1 = Instant::now();
    let m4b = parse_m4b_chapters(&m4b_path).expect("parse m4b");
    let m4b_ms = t1.elapsed().as_millis();

    let t2 = Instant::now();
    let report = align_chapters(&doc, &m4b);
    let align_ms = t2.elapsed().as_millis();

    let doc_blocks: usize = doc.chapters.iter().map(|c| c.blocks.len()).sum();
    let doc_chars: usize = doc.chapters.iter().map(|c| c.text.chars().count()).sum();
    println!(
        "[PAIR] {label}\n  ebook: {} chapters, {} blocks, {} chars ({} ms)\n  m4b: source={:?}, {:.2} MB, duration={:.2} h ({} ms), {} chapters\n  align: {}/{} m4b ({:.1}%), {}/{} doc ({:.1}%), avg_title_sim={:.3}, avg_conf={:.3}, monotonic={}, ({} ms)",
        doc.chapters.len(),
        doc_blocks,
        doc_chars,
        ebook_ms,
        m4b.chapter_source,
        (m4b.file_size_bytes as f64) / 1_000_000.0,
        (m4b.duration_ms as f64) / 3_600_000.0,
        m4b_ms,
        m4b.chapters.len(),
        report.matches.len(),
        report.m4b_chapter_count,
        report.matched_fraction_m4b * 100.0,
        report.matches.len(),
        report.doc_chapter_count,
        report.matched_fraction_doc * 100.0,
        report.average_title_similarity,
        report.average_confidence,
        report.is_monotonic,
        align_ms
    );
    for sample in report.matches.iter().take(5) {
        println!(
            "    match: doc[{}]='{}' <-> m4b[{}]='{}' (sim={:.2}, conf={:.2}, start={:.1}m)",
            sample.doc_chapter_index,
            sample.doc_title,
            sample.m4b_chapter_index,
            sample.m4b_title,
            sample.title_similarity,
            sample.confidence,
            (sample.start_ms as f64) / 60_000.0
        );
    }

    assert!(m4b.duration_ms > 0, "{label}: duration_ms must be > 0");
    assert!(!m4b.chapters.is_empty(), "{label}: expected extracted M4B chapters");
    assert!(report.is_monotonic, "{label}: chapter alignment must be monotonic");
}

#[test]
#[ignore]
fn real_library_whispersync_corpus_validation() {
    if !corpus_available() {
        eprintln!("Skipping real_library_whispersync_corpus_validation: {CORPUS_ROOT} not present");
        return;
    }

    // 1. Matched EPUB + M4B: Rise and Kill First
    validate_matched_pair(
        "Rise and Kill First (EPUB + M4B)",
        "Ronen Bergman/Ronen Bergman - Rise and Kill First_ The Secret History of Israel’s Targeted Assassinations-Random House (2018).epub",
        "Ronen Bergman/Rise and Kill First.m4b",
    );

    // 2. Matched PDF + M4B: Origins of The Wheel of Time
    validate_matched_pair(
        "Origins of The Wheel of Time (PDF + M4B)",
        "Michael Livingston/Origins of The Wheel of Time.pdf",
        "Michael Livingston/Origins of The Wheel of Time.m4b",
    );

    // 3. Matched PDF + M4B: Assad or We Burn the Country
    validate_matched_pair(
        "Assad or We Burn the Country (PDF + M4B)",
        "Sam Dagher/Assad or We Burn the Country.pdf",
        "Sam Dagher/Assad or We Burn the Country.m4b",
    );

    // 4. Stress-test 90-chapter omnibus: Lord of the Rings
    let lotr_path = corpus_path(
        "The Lord of the Rings_ The Fellowship of the Ring, The Two Towers, The Return of the King_ The Lord of the Rings Omnibus (50th Anniversary ed) (UK).epub",
    );
    let t_lotr = Instant::now();
    let lotr = parse_file(&lotr_path, None).expect("parse LOTR omnibus");
    let lotr_parse_ms = t_lotr.elapsed().as_millis();
    let lotr_blocks: usize = lotr.chapters.iter().map(|c| c.blocks.len()).sum();

    // Synthesize a 50k-span Whispersync timeline (sampling real blocks / repeating anchors uniquely).
    let mut synth_spans: Vec<AlignedSpan> = Vec::with_capacity(50_000);
    let mut cursor_ms = 0u64;
    let mut ch_idx = 0usize;
    while synth_spans.len() < 50_000 {
        let ch = &lotr.chapters[ch_idx % lotr.chapters.len()];
        for b in &ch.blocks {
            if synth_spans.len() >= 50_000 {
                break;
            }
            if b.source_start >= b.source_end {
                continue;
            }
            let dur = ((b.text.chars().count() as u64) * 55).clamp(250, 15_000);
            let idx = synth_spans.len();
            synth_spans.push(AlignedSpan {
                block_id: format!("lotr-c{ch_idx}-{idx}"),
                chapter_title: ch.title.clone(),
                text: b.text.clone(),
                start_ms: cursor_ms,
                end_ms: cursor_ms + dur,
                utf8_start: b.source_start,
                utf8_end: b.source_end,
                utf16_start: b.source_utf16_start,
                utf16_end: b.source_utf16_end,
                confidence: 0.98,
                matched_words: b.text.split_whitespace().count(),
                expected_words: b.text.split_whitespace().count(),
                inserted_words: 0,
                deleted_words: 0,
                drift_detected: false,
                drift_ms: 0,
            });
            cursor_ms += dur;
        }
        ch_idx += 1;
    }

    let sha = sha256_bytes(b"lotr-omnibus-synthetic-recording");
    let t_bundle = Instant::now();
    let faithful_bundle =
        build_readalong_bundle(Edition::Faithful, sha.clone(), &synth_spans).expect("lotr bundle");
    let bundle_ms = t_bundle.elapsed().as_millis();

    let t_tl = Instant::now();
    let faithful_tl = Timeline::from_bundle(&faithful_bundle).expect("lotr timeline");
    let tl_ms = t_tl.elapsed().as_millis();

    // Benchmark 10,000 O(log n) seeks.
    let t_seek = Instant::now();
    let total_dur = faithful_tl.duration_ms();
    for i in 0..10_000u64 {
        let probe = (i * 9_973) % total_dur;
        let span = faithful_tl.seek(probe);
        assert!(probe >= span.start_ms && probe < span.end_ms);
    }
    let seek_us = t_seek.elapsed().as_micros();

    // Cross-edition anchor resume: create a second timeline with shifted timestamps (study).
    let mut study_spans = synth_spans.clone();
    let mut s_cursor = 0u64;
    for sp in &mut study_spans {
        let d = sp.end_ms.saturating_sub(sp.start_ms) + 25;
        sp.start_ms = s_cursor;
        sp.end_ms = s_cursor + d;
        s_cursor += d;
    }
    let study_bundle =
        build_readalong_bundle(Edition::Study, sha256_bytes(b"lotr-study"), &study_spans)
            .expect("lotr study bundle");
    let study_tl = Timeline::from_bundle(&study_bundle).expect("lotr study timeline");
    let switch = study_tl.switch_from(&faithful_tl, total_dur / 2);
    assert_eq!(switch.source_anchor, faithful_tl.seek(total_dur / 2).block_id);
    assert!(switch.preserved_intra_span_offset || switch.time_ms == switch.active_span.start_ms);

    // Offline timing repair on 50k-span bundle.
    let t_rep = Instant::now();
    let repaired = repair_from_bundle(
        &faithful_bundle,
        &RepairEvidence {
            recording_sha256: sha,
            expected_edition: Edition::Faithful,
            expected_duration_ms: Some(faithful_bundle.duration),
            expected_chapters: None,
            tolerance_ms: 0,
        },
    )
    .expect("lotr offline repair");
    let rep_ms = t_rep.elapsed().as_millis();
    assert_eq!(repaired.passage_count, 50_000);

    // Also run real word-level DP alignment on one real LOTR chapter (first 250 words).
    let sample_ch = lotr
        .chapters
        .iter()
        .find(|c| c.text.split_whitespace().count() >= 150)
        .expect("substantial LOTR chapter");
    let mut t_ms = 0u64;
    let sim_words: Vec<TimedWord> = sample_ch
        .text
        .split_whitespace()
        .take(250)
        .map(|w| {
            let tw = TimedWord::new(w, t_ms, t_ms + 300);
            t_ms += 340;
            tw
        })
        .collect();
    let word_spans = align_transcript_to_chapter(sample_ch, &sim_words);
    assert!(!word_spans.is_empty());

    println!(
        "[STRESS] Lord of the Rings Omnibus (EPUB)\n  chapters={}, blocks={}, parse={} ms\n  50k bundle={} ms, timeline={} ms, 10k seeks={} us ({:.3} us/seek), offline_repair={} ms\n  cross-edition switch anchor={} -> study_ms={}\n  word-dp chapter='{}': {} aligned spans (first conf={:.3})",
        lotr.chapters.len(),
        lotr_blocks,
        lotr_parse_ms,
        bundle_ms,
        tl_ms,
        seek_us,
        (seek_us as f64) / 10_000.0,
        rep_ms,
        switch.source_anchor,
        switch.time_ms,
        sample_ch.title,
        word_spans.len(),
        word_spans[0].confidence
    );

    // 5. Dialogue fiction: Sacred and Terrible Air (EPUB + PDF)
    for (label, rel) in [
        ("Sacred and Terrible Air (EPUB)", "Sacred-and-Terrible-Air.epub"),
        ("Sacred and Terrible Air (PDF)", "Sacred-and-Terrible-Air.pdf"),
    ] {
        let p = corpus_path(rel);
        let t = Instant::now();
        let doc = parse_file(&p, None).expect("parse dialogue fiction");
        let ms = t.elapsed().as_millis();
        let blocks: usize = doc.chapters.iter().map(|c| c.blocks.len()).sum();
        let target_ch = doc
            .chapters
            .iter()
            .find(|c| c.blocks.len() >= 3 && c.text.split_whitespace().count() >= 60)
            .unwrap_or(&doc.chapters[0]);
        let mut wt = 0u64;
        let tws: Vec<TimedWord> = target_ch
            .text
            .split_whitespace()
            .take(120)
            .map(|w| {
                let item = TimedWord::new(w, wt, wt + 280);
                wt += 320;
                item
            })
            .collect();
        let aligned = align_transcript_to_chapter(target_ch, &tws);
        let avg_conf = if aligned.is_empty() {
            0.0
        } else {
            aligned.iter().map(|s| s.confidence).sum::<f64>() / aligned.len() as f64
        };
        println!(
            "[FICTION] {label}: {} chapters, {} blocks, parse={} ms, word-dp spans={}, avg_conf={:.3}",
            doc.chapters.len(),
            blocks,
            ms,
            aligned.len(),
            avg_conf
        );
    }

    // 6. Dense technical: CLRS + FreeBSD
    for (label, rel) in [
        (
            "Introduction to Algorithms (2022, EPUB)",
            "Thomas H. Cormen, Charles E. Leiserson, Ronald L. Rivest, Cliffo - Introduction to Algorithms (2022, The MIT Press).epub",
        ),
        (
            "FreeBSD Operating System 2e (EPUB)",
            "Design and Implementation of the FreeBSD Operating System, The, 2_e.epub",
        ),
    ] {
        let p = corpus_path(rel);
        let t = Instant::now();
        let doc = parse_file(&p, None).expect("parse technical epub");
        let ms = t.elapsed().as_millis();
        let blocks: usize = doc.chapters.iter().map(|c| c.blocks.len()).sum();
        println!(
            "[TECH] {label}: {} chapters, {} blocks, parse={} ms",
            doc.chapters.len(),
            blocks,
            ms
        );
    }

    // 7. Standalone M4B chapter extraction: The End and the Death: Volume I
    let ead_path = corpus_path("Dan Abnett/The End and the Death- Volume I.m4b");
    let t_ead = Instant::now();
    let ead = parse_m4b_chapters(&ead_path).expect("parse End and the Death Vol I");
    let ead_ms = t_ead.elapsed().as_millis();
    assert!(ead.duration_ms > 0);
    assert!(!ead.chapters.is_empty());
    println!(
        "[M4B] The End and the Death - Volume I: source={:?}, {:.2} MB, duration={:.2} h, {} chapters, parse={} ms",
        ead.chapter_source,
        (ead.file_size_bytes as f64) / 1_000_000.0,
        (ead.duration_ms as f64) / 3_600_000.0,
        ead.chapters.len(),
        ead_ms
    );
    for ch in ead.chapters.iter().take(5) {
        println!(
            "    ch[{}]='{}' ({:.1}m..{:.1}m)",
            ch.index,
            ch.title,
            (ch.start_ms as f64) / 60_000.0,
            (ch.end_ms as f64) / 60_000.0
        );
    }

    let _ = BookKey::new("local", "corpus");
}
