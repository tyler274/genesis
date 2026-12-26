#![deny(warnings)]

use std::collections::BTreeMap;
use std::fs;
use std::time::Instant;

use genesis_formats::{
    ReadAlongBundle, ReadAlongInterval, ReadAlongPassage, ReadAlongPassageKind,
    utf8_to_utf16_offset,
};
use genesis_reader::{
    AnchorStore, BookKey, ChapterExpectation, Edition, LegacyMark, MigrationOutcome, RepairError,
    RepairEvidence, Timeline, TimelinePassage, evidence_path, index_path, load_index,
    load_or_repair, repair_and_rebuild_index, repair_from_bundle, save_evidence, save_index,
    sha256_bytes, state_dir_for_workspace,
};

fn passage(
    key: &str,
    chapter: &str,
    text: &str,
    kind: ReadAlongPassageKind,
    ms: u64,
) -> ReadAlongInterval {
    let utf8_start = 0;
    let utf8_end = text.len();
    let utf16_start = utf8_to_utf16_offset(text, utf8_start);
    let utf16_end = utf8_to_utf16_offset(text, utf8_end);
    ReadAlongInterval {
        ms,
        passage: ReadAlongPassage {
            keys: vec![key.to_owned()],
            chapter: chapter.to_owned(),
            text: text.to_owned(),
            kind,
            source_start: Some(utf8_start),
            source_end: Some(utf8_end),
            source_utf16_start: Some(utf16_start),
            source_utf16_end: Some(utf16_end),
        },
    }
}

fn faithful_bundle(digest: &str) -> ReadAlongBundle {
    ReadAlongBundle::build(
        "faithful",
        digest,
        vec![
            passage("ch1:p1", "Chapter 1", "Opening sentence.", ReadAlongPassageKind::Source, 5_000),
            passage("ch1:p2", "Chapter 1", "Second sentence.", ReadAlongPassageKind::Source, 7_000),
            passage("ch2:p1", "Chapter 2", "Next chapter starts here.", ReadAlongPassageKind::Source, 10_000),
        ],
    )
    .expect("valid faithful bundle")
}

fn study_bundle(digest: &str) -> ReadAlongBundle {
    ReadAlongBundle::build(
        "study",
        digest,
        vec![
            passage("ch1:p1", "Chapter 1", "Opening sentence.", ReadAlongPassageKind::Source, 5_000),
            passage(
                "ch1:p1",
                "Chapter 1",
                "Study note explaining the opening sentence.",
                ReadAlongPassageKind::Commentary,
                15_000,
            ),
            passage("ch1:p2", "Chapter 1", "Second sentence.", ReadAlongPassageKind::Source, 7_000),
            passage(
                "ch2:p1",
                "Chapter 2",
                "Next chapter starts here (annotated).",
                ReadAlongPassageKind::Source,
                12_000,
            ),
        ],
    )
    .expect("valid study bundle")
}

#[test]
fn cache_purge_survival_and_offline_rebuild() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let profile_dir = tmp.path().join("profile");
    let cache_root = tmp.path().join("wav-cache");
    fs::create_dir_all(&cache_root).expect("create cache");
    let temp_wav = cache_root.join("chapter-01.wav");
    fs::write(&temp_wav, b"disposable-wav-data").expect("write temp wav");

    let recording_bytes = b"mastered-m4b-bytes-faithful-v1";
    let recording_path = tmp.path().join("book-faithful.m4b");
    fs::write(&recording_path, recording_bytes).expect("write recording");
    let digest = sha256_bytes(recording_bytes);

    let state_root = state_dir_for_workspace(&profile_dir, &cache_root);
    let book = BookKey::with_fingerprint("lib-1111", "book-2222", "src-fp-abcd");
    let bundle = faithful_bundle(&digest);

    // Save durable evidence, index, and anchor mark OUTSIDE the disposable cache.
    let ev_path = save_evidence(&state_root, &book, &bundle).expect("save evidence");
    let tl = Timeline::from_bundle(&bundle).expect("timeline");
    let idx_path = save_index(&state_root, &book, &tl).expect("save index");
    assert!(!ev_path.starts_with(&cache_root));
    assert!(!idx_path.starts_with(&cache_root));

    let store_path = state_root.join("progress.json");
    let mut store = AnchorStore::open(&store_path).expect("open store");
    let mark = tl.mark_at(&book, 6_250, 1_700_000_000_000);
    assert!(store.record_mark(mark.clone()).expect("record mark"));
    store.save().expect("save store");
    drop(store);

    // Purge the entire disposable WAV cache AND delete the derived index file.
    fs::remove_dir_all(&cache_root).expect("purge cache");
    fs::remove_file(&idx_path).expect("delete derived index");
    assert!(!cache_root.exists());
    assert!(!idx_path.exists());

    // Reopen durable store & rebuild index offline from retained evidence.
    let reopened = AnchorStore::open(&store_path).expect("reopen store after purge");
    let report = load_or_repair(&state_root, &book, Edition::Faithful, &recording_path, Some(22_000), None, 0)
        .expect("rebuild offline");
    assert!(report.was_rebuilt);
    assert_eq!(report.recording_sha256, digest);
    assert_eq!(reopened.resume_position("lib-1111", "book-2222", &report.timeline), 6_250);
    assert_eq!(fs::read(&recording_path).expect("read m4b"), recording_bytes);
}

