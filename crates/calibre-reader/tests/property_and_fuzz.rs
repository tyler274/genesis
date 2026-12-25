#![deny(warnings)]
//! Deterministic property-based and adversarial fuzz-corpus tests for `calibre-reader`.
//!
//! Uses an in-file `SplitMix64` PRNG so the suite has zero extra dependencies and works
//! cleanly under `--offline`.

use std::collections::BTreeSet;
use std::io::Cursor;
use std::panic::{AssertUnwindSafe, catch_unwind};

use calibre_formats::{Block, BlockKind, Chapter, Document, ReadAlongPassageKind};
use calibre_reader::{
    ChapterSource, Edition, M4bChapter, M4bMetadata, TimedWord, Timeline, TimelinePassage,
    align_chapters, align_transcript_to_chapter, parse_m4b_chapters,
    parse_m4b_chapters_from_reader,
};

#[derive(Clone, Copy)]
struct SplitMix64(u64);

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn gen_range(&mut self, upper: usize) -> usize {
        if upper == 0 {
            0
        } else {
            (self.next_u64() as usize) % upper
        }
    }

    fn gen_bool(&mut self, num: usize, den: usize) -> bool {
        self.gen_range(den) < num
    }

    fn choose<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.gen_range(items.len())]
    }

    fn gen_bytes(&mut self, len: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            out.push((self.next_u64() & 0xff) as u8);
        }
        out
    }
}

const TITLES: &[&str] = &[
    "",
    "Chapter 1",
    "Chapter 1: Down the Rabbit-Hole",
    "Chapter 2",
    "Chapter II",
    "Prologue",
    "Epilogue",
    "Part I",
    "Untitled",
    "Duplicate",
    "Duplicate",
    "Pages 1–10",
    "Pages 11–20",
    "Pages 21–35",
    "Page 1",
    "Page 2",
    "1. Introduction",
    "2. Methods",
    "الفصل الأول",
    "פרק א",
    "第一章",
    "🚀 Launch Day ✨",
    "   ",
    "!!!???",
];

const BODY_SNIPPETS: &[&str] = &[
    "",
    "Alice was beginning to get very tired of sitting by her sister on the bank.",
    "Chapter 1\n\nOnce upon a time in a faraway land.",
    "Pages 1–10 contain the overview and key definitions.",
    "مرحبا بالعالم هذا نص عربي لاختبار المحاذاة.",
    "日本語のテスト文章です。📚✨",
    "Short.",
];

