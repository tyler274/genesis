use std::io::Cursor;

use calibre_formats::{Block, BlockKind, Chapter, Document};
use calibre_reader::{
    BookKey, DriftConfig, Edition, M4bChapter, M4bMetadata, RepairEvidence, Timeline,
    align_chapters, align_transcript_to_chapter, build_readalong_bundle, detect_drift,
    normalize_title, parse_m4b_chapters_from_reader, repair_from_bundle, sha256_bytes,
    title_similarity, TimedWord, ChapterSource,
};

fn box_bytes(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let total = (8 + payload.len()) as u32;
    let mut out = Vec::with_capacity(total as usize);
    out.extend_from_slice(&total.to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(payload);
    out
}

fn box_ext64(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let total = (16 + payload.len()) as u64;
    let mut out = Vec::with_capacity(total as usize);
    out.extend_from_slice(&1u32.to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(&total.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

fn build_mvhd_v0(timescale: u32, duration: u32) -> Vec<u8> {
    let mut p = Vec::new();
    p.push(0); // version
    p.extend_from_slice(&[0u8; 3]); // flags
    p.extend_from_slice(&0u32.to_be_bytes()); // creation
    p.extend_from_slice(&0u32.to_be_bytes()); // modification
    p.extend_from_slice(&timescale.to_be_bytes());
    p.extend_from_slice(&duration.to_be_bytes());
    p.extend_from_slice(&[0u8; 80]); // rest of mvhd
    box_bytes(b"mvhd", &p)
}

fn build_mvhd_v1(timescale: u32, duration: u64) -> Vec<u8> {
    let mut p = Vec::new();
    p.push(1); // version
    p.extend_from_slice(&[0u8; 3]); // flags
    p.extend_from_slice(&0u64.to_be_bytes()); // creation
    p.extend_from_slice(&0u64.to_be_bytes()); // modification
    p.extend_from_slice(&timescale.to_be_bytes());
    p.extend_from_slice(&duration.to_be_bytes());
    p.extend_from_slice(&[0u8; 80]);
    box_bytes(b"mvhd", &p)
}

fn build_chpl(version: u8, entries: &[(u64, &str)]) -> Vec<u8> {
    let mut p = Vec::new();
    p.push(version);
    p.extend_from_slice(&[0u8; 3]); // flags
    if version == 1 {
        p.extend_from_slice(&0u32.to_be_bytes()); // reserved
    }
    p.push(entries.len() as u8);
    for &(start_ms, title) in entries {
        let start_100ns = start_ms * 10_000;
        p.extend_from_slice(&start_100ns.to_be_bytes());
        let tb = title.as_bytes();
        p.push(tb.len() as u8);
        p.extend_from_slice(tb);
    }
    box_bytes(b"chpl", &p)
}

fn build_ilst_tag(kind: &[u8; 4], value: &str) -> Vec<u8> {
    let mut data = Vec::new();
    data.extend_from_slice(&1u32.to_be_bytes()); // UTF-8
    data.extend_from_slice(&0u32.to_be_bytes()); // locale
    data.extend_from_slice(value.as_bytes());
    let data_box = box_bytes(b"data", &data);
    box_bytes(kind, &data_box)
}

fn build_meta(title: &str, artist: &str, album: &str) -> Vec<u8> {
    let mut ilst_payload = Vec::new();
    ilst_payload.extend_from_slice(&build_ilst_tag(b"\xa9nam", title));
    ilst_payload.extend_from_slice(&build_ilst_tag(b"\xa9ART", artist));
    ilst_payload.extend_from_slice(&build_ilst_tag(b"\xa9alb", album));
    let ilst = box_bytes(b"ilst", &ilst_payload);

    let mut meta_payload = Vec::new();
    meta_payload.extend_from_slice(&[0u8; 4]); // FullBox version+flags
    meta_payload.extend_from_slice(&box_bytes(b"hdlr", &[0u8; 24]));
    meta_payload.extend_from_slice(&ilst);
    box_bytes(b"meta", &meta_payload)
}

fn build_tkhd_v0(track_id: u32) -> Vec<u8> {
    let mut p = Vec::new();
    p.push(0); // version
    p.extend_from_slice(&[0u8; 3]); // flags
    p.extend_from_slice(&0u32.to_be_bytes()); // creation
    p.extend_from_slice(&0u32.to_be_bytes()); // modification
    p.extend_from_slice(&track_id.to_be_bytes());
    p.extend_from_slice(&[0u8; 68]);
    box_bytes(b"tkhd", &p)
}

fn build_mdhd_v0(timescale: u32, duration: u32) -> Vec<u8> {
    let mut p = Vec::new();
    p.push(0);
    p.extend_from_slice(&[0u8; 3]);
    p.extend_from_slice(&0u32.to_be_bytes());
    p.extend_from_slice(&0u32.to_be_bytes());
    p.extend_from_slice(&timescale.to_be_bytes());
    p.extend_from_slice(&duration.to_be_bytes());
    p.extend_from_slice(&[0u8; 4]);
    box_bytes(b"mdhd", &p)
}

fn build_hdlr(handler: &[u8; 4]) -> Vec<u8> {
    let mut p = Vec::new();
    p.extend_from_slice(&[0u8; 4]); // FullBox
    p.extend_from_slice(&[0u8; 4]); // pre_defined
    p.extend_from_slice(handler);
    p.extend_from_slice(&[0u8; 12]);
    box_bytes(b"hdlr", &p)
}

fn build_stts(entries: &[(u32, u32)]) -> Vec<u8> {
    let mut p = Vec::new();
    p.extend_from_slice(&[0u8; 4]);
    p.extend_from_slice(&(entries.len() as u32).to_be_bytes());
    for &(cnt, delta) in entries {
        p.extend_from_slice(&cnt.to_be_bytes());
        p.extend_from_slice(&delta.to_be_bytes());
    }
    box_bytes(b"stts", &p)
}

fn build_stsc(entries: &[(u32, u32, u32)]) -> Vec<u8> {
    let mut p = Vec::new();
    p.extend_from_slice(&[0u8; 4]);
    p.extend_from_slice(&(entries.len() as u32).to_be_bytes());
    for &(fc, spc, sdi) in entries {
        p.extend_from_slice(&fc.to_be_bytes());
        p.extend_from_slice(&spc.to_be_bytes());
        p.extend_from_slice(&sdi.to_be_bytes());
    }
    box_bytes(b"stsc", &p)
}

fn build_stsz(sizes: &[u32]) -> Vec<u8> {
    let mut p = Vec::new();
    p.extend_from_slice(&[0u8; 4]);
    p.extend_from_slice(&0u32.to_be_bytes()); // variable sizes
    p.extend_from_slice(&(sizes.len() as u32).to_be_bytes());
    for &sz in sizes {
        p.extend_from_slice(&sz.to_be_bytes());
    }
    box_bytes(b"stsz", &p)
}

fn build_stco(offsets: &[u32]) -> Vec<u8> {
    let mut p = Vec::new();
    p.extend_from_slice(&[0u8; 4]);
    p.extend_from_slice(&(offsets.len() as u32).to_be_bytes());
    for &o in offsets {
        p.extend_from_slice(&o.to_be_bytes());
    }
    box_bytes(b"stco", &p)
}

fn build_co64(offsets: &[u64]) -> Vec<u8> {
    let mut p = Vec::new();
    p.extend_from_slice(&[0u8; 4]);
    p.extend_from_slice(&(offsets.len() as u32).to_be_bytes());
    for &o in offsets {
        p.extend_from_slice(&o.to_be_bytes());
    }
    box_bytes(b"co64", &p)
}

fn qt_text_sample_utf8(title: &str) -> Vec<u8> {
    let b = title.as_bytes();
    let mut s = Vec::with_capacity(2 + b.len());
    s.extend_from_slice(&(b.len() as u16).to_be_bytes());
    s.extend_from_slice(b);
    s
}

fn qt_text_sample_utf16be(title: &str) -> Vec<u8> {
    let mut payload = vec![0xFE, 0xFF];
    for u in title.encode_utf16() {
        payload.extend_from_slice(&u.to_be_bytes());
    }
    let mut s = Vec::with_capacity(2 + payload.len());
    s.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    s.extend_from_slice(&payload);
    s
}

#[test]
fn parses_nero_chpl_v1_and_itunes_meta_with_mdat_skip() {
    let ftyp = box_bytes(b"ftyp", b"M4B \x00\x00\x00\x00M4B mp42");
    let mdat = box_ext64(b"mdat", &vec![0xAAu8; 4096]);

    let mut udta_payload = Vec::new();
    udta_payload.extend_from_slice(&build_chpl(
        1,
        &[
            (0, "Opening Credits"),
            (15_000, "Chapter 1: The Signal"),
            (75_500, "Chapter 2: Café Noir"),
        ],
    ));
    udta_payload.extend_from_slice(&build_meta(
        "The Signal Book",
        "Ada Lovelace",
        "Collected Works",
    ));
    let udta = box_bytes(b"udta", &udta_payload);

    let mut moov_payload = Vec::new();
    moov_payload.extend_from_slice(&build_mvhd_v1(1000, 120_000));
    moov_payload.extend_from_slice(&udta);
    let moov = box_bytes(b"moov", &moov_payload);

    let mut file = Vec::new();
    file.extend_from_slice(&ftyp);
    file.extend_from_slice(&mdat);
    file.extend_from_slice(&moov);

    let meta = parse_m4b_chapters_from_reader(&mut Cursor::new(&file), file.len() as u64)
        .expect("parse nero chpl v1");
    assert_eq!(meta.chapter_source, ChapterSource::NeroChpl);
    assert_eq!(meta.duration_ms, 120_000);
    assert_eq!(meta.title.as_deref(), Some("The Signal Book"));
    assert_eq!(meta.artist.as_deref(), Some("Ada Lovelace"));
    assert_eq!(meta.album.as_deref(), Some("Collected Works"));
    assert_eq!(meta.chapters.len(), 3);
    assert_eq!(meta.chapters[0].title, "Opening Credits");
    assert_eq!(meta.chapters[0].start_ms, 0);
    assert_eq!(meta.chapters[0].end_ms, 15_000);
    assert_eq!(meta.chapters[1].start_ms, 15_000);
    assert_eq!(meta.chapters[1].end_ms, 75_500);
    assert_eq!(meta.chapters[2].title, "Chapter 2: Café Noir");
    assert_eq!(meta.chapters[2].start_ms, 75_500);
    assert_eq!(meta.chapters[2].end_ms, 120_000);
    assert_eq!(meta.to_chapter_expectations().len(), 3);
}

#[test]
fn parses_nero_chpl_v0_and_mvhd_v0() {
    let ftyp = box_bytes(b"ftyp", b"M4B \x00\x00\x00\x00M4B ");
    let udta = box_bytes(
        b"udta",
        &build_chpl(0, &[(0, "Prologue"), (30_000, "Epilogue")]),
    );
    let mut moov_payload = build_mvhd_v0(44_100, 44_100 * 60);
    moov_payload.extend_from_slice(&udta);
    let moov = box_bytes(b"moov", &moov_payload);

    let mut file = Vec::new();
    file.extend_from_slice(&ftyp);
    file.extend_from_slice(&moov);

    let meta = parse_m4b_chapters_from_reader(&mut Cursor::new(&file), file.len() as u64)
        .expect("parse nero chpl v0");
    assert_eq!(meta.chapter_source, ChapterSource::NeroChpl);
    assert_eq!(meta.duration_ms, 60_000);
    assert_eq!(meta.chapters.len(), 2);
    assert_eq!(meta.chapters[0].duration_ms(), 30_000);
    assert_eq!(meta.chapters[1].duration_ms(), 30_000);
}

#[test]
fn parses_quicktime_text_chapter_track_with_utf16_and_co64() {
    let ftyp = box_bytes(b"ftyp", b"M4B \x00\x00\x00\x00M4B mp42");
    let s1 = qt_text_sample_utf8("Part I: Origins");
    let s2 = qt_text_sample_utf16be("Part II: The Résumé");
    let s3 = qt_text_sample_utf8("Part III: Aftermath");

    let mdat_payload_start = ftyp.len() as u64 + 8;
    let off1 = mdat_payload_start;
    let off2 = off1 + s1.len() as u64;
    let off3 = off2 + s2.len() as u64;

    let mut mdat_payload = Vec::new();
    mdat_payload.extend_from_slice(&s1);
    mdat_payload.extend_from_slice(&s2);
    mdat_payload.extend_from_slice(&s3);
    let mdat = box_bytes(b"mdat", &mdat_payload);

    // Audio track 1 references chapter text track 2 via `tref/chap`.
    let tref = box_bytes(b"tref", &box_bytes(b"chap", &2u32.to_be_bytes()));
    let mut audio_trak_p = build_tkhd_v0(1);
    audio_trak_p.extend_from_slice(&tref);
    let audio_trak = box_bytes(b"trak", &audio_trak_p);

    // Chapter track 2 with co64 (chunks 1 & 2, where chunk 1 has 2 samples, chunk 2 has 1).
    let mut stbl_p = Vec::new();
    stbl_p.extend_from_slice(&build_stts(&[(1, 20_000), (1, 35_000), (1, 45_000)]));
    stbl_p.extend_from_slice(&build_stsc(&[(1, 2, 1), (2, 1, 1)]));
    stbl_p.extend_from_slice(&build_stsz(&[s1.len() as u32, s2.len() as u32, s3.len() as u32]));
    stbl_p.extend_from_slice(&build_co64(&[off1, off3]));
    let minf = box_bytes(b"minf", &box_bytes(b"stbl", &stbl_p));

    let mut mdia_p = build_mdhd_v0(1000, 100_000);
    mdia_p.extend_from_slice(&build_hdlr(b"text"));
    mdia_p.extend_from_slice(&minf);
    let mut text_trak_p = build_tkhd_v0(2);
    text_trak_p.extend_from_slice(&box_bytes(b"mdia", &mdia_p));
    let text_trak = box_bytes(b"trak", &text_trak_p);

    // Also include a shorter Nero chpl to verify QuickTime track wins when richer.
    let udta = box_bytes(b"udta", &build_chpl(1, &[(0, "Fallback 1"), (50_000, "Fallback 2")]));

    let mut moov_p = build_mvhd_v0(1000, 100_000);
    moov_p.extend_from_slice(&audio_trak);
    moov_p.extend_from_slice(&text_trak);
    moov_p.extend_from_slice(&udta);
    let moov = box_bytes(b"moov", &moov_p);

    let mut file = Vec::new();
    file.extend_from_slice(&ftyp);
    file.extend_from_slice(&mdat);
    file.extend_from_slice(&moov);

    let _ = off2;
    let meta = parse_m4b_chapters_from_reader(&mut Cursor::new(&file), file.len() as u64)
        .expect("parse quicktime chapter track");
    assert_eq!(meta.chapter_source, ChapterSource::QuickTimeTrack);
    assert_eq!(meta.chapters.len(), 3);
    assert_eq!(meta.chapters[0].title, "Part I: Origins");
    assert_eq!((meta.chapters[0].start_ms, meta.chapters[0].end_ms), (0, 20_000));
    assert_eq!(meta.chapters[1].title, "Part II: The Résumé");
    assert_eq!((meta.chapters[1].start_ms, meta.chapters[1].end_ms), (20_000, 55_000));
    assert_eq!(meta.chapters[2].title, "Part III: Aftermath");
    assert_eq!((meta.chapters[2].start_ms, meta.chapters[2].end_ms), (55_000, 100_000));
}

#[test]
fn parses_quicktime_stco_32bit_offsets() {
    let ftyp = box_bytes(b"ftyp", b"M4B \x00\x00\x00\x00M4B ");
    let s1 = qt_text_sample_utf8("Alpha");
    let s2 = qt_text_sample_utf8("Beta");
    let start = ftyp.len() as u32 + 8;
    let mut mdat_p = Vec::new();
    mdat_p.extend_from_slice(&s1);
    mdat_p.extend_from_slice(&s2);
    let mdat = box_bytes(b"mdat", &mdat_p);

    let tref = box_bytes(b"tref", &box_bytes(b"chap", &2u32.to_be_bytes()));
    let mut t1 = build_tkhd_v0(1);
    t1.extend_from_slice(&tref);

    let mut stbl = build_stts(&[(2, 10_000)]);
    stbl.extend_from_slice(&build_stsc(&[(1, 1, 1)]));
    stbl.extend_from_slice(&build_stsz(&[s1.len() as u32, s2.len() as u32]));
    stbl.extend_from_slice(&build_stco(&[start, start + s1.len() as u32]));
    let mut mdia = build_mdhd_v0(1000, 20_000);
    mdia.extend_from_slice(&build_hdlr(b"text"));
    mdia.extend_from_slice(&box_bytes(b"minf", &box_bytes(b"stbl", &stbl)));
    let mut t2 = build_tkhd_v0(2);
    t2.extend_from_slice(&box_bytes(b"mdia", &mdia));

    let mut moov_p = build_mvhd_v0(1000, 20_000);
    moov_p.extend_from_slice(&box_bytes(b"trak", &t1));
    moov_p.extend_from_slice(&box_bytes(b"trak", &t2));

    let mut file = Vec::new();
    file.extend_from_slice(&ftyp);
    file.extend_from_slice(&mdat);
    file.extend_from_slice(&box_bytes(b"moov", &moov_p));

    let meta = parse_m4b_chapters_from_reader(&mut Cursor::new(&file), file.len() as u64)
        .expect("parse quicktime stco");
    assert_eq!(meta.chapter_source, ChapterSource::QuickTimeTrack);
    assert_eq!(meta.chapters.len(), 2);
    assert_eq!(meta.chapters[0].title, "Alpha");
    assert_eq!(meta.chapters[1].title, "Beta");
}

#[test]
fn title_normalization_and_monotonic_chapter_alignment() {
    assert_eq!(normalize_title("Chapter IV: The Shadow!"), "chapter 4 the shadow");
    assert_eq!(normalize_title("Chapter 04 — The Shadow"), "chapter 4 the shadow");
    assert!(
        title_similarity(
            &normalize_title("Chapter IV: The Shadow"),
            &normalize_title("Chapter 4 - The Shadow")
        ) > 0.99
    );
    assert!(
        title_similarity(
            &normalize_title("Chapter 2"),
            &normalize_title("Chapter 3")
        ) < 0.35
    );

    let make_ch = |title: &str, text: &str| {
        Chapter::from_blocks(
            title,
            vec![Block::new(
                format!("b-{title}"),
                BlockKind::Paragraph,
                "ch.xhtml#p1",
                text,
            )],
        )
    };
    let doc = Document::new(
        "Test Novel",
        "EPUB",
        vec![
            make_ch("Copyright", "All rights reserved."),
            make_ch("Prologue", &"a".repeat(200)),
            make_ch("Chapter I: Departure", &"b".repeat(1000)),
            make_ch("Chapter II: Arrival", &"c".repeat(1500)),
            make_ch("Index", "Names and places."),
        ],
    );
    let m4b = M4bMetadata {
        title: Some("Test Novel".into()),
        artist: Some("Author".into()),
        album: None,
        duration_ms: 300_000,
        chapter_source: ChapterSource::NeroChpl,
        file_size_bytes: 1_000_000,
        chapters: vec![
            M4bChapter { index: 0, title: "Opening Credits".into(), start_ms: 0, end_ms: 15_000 },
            M4bChapter { index: 1, title: "Prologue".into(), start_ms: 15_000, end_ms: 40_000 },
            M4bChapter { index: 2, title: "Chapter 1 - Departure".into(), start_ms: 40_000, end_ms: 145_000 },
            M4bChapter { index: 3, title: "Chapter 2: Arrival".into(), start_ms: 145_000, end_ms: 290_000 },
            M4bChapter { index: 4, title: "End Credits".into(), start_ms: 290_000, end_ms: 300_000 },
        ],
    };

    let report = align_chapters(&doc, &m4b);
    assert!(report.is_monotonic);
    assert_eq!(report.matches.len(), 3);
    assert_eq!(report.matches[0].doc_title, "Prologue");
    assert_eq!(report.matches[1].doc_title, "Chapter I: Departure");
    assert_eq!(report.matches[2].doc_title, "Chapter II: Arrival");
    assert_eq!(report.unmatched_doc_chapters, vec![0, 4]);
    assert_eq!(report.unmatched_m4b_chapters, vec![0, 4]);
    assert!(report.average_confidence > 0.80);
}

#[test]
fn fuzzy_dp_transcript_alignment_drift_and_bundle_roundtrip() {
    let chapter = Chapter::from_blocks(
        "Chapter 1",
        vec![
            Block::new(
                "ch1-p1",
                BlockKind::Paragraph,
                "ch1.xhtml#p1",
                "It was a bright café morning—\"really bright,\" said Elena.",
            ),
            Block::new(
                "ch1-p2",
                BlockKind::Paragraph,
                "ch1.xhtml#p2",
                "She packed the favour, a brass compass, and hurried toward the harbour.",
            ),
            Block::new(
                "ch1-p3",
                BlockKind::Paragraph,
                "ch1.xhtml#p3",
                "By noon the harbor bells rang across the stone plaza.",
            ),
        ],
    );

    // Whisper-style transcript with:
    // - leading hallucinated intro words ("audible", "presents")
    // - case/punctuation differences and fuzzy spelling ("cafe", "favor", "harbor")
    // - deleted word ("brass")
    // - +9,000 ms drift jump before block 3!
    let mut timed = Vec::new();
    let mut t = 500u64;
    let push_words = |out: &mut Vec<TimedWord>, t: &mut u64, words: &[&str]| {
        for &w in words {
            out.push(TimedWord::new(w, *t, *t + 320));
            *t += 360;
        }
    };
    push_words(&mut timed, &mut t, &["Audible", "presents"]);
    push_words(
        &mut timed,
        &mut t,
        &["it", "was", "a", "bright", "cafe", "morning", "really", "bright", "said", "Elena"],
    );
    push_words(
        &mut timed,
        &mut t,
        // "brass" dropped, "favour" -> "favor", "harbour" -> "harbor"
        &["she", "packed", "the", "favor", "a", "compass", "and", "hurried", "toward", "the", "harbor"],
    );
    // Inject +9s timing drift gap before paragraph 3.
    t += 9_000;
    push_words(
        &mut timed,
        &mut t,
        &["by", "noon", "the", "harbor", "bells", "rang", "across", "the", "stone", "plaza"],
    );

    let spans = align_transcript_to_chapter(&chapter, &timed);
    assert_eq!(spans.len(), 3);

    // Verify exact UTF-8 and UTF-16 offsets against `chapter.text` (multi-byte café & em-dash!).
    for span in &spans {
        assert!(chapter.text.is_char_boundary(span.utf8_start));
        assert!(chapter.text.is_char_boundary(span.utf8_end));
        assert_eq!(&chapter.text[span.utf8_start..span.utf8_end], span.text);
        let u16_prefix = chapter.text[..span.utf8_start].encode_utf16().count();
        let u16_len = span.text.encode_utf16().count();
        assert_eq!(span.utf16_start, u16_prefix);
        assert_eq!(span.utf16_end, u16_prefix + u16_len);
        assert!(span.start_ms < span.end_ms);
    }

    assert!(spans[0].confidence > 0.85, "p1 conf={}", spans[0].confidence);
    assert!(spans[1].confidence > 0.75, "p2 conf={}", spans[1].confidence);
    assert_eq!(spans[1].deleted_words, 1, "expected 'brass' deletion");
    assert!(spans[2].drift_detected, "expected drift flag on p3");
    assert!(spans[2].drift_ms >= 8_000, "drift_ms={}", spans[2].drift_ms);

    let drift_events = detect_drift(&spans, &DriftConfig::default());
    assert!(!drift_events.is_empty());
    assert!(drift_events.iter().any(|e| e.block_id == "ch1-p3"));

    // Build checksum-sealed ReadAlongBundle -> Timeline seek -> offline repair round-trip.
    let sha = sha256_bytes(b"synthetic-audio-bytes");
    let bundle = build_readalong_bundle(Edition::Faithful, sha.clone(), &spans)
        .expect("build readalong bundle");
    let timeline = Timeline::from_bundle(&bundle).expect("timeline from bundle");
    assert_eq!(timeline.len(), 3);

    let seek_mid_p1 = timeline.seek(spans[0].start_ms + 100);
    assert_eq!(seek_mid_p1.block_id, "ch1-p1");
    let seek_mid_p3 = timeline.seek(spans[2].start_ms + 100);
    assert_eq!(seek_mid_p3.block_id, "ch1-p3");
    assert_eq!(seek_mid_p3.utf8_start, Some(spans[2].utf8_start));
    assert_eq!(seek_mid_p3.utf16_end, Some(spans[2].utf16_end));

    let repaired = repair_from_bundle(
        &bundle,
        &RepairEvidence {
            recording_sha256: sha,
            expected_edition: Edition::Faithful,
            expected_duration_ms: Some(bundle.duration),
            expected_chapters: None,
            tolerance_ms: 0,
        },
    )
    .expect("offline repair round-trip");
    assert_eq!(repaired.passage_count, 3);
    assert_eq!(repaired.total_duration_ms, bundle.duration);

    let _ = BookKey::new("lib", "book");
}

#[test]
fn banded_dp_handles_long_chapters_over_limit() {
    // Build a 2,100-word chapter (2,100 * 2,100 = 4.41M > 4M cell limit) to exercise banded DP.
    let mut blocks = Vec::new();
    let mut words = Vec::new();
    let mut t = 0u64;
    for b in 0..70 {
        let mut s = Vec::new();
        for w in 0..30 {
            let tok = format!("word{}x{}", b, w);
            words.push(TimedWord::new(tok.clone(), t, t + 200));
            t += 220;
            s.push(tok);
        }
        blocks.push(Block::new(
            format!("blk-{b}"),
            BlockKind::Paragraph,
            "long.xhtml",
            s.join(" "),
        ));
    }
    let ch = Chapter::from_blocks("Long Chapter", blocks);
    let spans = align_transcript_to_chapter(&ch, &words);
    assert_eq!(spans.len(), 70);
    let avg_conf = spans.iter().map(|s| s.confidence).sum::<f64>() / spans.len() as f64;
    assert!(avg_conf > 0.95, "avg_conf={avg_conf}");
    assert!(spans.windows(2).all(|w| w[0].end_ms <= w[1].start_ms));
}

#[test]
fn pdf_page_range_chapters_align_via_embedded_headings_and_opening_snippet() {
    let make_pdf_ch = |id: &str, title: &str, heading: &str, body: &str| {
        Chapter::from_blocks(
            title,
            vec![
                Block::new(
                    format!("{id}-h1"),
                    BlockKind::Heading,
                    format!("{id}.pdf#h1"),
                    heading,
                ),
                Block::new(
                    format!("{id}-p1"),
                    BlockKind::Paragraph,
                    format!("{id}.pdf#p1"),
                    body,
                ),
            ],
        )
    };

    let doc = Document::new(
        "Sample PDF History",
        "PDF",
        vec![
            make_pdf_ch(
                "p1",
                "Pages 1–20",
                "Prologue: The Quiet Storm",
                &"Opening context and background narrative. ".repeat(30),
            ),
            make_pdf_ch(
                "p2",
                "Pages 21–40",
                "Chapter I: Iron Harbor",
                &"Ships moved slowly across the harbor before dawn. ".repeat(40),
            ),
            make_pdf_ch(
                "p3",
                "Pages 41-60",
                "Northern Lights Over Oslo",
                // Heading overlaps >= 75% of distinctive tokens from M4B title "Chapter 2: The Northern Lights in Oslo".
                &"Winter arrived early in the capital. ".repeat(35),
            ),
            Chapter::from_blocks(
                "Pages 61–80",
                vec![Block::new(
                    "p4-p1",
                    BlockKind::Paragraph,
                    "p4.pdf#p1",
                    format!(
                        "Shadow Diplomacy in Vienna began in late autumn. {}",
                        "Envoys exchanged coded letters nightly. ".repeat(30)
                    ),
                )],
            ),
        ],
    );

    let m4b = M4bMetadata {
        title: Some("Sample PDF History".into()),
        artist: Some("Historian".into()),
        album: None,
        duration_ms: 400_000,
        chapter_source: ChapterSource::QuickTimeTrack,
        file_size_bytes: 2_000_000,
        chapters: vec![
            M4bChapter {
                index: 0,
                title: "Opening Credits".into(),
                start_ms: 0,
                end_ms: 10_000,
            },
            M4bChapter {
                index: 1,
                title: "Prologue: The Quiet Storm".into(),
                start_ms: 10_000,
                end_ms: 95_000,
            },
            M4bChapter {
                index: 2,
                title: "Chapter 1: Iron Harbor".into(),
                start_ms: 95_000,
                end_ms: 205_000,
            },
            M4bChapter {
                index: 3,
                title: "Chapter 2: The Northern Lights in Oslo".into(),
                start_ms: 205_000,
                end_ms: 300_000,
            },
            M4bChapter {
                index: 4,
                title: "Shadow Diplomacy in Vienna".into(),
                start_ms: 300_000,
                end_ms: 390_000,
            },
            M4bChapter {
                index: 5,
                title: "End Credits".into(),
                start_ms: 390_000,
                end_ms: 400_000,
            },
        ],
    };

    let report = align_chapters(&doc, &m4b);
    assert!(report.is_monotonic, "alignment must remain monotonic");
    assert_eq!(report.matches.len(), 4, "expected 4 content chapters matched: {:?}", report.matches);
    assert_eq!(report.matches[0].doc_chapter_index, 0);
    assert_eq!(report.matches[0].m4b_chapter_index, 1);
    assert_eq!(report.matches[1].doc_chapter_index, 1);
    assert_eq!(report.matches[1].m4b_chapter_index, 2);
    assert_eq!(report.matches[2].doc_chapter_index, 2);
    assert_eq!(report.matches[2].m4b_chapter_index, 3);
    assert_eq!(report.matches[3].doc_chapter_index, 3);
    assert_eq!(report.matches[3].m4b_chapter_index, 4);
    assert!(
        report.matches.iter().all(|m| m.title_similarity >= 0.78),
        "expected boosted in-text similarity >= 0.78: {:?}",
        report.matches
    );
    // Generic audio credits remain excluded from in-text matching.
    assert_eq!(report.unmatched_m4b_chapters, vec![0, 5]);
}

#[test]
fn pdf_pure_page_range_chapters_use_monotonic_proportional_fallback() {
    let make_chunk = |id: &str, title: &str, char_len: usize| {
        Chapter::from_blocks(
            title,
            vec![Block::new(
                id,
                BlockKind::Paragraph,
                format!("{id}.pdf#p1"),
                "lorem ipsum dolor sit amet ".repeat(char_len / 27 + 1)
                    .chars()
                    .take(char_len)
                    .collect::<String>(),
            )],
        )
    };

    let doc = Document::new(
        "Scanned PDF Book",
        "PDF",
        vec![
            make_chunk("c1", "Pages 1–25", 1_000),
            make_chunk("c2", "Pages 26–50", 1_500),
            make_chunk("c3", "Pages 51-75", 1_200),
            make_chunk("c4", "Pages 76–100", 1_300),
        ],
    );

    let m4b = M4bMetadata {
        title: Some("Scanned PDF Book".into()),
        artist: Some("Author".into()),
        album: None,
        duration_ms: 500_000,
        chapter_source: ChapterSource::QuickTimeTrack,
        file_size_bytes: 3_000_000,
        chapters: vec![
            M4bChapter {
                index: 0,
                title: "The First Act".into(),
                start_ms: 0,
                end_ms: 100_000,
            },
            M4bChapter {
                index: 1,
                title: "Into the Valley".into(),
                start_ms: 100_000,
                end_ms: 250_000,
            },
            M4bChapter {
                index: 2,
                title: "A Sudden Turn".into(),
                start_ms: 250_000,
                end_ms: 370_000,
            },
            M4bChapter {
                index: 3,
                title: "The Return".into(),
                start_ms: 370_000,
                end_ms: 500_000,
            },
        ],
    };

    let report = align_chapters(&doc, &m4b);
    assert!(report.is_monotonic, "proportional fallback must be strictly monotonic");
    assert_eq!(report.matches.len(), 4, "expected all 4 proportional chunks aligned");
    for (idx, m) in report.matches.iter().enumerate() {
        assert_eq!(m.doc_chapter_index, idx);
        assert_eq!(m.m4b_chapter_index, idx);
        assert!(
            m.confidence <= 0.65 + f64::EPSILON,
            "fallback confidence {} exceeded 0.65 cap",
            m.confidence
        );
        assert!(m.confidence > 0.0);
    }
}

#[test]
fn pdf_in_text_matching_rejects_short_generic_words() {
    let doc = Document::new(
        "Generic Guard PDF",
        "PDF",
        vec![Chapter::from_blocks(
            "Unmatched Section",
            vec![
                Block::new("g1-h", BlockKind::Heading, "g1#h", "Notes on the text"),
                Block::new(
                    "g1-p",
                    BlockKind::Paragraph,
                    "g1#p",
                    "This opening credits discussion explains the title and intro of the volume.",
                ),
            ],
        )],
    );
    let m4b = M4bMetadata {
        title: Some("Generic Guard PDF".into()),
        artist: None,
        album: None,
        duration_ms: 60_000,
        chapter_source: ChapterSource::NeroChpl,
        file_size_bytes: 100_000,
        chapters: vec![
            M4bChapter { index: 0, title: "Opening Credits".into(), start_ms: 0, end_ms: 10_000 },
            M4bChapter { index: 1, title: "Title".into(), start_ms: 10_000, end_ms: 20_000 },
            M4bChapter { index: 2, title: "Intro".into(), start_ms: 20_000, end_ms: 35_000 },
            M4bChapter { index: 3, title: "Introduction".into(), start_ms: 35_000, end_ms: 50_000 },
            M4bChapter { index: 4, title: "End Credits".into(), start_ms: 50_000, end_ms: 60_000 },
        ],
    };

    let report = align_chapters(&doc, &m4b);
    assert!(report.is_monotonic);
    assert_eq!(report.matches.len(), 0, "generic labels should not false-match: {:?}", report.matches);
}