#[test]
fn two_restart_durability_and_no_filename_in_keys() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let store_path = tmp.path().join("state").join("anchors.json");
    let book = BookKey::new("lib-alpha", "book-beta");
    let digest = sha256_bytes(b"recording-a");
    let tl = Timeline::from_bundle(&faithful_bundle(&digest)).expect("timeline");

    // Session 1: write initial mark at ch1:p2 (offset 8_400 ms).
    {
        let mut s1 = AnchorStore::open(&store_path).expect("open 1");
        let m1 = tl.mark_at(&book, 8_400, 100);
        assert!(s1.record_mark(m1).expect("record m1"));
        s1.save().expect("save 1");
    }

    // Session 2 (restart 1): confirm mark survived, advance (or move backward) with newer timestamp.
    {
        let mut s2 = AnchorStore::open(&store_path).expect("open 2");
        assert_eq!(s2.resume_position("lib-alpha", "book-beta", &tl), 8_400);
        // A stale mark on the same composite key is rejected outright.
        let stale_same_key = tl.mark_at(&book, 8_100, 50); // same anchor ch1:p2, older than 100!
        assert!(!s2.record_mark(stale_same_key).expect("reject stale overwrite on same key"));
        assert_eq!(s2.resume_position("lib-alpha", "book-beta", &tl), 8_400);

        // An older mark on a different anchor does not replace latest_for_book.
        let stale_other_anchor = tl.mark_at(&book, 1_000, 50);
        assert!(s2.record_mark(stale_other_anchor).expect("store historical anchor"));
        assert_eq!(s2.resume_position("lib-alpha", "book-beta", &tl), 8_400);

        let m2 = tl.mark_at(&book, 14_250, 250);
        assert!(s2.record_mark(m2).expect("record m2"));
        s2.save().expect("save 2");
    }

    // Session 3 (restart 2): confirm newer mark survived and JSON has no filename keys.
    {
        let s3 = AnchorStore::open(&store_path).expect("open 3");
        let latest = s3
            .latest_for_book("lib-alpha", "book-beta")
            .expect("latest mark");
        assert_eq!(latest.source_anchor, "ch2:p1");
        assert_eq!(latest.offset_ms, 14_250);
        assert_eq!(latest.updated_at_ms, 250);
        assert_eq!(s3.resume_position("lib-alpha", "book-beta", &tl), 14_250);

        let raw = fs::read_to_string(&store_path).expect("read json");
        assert!(!raw.contains(".m4b"));
        assert!(!raw.contains("filename"));
    }

    // Corrupting the persisted store triggers a checksum error instead of silent data loss.
    let tampered = fs::read_to_string(&store_path)
        .expect("read store")
        .replace("14250", "99999");
    fs::write(&store_path, tampered).expect("write tampered");
    assert!(AnchorStore::open(&store_path).is_err());
}