#[test]
fn prop_align_chapters_invariants_across_600_graphs() {
    let mut rng = SplitMix64::new(0xA116_C4A9_0001_2026);
    let iterations = 600usize;

    for iter in 0..iterations {
        let (doc_count, m4b_count) = match iter % 10 {
            0 => (0, 0),
            1 => (0, 1 + rng.gen_range(10)),
            2 => (1 + rng.gen_range(10), 0),
            3 => (1, 1),
            4 => (1, 15 + rng.gen_range(15)), // huge skew
            5 => (15 + rng.gen_range(15), 1), // reverse huge skew
            _ => (rng.gen_range(20), rng.gen_range(20)),
        };

        let pdf_mode = iter % 7 == 0;
        let mut doc_chapters = Vec::with_capacity(doc_count);
        for i in 0..doc_count {
            let title = if pdf_mode {
                format!("Pages {}–{}", i * 10 + 1, (i + 1) * 10)
            } else if rng.gen_bool(1, 3) {
                format!("Chapter {}", i + 1)
            } else {
                (*rng.choose(TITLES)).to_string()
            };
            let body = *rng.choose(BODY_SNIPPETS);
            let block = Block::new(format!("b{i}"), BlockKind::Paragraph, format!("ch{i}#b0"), body);
            doc_chapters.push(Chapter::from_blocks(title, vec![block]));
        }
        let doc = Document::new(format!("Book {iter}"), "EPUB", doc_chapters);

        let mut m4b_chapters = Vec::with_capacity(m4b_count);
        let mut cursor = 0u64;
        for j in 0..m4b_count {
            let dur = if rng.gen_bool(1, 5) {
                0 // zero-length chapter
            } else {
                1 + rng.gen_range(600_000) as u64
            };
            let title = if rng.gen_bool(1, 3) {
                format!("Chapter {}", j + 1)
            } else {
                (*rng.choose(TITLES)).to_string()
            };
            let start_ms = cursor;
            let end_ms = cursor.saturating_add(dur);
            cursor = end_ms;
            m4b_chapters.push(M4bChapter {
                index: j,
                title,
                start_ms,
                end_ms,
            });
        }

        let m4b = M4bMetadata {
            title: Some(format!("Audio {iter}")),
            artist: None,
            album: None,
            duration_ms: cursor,
            chapters: m4b_chapters,
            chapter_source: if m4b_count == 0 {
                ChapterSource::None
            } else {
                ChapterSource::NeroChpl
            },
            file_size_bytes: cursor,
        };

        let report = align_chapters(&doc, &m4b);

        assert!(
            report.is_monotonic,
            "iter {iter}: alignment report is not monotonic"
        );
        assert_eq!(report.doc_chapter_count, doc_count);
        assert_eq!(report.m4b_chapter_count, m4b_count);

        for (name, val) in [
            ("matched_fraction_m4b", report.matched_fraction_m4b),
            ("matched_fraction_doc", report.matched_fraction_doc),
            ("average_confidence", report.average_confidence),
            ("average_title_similarity", report.average_title_similarity),
        ] {
            assert!(
                val.is_finite() && (0.0..=1.0).contains(&val),
                "iter {iter}: {name} out of [0.0, 1.0]: {val}"
            );
        }

        let mut prev_d: Option<usize> = None;
        let mut prev_m: Option<usize> = None;
        let mut matched_d = BTreeSet::new();
        let mut matched_m = BTreeSet::new();

        for cm in &report.matches {
            assert!(
                cm.doc_chapter_index < doc_count,
                "iter {iter}: doc_chapter_index {} out of bounds {doc_count}",
                cm.doc_chapter_index
            );
            assert!(
                cm.m4b_chapter_index < m4b_count,
                "iter {iter}: m4b_chapter_index {} out of bounds {m4b_count}",
                cm.m4b_chapter_index
            );
            if let Some(pd) = prev_d {
                assert!(
                    cm.doc_chapter_index > pd,
                    "iter {iter}: doc index not strictly increasing ({pd} -> {})",
                    cm.doc_chapter_index
                );
            }
            if let Some(pm) = prev_m {
                assert!(
                    cm.m4b_chapter_index > pm,
                    "iter {iter}: m4b index not strictly increasing ({pm} -> {})",
                    cm.m4b_chapter_index
                );
            }
            prev_d = Some(cm.doc_chapter_index);
            prev_m = Some(cm.m4b_chapter_index);
            assert!(matched_d.insert(cm.doc_chapter_index));
            assert!(matched_m.insert(cm.m4b_chapter_index));

            assert!(
                cm.confidence.is_finite() && (0.0..=1.0).contains(&cm.confidence),
                "iter {iter}: match confidence out of bounds: {}",
                cm.confidence
            );
            assert!(
                cm.title_similarity.is_finite() && (0.0..=1.0).contains(&cm.title_similarity),
                "iter {iter}: title_similarity out of bounds: {}",
                cm.title_similarity
            );
            assert!(
                cm.duration_ratio_error.is_finite() && cm.duration_ratio_error >= 0.0,
                "iter {iter}: duration_ratio_error invalid: {}",
                cm.duration_ratio_error
            );
        }

        // Verify matched + unmatched partition all doc and m4b indices.
        for &ud in &report.unmatched_doc_chapters {
            assert!(ud < doc_count, "iter {iter}: unmatched doc index out of bounds");
            assert!(matched_d.insert(ud), "iter {iter}: doc index {ud} both matched and unmatched");
        }
        assert_eq!(matched_d.len(), doc_count, "iter {iter}: doc partition mismatch");

        for &um in &report.unmatched_m4b_chapters {
            assert!(um < m4b_count, "iter {iter}: unmatched m4b index out of bounds");
            assert!(matched_m.insert(um), "iter {iter}: m4b index {um} both matched and unmatched");
        }
        assert_eq!(matched_m.len(), m4b_count, "iter {iter}: m4b partition mismatch");
    }
}

fn mp4_box(fourcc: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let total = 8u32.saturating_add(payload.len() as u32);
    let mut out = Vec::with_capacity(total as usize);
    out.extend_from_slice(&total.to_be_bytes());
    out.extend_from_slice(fourcc);
    out.extend_from_slice(payload);
    out
}