#[test]
fn idempotent_legacy_migration_never_clobbers_newer_marks() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let store_path = tmp.path().join("anchors.json");
    let legacy_path = tmp.path().join("legacy-progress.json");
    let book = BookKey::new("lib-1", "book-1");
    let digest = sha256_bytes(b"faithful-audio");
    let tl = Timeline::from_bundle(&faithful_bundle(&digest)).expect("timeline");
    let mut timelines = BTreeMap::new();
    timelines.insert(Edition::Faithful, tl.clone());

    let legacy = LegacyMark {
        name: "faithful".into(),
        digest: digest.clone(),
        ms: 6_500,
        key: "ch1:p2".into(),
        updated_at_ms: 1_000,
    };
    let legacy_json = serde_json::to_string_pretty(&legacy).expect("serialize legacy");
    fs::write(&legacy_path, &legacy_json).expect("write legacy file");

    let mut store = AnchorStore::open(&store_path).expect("open store");
    // First migration succeeds.
    match store
        .migrate_legacy_file(&legacy_path, "lib-1", "book-1", &timelines)
        .expect("migrate 1")
    {
        MigrationOutcome::Migrated(m) => {
            assert_eq!(m.source_anchor, "ch1:p2");
            assert_eq!(m.offset_ms, 6_500);
        }
        other => panic!("expected Migrated, got {other:?}"),
    }
    // Second migration is idempotent.
    assert_eq!(
        store
            .migrate_legacy_file(&legacy_path, "lib-1", "book-1", &timelines)
            .expect("migrate 2"),
        MigrationOutcome::AlreadyMigrated
    );
    // Legacy file is preserved untouched.
    assert_eq!(fs::read_to_string(&legacy_path).expect("read legacy"), legacy_json);

    // Record a newer mark on ch2:p1; re-running an older legacy mark must NOT clobber it.
    let newer = tl.mark_at(&book, 15_000, 5_000);
    assert!(store.record_mark(newer).expect("record newer"));
    let older_legacy = LegacyMark {
        name: "faithful".into(),
        digest: digest.clone(),
        ms: 2_000,
        key: "ch1:p1".into(),
        updated_at_ms: 500,
    };
    match store
        .migrate_legacy_mark(&older_legacy, "lib-1", "book-1", &tl)
        .expect("migrate older")
    {
        MigrationOutcome::SkippedNewerExists {
            existing_updated_at_ms: 5_000,
            legacy_updated_at_ms: 500,
        } => {}
        other => panic!("expected SkippedNewerExists, got {other:?}"),
    }
    assert_eq!(store.resume_position("lib-1", "book-1", &tl), 15_000);

    // Unavailable edition is skipped cleanly.
    let study_legacy = LegacyMark {
        name: "study".into(),
        digest: "other".into(),
        ms: 500,
        key: "ch1:p1".into(),
        updated_at_ms: 9_999,
    };
    assert!(matches!(
        store
            .migrate_legacy_mark(&study_legacy, "lib-1", "book-1", &tl)
            .expect("migrate unavailable"),
        MigrationOutcome::SkippedUnavailable { .. }
    ));
}

#[test]
fn cross_edition_switch_and_commentary_return_anchor() {
    let faithful_digest = sha256_bytes(b"faithful-bytes");
    let study_digest = sha256_bytes(b"study-bytes");
    let faithful = Timeline::from_bundle(&faithful_bundle(&faithful_digest)).expect("faithful");
    let study = Timeline::from_bundle(&study_bundle(&study_digest)).expect("study");

    // In faithful: ch1:p1=[0..5000], ch1:p2=[5000..12000], ch2:p1=[12000..22000]
    // In study:    ch1:p1=[0..5000], commentary=[5000..20000], ch1:p2=[20000..27000], ch2:p1=[27000..39000]

    // 1. Inside study commentary (t = 13_000 ms) -> switch back to faithful exits to ch1:p1 start (0 ms).
    let back = faithful.switch_from(&study, 13_000);
    assert!(back.exited_commentary);
    assert!(!back.exact_same_recording);
    assert!(!back.preserved_intra_span_offset);
    assert_eq!(back.source_anchor, "ch1:p1");
    assert_eq!(back.time_ms, 0);
    assert_eq!(back.active_span.block_id, "ch1:p1");

    // 2. Shared identical Source text (ch1:p2) at faithful t=7_500 (+2_500 ms into span)
    //    maps to study t=22_500 (20_000 + 2_500), NEVER raw timestamp 7_500!
    let to_study = study.switch_from(&faithful, 7_500);
    assert!(!to_study.exited_commentary);
    assert!(to_study.preserved_intra_span_offset);
    assert_eq!(to_study.source_anchor, "ch1:p2");
    assert_eq!(to_study.time_ms, 22_500);

    // 3. Modified Source text (ch2:p1) resets strictly to anchor start (27_000 ms), no offset copied.
    let to_modified = study.switch_from(&faithful, 17_000);
    assert!(!to_modified.preserved_intra_span_offset);
    assert_eq!(to_modified.source_anchor, "ch2:p1");
    assert_eq!(to_modified.time_ms, 27_000);

    // 4. Cross-edition ReadingMark resolution always lands at anchor start, never raw offset_ms.
    let book = BookKey::new("lib", "book");
    let faithful_mark = faithful.mark_at(&book, 17_000, 1);
    assert_eq!(study.position_for_mark(&faithful_mark), 27_000);
    let study_commentary_mark = study.mark_at(&book, 13_000, 2);
    assert_eq!(faithful.position_for_mark(&study_commentary_mark), 0);

    // 5. Reject commentary in faithful edition or without matching source anchor.
    let bad_commentary = Timeline::from_passages(
        Edition::Faithful,
        faithful_digest,
        5_000,
        vec![TimelinePassage {
            start_ms: 0,
            end_ms: 5_000,
            keys: vec!["x".into()],
            chapter: "Ch1".into(),
            text: "Note".into(),
            kind: ReadAlongPassageKind::Commentary,
            utf8_start: None,
            utf8_end: None,
            utf16_start: None,
            utf16_end: None,
        }],
    );
    assert!(bad_commentary.is_err());
}