#[test]
fn fuzz_parse_m4b_chapters_panic_free() {
    let mut rng = SplitMix64::new(0x4D34_4200_0002_F022);
    let mut corpus: Vec<Vec<u8>> = vec![
        Vec::new(),
        vec![0; 4],
        vec![0; 8],
        vec![0; 64],
        // size == 0 (extends to EOF)
        b"\x00\x00\x00\x00moov".to_vec(),
        // size == 1 (64-bit extended size = u64::MAX)
        b"\x00\x00\x00\x01moov\xff\xff\xff\xff\xff\xff\xff\xff".to_vec(),
        // size == 1 truncated
        b"\x00\x00\x00\x01moov\x00\x00".to_vec(),
        // size < 8 invalid
        b"\x00\x00\x00\x03moov".to_vec(),
        // giant size in udta/chpl
        mp4_box(b"moov", &mp4_box(b"udta", &mp4_box(b"chpl", &[1, 0, 0, 0, 0, 0, 0, 0, 255]))),
        // truncated mvhd v0 & v1
        mp4_box(b"moov", &mp4_box(b"mvhd", &[0; 4])),
        mp4_box(b"moov", &mp4_box(b"mvhd", &[1; 12])),
        // mvhd with timescale == 0
        mp4_box(b"moov", &mp4_box(b"mvhd", &[0; 32])),
        // chpl with truncated title length
        mp4_box(b"moov", &mp4_box(b"udta", &mp4_box(b"chpl", &[1, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 250, b'A']))),
        // deep nested moov/trak/mdia/minf/stbl
        {
            let mut inner = mp4_box(b"stbl", &[0; 24]);
            for fourcc in [b"minf", b"mdia", b"trak", b"moov"] {
                inner = mp4_box(fourcc, &inner);
            }
            inner
        },
        // fake ftyp + truncated ilst
        {
            let mut v = mp4_box(b"ftyp", b"M4B \x00\x00\x00\x00M4B ");
            v.extend(mp4_box(b"moov", &mp4_box(b"udta", &mp4_box(b"meta", &[0, 0, 0, 0, 0, 0, 0, 12, b'i', b'l', b's', b't']))));
            v
        },
    ];

    for _ in 0..150 {
        let len = rng.gen_range(384);
        corpus.push(rng.gen_bytes(len));
    }

    for (idx, bytes) in corpus.iter().enumerate() {
        let res = catch_unwind(AssertUnwindSafe(|| {
            let mut cursor = Cursor::new(bytes.as_slice());
            let _ = parse_m4b_chapters_from_reader(&mut cursor, bytes.len() as u64);
        }));
        assert!(res.is_ok(), "parse_m4b_chapters_from_reader panicked on corpus[{idx}]");
    }

    // Exercise path-based wrapper on a few adversarial temp files.
    for sample in corpus.iter().take(5) {
        let tmp = tempfile::NamedTempFile::new().expect("temp file");
        std::fs::write(tmp.path(), sample).expect("write temp m4b");
        let res = catch_unwind(AssertUnwindSafe(|| {
            let _ = parse_m4b_chapters(tmp.path());
        }));
        assert!(res.is_ok(), "parse_m4b_chapters panicked on temp file");
    }
}