#[test]
fn offline_repair_validates_and_rejects_corrupted_or_conflicting_evidence() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let state_root = tmp.path().join("state");
    let book = BookKey::new("lib-r", "book-r");
    let recording_bytes = b"audio-bytes-never-mutated";
    let recording_path = tmp.path().join("book.m4b");
    fs::write(&recording_path, recording_bytes).expect("write m4b");
    let digest = sha256_bytes(recording_bytes);
    let bundle = faithful_bundle(&digest);

    // Missing evidence -> RepairError::MissingEvidence.
    assert!(matches!(
        repair_and_rebuild_index(&state_root, &book, Edition::Faithful, &recording_path, None, None, 0),
        Err(RepairError::MissingEvidence { .. })
    ));

    // Checksum mismatch.
    let mut bad_checksum = bundle.clone();
    bad_checksum.checksum = "deadbeef".into();
    let ev = RepairEvidence {
        recording_sha256: digest.clone(),
        expected_edition: Edition::Faithful,
        expected_duration_ms: Some(22_000),
        expected_chapters: None,
        tolerance_ms: 0,
    };
    assert!(matches!(
        repair_from_bundle(&bad_checksum, &ev),
        Err(RepairError::ChecksumMismatch { .. })
    ));

    // Recording digest mismatch.
    let wrong_digest_ev = RepairEvidence {
        recording_sha256: "0000".into(),
        ..ev.clone()
    };
    assert!(matches!(
        repair_from_bundle(&bundle, &wrong_digest_ev),
        Err(RepairError::RecordingDigestMismatch { .. })
    ));

    // Edition mismatch.
    let wrong_ed_ev = RepairEvidence {
        expected_edition: Edition::Study,
        ..ev.clone()
    };
    assert!(matches!(
        repair_from_bundle(&bundle, &wrong_ed_ev),
        Err(RepairError::EditionMismatch { .. })
    ));

    // Total duration mismatch.
    let wrong_dur_ev = RepairEvidence {
        expected_duration_ms: Some(25_000),
        tolerance_ms: 100,
        ..ev.clone()
    };
    assert!(matches!(
        repair_from_bundle(&bundle, &wrong_dur_ev),
        Err(RepairError::DurationMismatch { .. })
    ));

    // Chapter count mismatch.
    let wrong_count_ev = RepairEvidence {
        expected_chapters: Some(vec![ChapterExpectation::new("Chapter 1", 22_000)]),
        ..ev.clone()
    };
    assert!(matches!(
        repair_from_bundle(&bundle, &wrong_count_ev),
        Err(RepairError::ChapterCountMismatch { .. })
    ));

    // Chapter duration mismatch (valid frame conversion check).
    let wrong_ch_dur_ev = RepairEvidence {
        expected_chapters: Some(vec![
            ChapterExpectation::from_frames("Chapter 1", 24_000 * 12, 24_000),
            ChapterExpectation::from_frames("Chapter 2", 24_000 * 15, 24_000),
        ]),
        tolerance_ms: 25,
        ..ev.clone()
    };
    assert!(matches!(
        repair_from_bundle(&bundle, &wrong_ch_dur_ev),
        Err(RepairError::ChapterDurationMismatch { .. })
    ));

    // Chapter title conflict.
    let wrong_title_ev = RepairEvidence {
        expected_chapters: Some(vec![
            ChapterExpectation::new("Prologue", 12_000),
            ChapterExpectation::new("Chapter 2", 10_000),
        ]),
        tolerance_ms: 25,
        ..ev.clone()
    };
    assert!(matches!(
        repair_from_bundle(&bundle, &wrong_title_ev),
        Err(RepairError::ConflictingEvidence { .. })
    ));

    // Valid save_evidence + repair_and_rebuild_index with chapter checks.
    save_evidence(&state_root, &book, &bundle).expect("save evidence");
    let expected_chapters = vec![
        ChapterExpectation::new("Chapter 1", 12_000),
        ChapterExpectation::new("Chapter 2", 10_000),
    ];
    let report = repair_and_rebuild_index(
        &state_root,
        &book,
        Edition::Faithful,
        &recording_path,
        Some(22_000),
        Some(&expected_chapters),
        25,
    )
    .expect("repair ok");
    assert!(report.was_rebuilt);
    assert_eq!(report.chapter_count, 2);
    assert_eq!(report.passage_count, 3);
    assert!(report.warnings.is_empty());
    assert_eq!(load_index(&state_root, &book, Edition::Faithful, &digest).expect("load index"), report.timeline);

    // Refuses to overwrite existing evidence with conflicting intervals for same bytes.
    let alt_bundle = ReadAlongBundle::build(
        "faithful",
        &digest,
        vec![passage("alt:p1", "Chapter 1", "Different text.", ReadAlongPassageKind::Source, 22_000)],
    )
    .expect("alt bundle");
    assert!(matches!(
        save_evidence(&state_root, &book, &alt_bundle),
        Err(RepairError::ConflictingEvidence { .. })
    ));

    // Corrupted derived index is safely replaced with warning; valid conflicting index is rejected.
    let idx = index_path(&state_root, &book, Edition::Faithful, &digest);
    fs::write(&idx, "{not valid json").expect("corrupt index");
    let repaired = repair_and_rebuild_index(
        &state_root,
        &book,
        Edition::Faithful,
        &recording_path,
        Some(22_000),
        Some(&expected_chapters),
        25,
    )
    .expect("repair replaces corrupt index");
    assert_eq!(repaired.warnings.len(), 1);

    // Valid derived index with conflicting content triggers ConflictingEvidence.
    let alt_tl = Timeline::from_bundle(&alt_bundle).expect("alt tl");
    save_index(&state_root, &book, &alt_tl).expect("write conflicting valid index");
    assert!(matches!(
        repair_and_rebuild_index(&state_root, &book, Edition::Faithful, &recording_path, None, None, 0),
        Err(RepairError::ConflictingEvidence { .. })
    ));

    // Verify recording file bytes were never mutated and evidence file remains intact.
    assert_eq!(fs::read(&recording_path).expect("read m4b"), recording_bytes);
    assert!(evidence_path(&state_root, &book, Edition::Faithful, &digest).exists());
}

#[test]
fn unicode_utf8_utf16_active_span_and_chapter_jumps() {
    let text = "Café ∫ f(x) dx — 🎧";
    let digest = sha256_bytes(b"unicode-audio");
    let bundle = ReadAlongBundle::build(
        "study",
        &digest,
        vec![
            passage("ch1:eq", "Ch 1: Analysis", text, ReadAlongPassageKind::Source, 4_000),
            passage("ch1:eq", "Ch 1: Analysis", "Explain the integral.", ReadAlongPassageKind::Commentary, 6_000),
            passage("ch2:p1", "Ch 2: Geometry", "Next.", ReadAlongPassageKind::Source, 3_000),
        ],
    )
    .expect("unicode bundle");
    let tl = Timeline::from_bundle(&bundle).expect("timeline");

    let span = tl.seek(2_000);
    assert_eq!(span.chapter, "Ch 1: Analysis");
    assert_eq!(span.block_id, "ch1:eq");
    assert_eq!(span.utf8_start, Some(0));
    assert_eq!(span.utf8_end, Some(text.len()));
    assert_eq!(span.utf16_start, Some(0));
    assert_eq!(span.utf16_end, Some(text.encode_utf16().count()));
    assert_eq!(span.text, text);

    let chapters = tl.chapter_starts();
    assert_eq!(chapters.len(), 2);
    assert_eq!(chapters[0].start_ms, 0);
    assert_eq!(chapters[0].end_ms, 10_000);
    assert_eq!(chapters[0].span_count, 2);
    assert_eq!(chapters[1].start_ms, 10_000);
    assert_eq!(chapters[1].end_ms, 13_000);

    // approximate_time_ms ignores commentary duration when weighting layout fraction.
    assert_eq!(tl.approximate_time_ms(0.0), 0);
    assert_eq!(tl.approximate_time_ms(0.95), 10_000);
}