#[test]
fn fuzz_timeline_seek_and_invalid_construction() {
    let mut rng = SplitMix64::new(0x713E_114E_0003_5EED);

    // Valid timeline built with random positive durations.
    let mut passages = Vec::new();
    let mut cursor = 0u64;
    for i in 0..40usize {
        let dur = 1 + rng.gen_range(50_000) as u64;
        let end = cursor + dur;
        passages.push(TimelinePassage {
            start_ms: cursor,
            end_ms: end,
            keys: vec![format!("ch{}:p{i}", i / 5)],
            chapter: format!("Chapter {}", i / 5 + 1),
            text: format!("Passage {i}"),
            kind: ReadAlongPassageKind::Source,
            utf8_start: None,
            utf8_end: None,
            utf16_start: None,
            utf16_end: None,
        });
        cursor = end;
    }
    let tl = Timeline::from_passages(Edition::Faithful, "deadbeef", cursor, passages)
        .expect("valid timeline");

    // Boundary + extreme seek targets including 0 and u64::MAX.
    let mut targets = vec![0u64, 1, cursor.saturating_sub(1), cursor, cursor.saturating_add(1), u64::MAX];
    for p in tl.passages() {
        targets.push(p.start_ms.saturating_sub(1));
        targets.push(p.start_ms);
        targets.push(p.end_ms.saturating_sub(1));
        targets.push(p.end_ms);
    }
    for _ in 0..500 {
        targets.push(rng.next_u64());
    }
    for t in targets {
        let idx = tl.seek_index(t);
        assert!(idx < tl.len(), "seek_index({t}) out of bounds: {idx} >= {}", tl.len());
        let span = tl.seek(t);
        assert_eq!(span.index, idx);
        let _ = tl.source_anchor_for(t);
    }

    // Zero-duration & overlapping spans must be rejected cleanly, never panic.
    let zero_dur = vec![TimelinePassage {
        start_ms: 0,
        end_ms: 0,
        keys: vec!["a".into()],
        chapter: "Ch1".into(),
        text: "x".into(),
        kind: ReadAlongPassageKind::Source,
        utf8_start: None,
        utf8_end: None,
        utf16_start: None,
        utf16_end: None,
    }];
    assert!(Timeline::from_passages(Edition::Faithful, "sha", 0, zero_dur).is_err());

    let overlapping = vec![
        TimelinePassage {
            start_ms: 0,
            end_ms: 1000,
            keys: vec!["a".into()],
            chapter: "Ch1".into(),
            text: "x".into(),
            kind: ReadAlongPassageKind::Source,
            utf8_start: None,
            utf8_end: None,
            utf16_start: None,
            utf16_end: None,
        },
        TimelinePassage {
            start_ms: 500,
            end_ms: 1500,
            keys: vec!["b".into()],
            chapter: "Ch1".into(),
            text: "y".into(),
            kind: ReadAlongPassageKind::Source,
            utf8_start: None,
            utf8_end: None,
            utf16_start: None,
            utf16_end: None,
        },
    ];
    assert!(Timeline::from_passages(Edition::Faithful, "sha", 1500, overlapping).is_err());
}

#[test]
fn fuzz_align_transcript_to_chapter_panic_free() {
    let mut rng = SplitMix64::new(0x72A4_5C21_0004_9999);
    let words_pool = [
        "",
        "the",
        "quick",
        "brown",
        "fox",
        "jumps",
        "Alice",
        "wonderland",
        "مرحبا",
        "שלום",
        "日本語",
        "🚀",
        "café",
        "!!!",
        "123",
    ];

    for iter in 0..250usize {
        let block_count = rng.gen_range(8);
        let mut blocks = Vec::with_capacity(block_count);
        for b in 0..block_count {
            let wc = rng.gen_range(12);
            let text = (0..wc)
                .map(|_| *rng.choose(&words_pool))
                .collect::<Vec<_>>()
                .join(" ");
            blocks.push(Block::new(
                format!("b{b}"),
                BlockKind::Paragraph,
                format!("ch#b{b}"),
                text,
            ));
        }
        let chapter = Chapter::from_blocks(format!("Ch {iter}"), blocks);

        let tw_count = rng.gen_range(40);
        let mut timed_words = Vec::with_capacity(tw_count);
        for _ in 0..tw_count {
            let start = match rng.gen_range(6) {
                0 => 0,
                1 => rng.next_u64() / 2,
                2 => u64::MAX - 10,
                _ => rng.gen_range(60_000) as u64,
            };
            // Intentionally include zero-duration and overlapping spans (and end < start).
            let end = match rng.gen_range(4) {
                0 => start,
                1 => start.saturating_sub(100),
                _ => start.saturating_add(rng.gen_range(2_000) as u64),
            };
            timed_words.push(TimedWord {
                text: (*rng.choose(&words_pool)).to_string(),
                start_ms: start,
                end_ms: end,
            });
        }

        let res = catch_unwind(AssertUnwindSafe(|| align_transcript_to_chapter(&chapter, &timed_words)));
        let spans = res.unwrap_or_else(|_| panic!("align_transcript_to_chapter panicked on iter {iter}"));

        for span in &spans {
            assert!(
                span.utf8_start <= span.utf8_end && span.utf8_end <= chapter.text.len(),
                "iter {iter}: invalid utf8 span {}..{} (len={})",
                span.utf8_start,
                span.utf8_end,
                chapter.text.len()
            );
            assert!(
                chapter.text.is_char_boundary(span.utf8_start)
                    && chapter.text.is_char_boundary(span.utf8_end),
                "iter {iter}: non-char-boundary utf8 span"
            );
            assert!(
                span.confidence.is_finite() && (0.0..=1.0).contains(&span.confidence),
                "iter {iter}: confidence out of bounds: {}",
                span.confidence
            );
        }
    }
}