#[test]
fn binary_search_seek_latency_50k_spans() {
    const N: usize = 50_000;
    const SPAN_MS: u64 = 1_000;
    let mut passages = Vec::with_capacity(N);
    for i in 0..N {
        let start_ms = (i as u64) * SPAN_MS;
        let chapter = format!("Chapter {}", i / 100 + 1);
        passages.push(TimelinePassage {
            start_ms,
            end_ms: start_ms + SPAN_MS,
            keys: vec![format!("b:{i}")],
            chapter,
            text: format!("Span {i}"),
            kind: ReadAlongPassageKind::Source,
            utf8_start: Some(0),
            utf8_end: Some(6),
            utf16_start: Some(0),
            utf16_end: Some(6),
        });
    }
    let tl = Timeline::from_passages(Edition::Faithful, "a".repeat(64), (N as u64) * SPAN_MS, passages)
        .expect("50k timeline");
    assert_eq!(tl.len(), N);

    // Verify exact boundaries first.
    assert_eq!(tl.seek_index(0), 0);
    assert_eq!(tl.seek_index(999), 0);
    assert_eq!(tl.seek_index(1_000), 1);
    assert_eq!(tl.seek_index((N as u64) * SPAN_MS - 1), N - 1);
    assert_eq!(tl.seek_index((N as u64) * SPAN_MS + 5_000), N - 1);

    // Pseudo-random seek sequence across all 50,000 spans.
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
    let total_ms = (N as u64) * SPAN_MS;
    let mut queries = Vec::with_capacity(N);
    for _ in 0..N {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        queries.push(state % total_ms);
    }

    let start = Instant::now();
    let mut checksum = 0usize;
    for &t in &queries {
        let idx = tl.seek_index(t);
        debug_assert_eq!(idx, (t / SPAN_MS) as usize);
        checksum = checksum.wrapping_add(idx);
    }
    let elapsed_index = start.elapsed();

    let start_span = Instant::now();
    let mut span_hits = 0usize;
    for &t in queries.iter().take(5_000) {
        let span = tl.seek(t);
        debug_assert_eq!(span.index, (t / SPAN_MS) as usize);
        span_hits = span_hits.wrapping_add(span.chapter.len());
    }
    let elapsed_span = start_span.elapsed();

    let avg_index_ns = elapsed_index.as_nanos() / (N as u128);
    let avg_span_ns = elapsed_span.as_nanos() / 5_000;
    println!(
        "50k-span seek benchmark: seek_index={} queries in {:?} ({} ns/seek), seek(ActiveSpan)=5000 queries in {:?} ({} ns/seek), guards=({checksum},{span_hits})",
        N, elapsed_index, avg_index_ns, elapsed_span, avg_span_ns
    );
    assert!(avg_index_ns < 50_000, "binary search seek too slow: {avg_index_ns} ns");
}

#[test]
fn durable_paths_stay_compact_under_windows_max_path() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let profile_dir = tmp.path().join("profile");
    let cache_root = tmp.path().join("wav-cache");
    fs::create_dir_all(&cache_root).expect("create cache");
    let state_root = state_dir_for_workspace(&profile_dir, &cache_root);
    let book = BookKey::with_fingerprint("lib-1111", "book-2222", "src-fp-abcd");
    let digest = sha256_bytes(b"mastered-m4b-bytes-faithful-v1");

    let ev = evidence_path(&state_root, &book, Edition::Faithful, &digest);
    let idx = index_path(&state_root, &book, Edition::Faithful, &digest);
    let ev_rel = ev.strip_prefix(&profile_dir).expect("under profile_dir");
    let idx_rel = idx.strip_prefix(&profile_dir).expect("under profile_dir");

    assert!(
        ev_rel.to_string_lossy().len() < 160,
        "evidence suffix too long for Windows MAX_PATH: {}",
        ev_rel.display()
    );
    assert!(
        idx_rel.to_string_lossy().len() < 160,
        "index suffix too long for Windows MAX_PATH: {}",
        idx_rel.display()
    );
}
