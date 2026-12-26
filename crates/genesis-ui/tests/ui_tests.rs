#![deny(warnings)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use genesis_db::{Library, NewBook};
use genesis_reader::{Edition, ReadAlongPassageKind};
use genesis_ui::{
    AppState, BOOK_ROW_HEIGHT, ChunkStatus, EtaEstimator, LibraryLoadStatus, LibraryLoader,
    LibraryState, ProgressEvent, ProgressPhase, ReaderPaneState, RevisionQueue, RevisionRequest,
    ShortcutAction, StudioChunkInput, StudioController, StudioEvent, StudioRunState, ViewTab,
    format_delivery, format_duration, format_eta_at, format_telemetry, render_app_ui,
    visible_row_range,
};
use egui::{Context, Pos2, RawInput, Rect, Vec2};
use tempfile::TempDir;

#[test]
fn ten_thousand_book_virtualized_browser_and_filtering() {
    let build_start = Instant::now();
    let books = LibraryState::fixture_books(10_000);
    let mut lib = LibraryState::with_books(books);
    let cold_ms = build_start.elapsed().as_secs_f64() * 1000.0;

    assert_eq!(lib.books.len(), 10_000);
    assert_eq!(lib.filtered_indices.len(), 10_000);
    assert_eq!(lib.selected_pos, Some(0));

    // Virtualized row viewport math: only visible rows computed, never all 10,000.
    let top_range = lib.visible_rows(0.0, 600.0, 4.0);
    assert_eq!(top_range.start, 0);
    assert!(top_range.len() <= 24, "unexpected top range len: {:?}", top_range);

    let mid_range = visible_row_range(160_000.0, 600.0, BOOK_ROW_HEIGHT, 4.0, 10_000);
    assert!(mid_range.start >= 4_999 && mid_range.end <= 5_025, "{mid_range:?}");
    assert!(mid_range.len() <= 24);

    let tail_range = lib.visible_rows(500_000.0, 600.0, 4.0);
    assert_eq!(tail_range.end, 10_000);
    assert!(tail_range.start > 9_900);

    // Filter latency checks across 10k books.
    let d_author = lib.set_search_query("author:elena");
    assert!(!lib.filtered_indices.is_empty());
    assert!(lib.filtered_indices.len() < 10_000);
    for &idx in &lib.filtered_indices {
        assert!(lib.books[idx].authors_display.to_ascii_lowercase().contains("elena"));
    }

    let d_multi = lib.set_search_query("tag:sci-fi format:epub meridian");
    assert!(!lib.filtered_indices.is_empty());
    assert!(d_multi < Duration::from_millis(250), "filter took too long: {d_multi:?}");

    let prev_id = lib.selected_book().expect("selected before clear").id;
    let d_clear = lib.set_search_query("");
    assert_eq!(lib.filtered_indices.len(), 10_000);
    // Clearing search preserves the previously selected book.
    assert_eq!(lib.selected_book().expect("selected after clear").id, prev_id);

    // Keyboard navigation from top row.
    lib.select_pos(0);
    lib.select_next();
    assert_eq!(lib.selected_pos, Some(1));
    lib.select_page_down(50);
    assert_eq!(lib.selected_pos, Some(51));
    lib.select_page_up(20);
    assert_eq!(lib.selected_pos, Some(31));
    lib.select_prev();
    assert_eq!(lib.selected_pos, Some(30));

    println!(
        "10k-book timings: cold_state={cold_ms:.2}ms filter_author={:.2}ms filter_multi={:.2}ms clear={:.2}ms",
        d_author.as_secs_f64() * 1000.0,
        d_multi.as_secs_f64() * 1000.0,
        d_clear.as_secs_f64() * 1000.0,
    );
}

#[test]
fn non_blocking_library_loader_opens_seaorm_library() {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path().to_path_buf();

    // Seed a real Calibre SeaORM library.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio rt");
    rt.block_on(async {
        let lib = Library::create(&root).await.expect("create library");
        for i in 1..=5 {
            let mut book = NewBook::new(format!("Async Test Book {i}"));
            book.authors = vec![format!("Author {i}")];
            book.tags = vec!["rust".to_string()];
            lib.add_book(book).await.expect("add book");
        }
    });

    let loader = LibraryLoader::spawn();
    let call_started = Instant::now();
    loader.open_async(&root);
    // Submitting open_async must return immediately without blocking on SQLite.
    assert!(call_started.elapsed() < Duration::from_millis(25));

    let mut state = LibraryState::default();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        for evt in loader.drain_events() {
            state.apply_event(evt);
        }
        if matches!(state.load_status, LibraryLoadStatus::Loaded { .. }) {
            break;
        }
        assert!(Instant::now() < deadline, "timed out waiting for SeaORM loader: {:?}", state.load_status);
        std::thread::sleep(Duration::from_millis(10));
    }

    assert_eq!(state.books.len(), 5);
    assert!(state.books.iter().any(|b| b.title == "Async Test Book 3"));
}

#[test]
fn live_eta_and_telemetry_formatting() {
    assert_eq!(format_duration(0.0), "0s");
    assert_eq!(format_duration(42.4), "42s");
    assert_eq!(format_duration(125.0), "2m 05s");
    assert_eq!(format_duration(3720.0), "1h 02m");
    assert_eq!(format_duration(f64::NAN), "—");

    assert_eq!(format_eta_at(None, Some(1_700_000_000)), "calculating…");
    let eta_str = format_eta_at(Some(90.0), Some(1_700_000_000));
    assert!(eta_str.starts_with("1m 30s (finish ~"), "unexpected eta: {eta_str}");

    let mut est = EtaEstimator::default();
    let (rate1, eta1) = est.update(2, 10, 1.0);
    assert!(rate1 > 0.0);
    assert!((eta1.unwrap() - 4.0).abs() < 1e-6);

    let (rate2, eta2) = est.update(4, 10, 2.0);
    assert!(rate2 > 0.0);
    assert!(eta2.unwrap() > 0.0);

    let snap = ProgressEvent {
        phase: ProgressPhase::Synthesis,
        completed: 4,
        total: 10,
        elapsed_s: 2.0,
        eta_s: eta2,
        rate_cps: rate2,
        message: "ok".to_string(),
        chunk: None,
    };
    let line = format_telemetry(&snap, Some(1_700_000_000));
    assert!(line.contains("Synthesis"));
    assert!(line.contains("4 / 10 (40%)"));
    assert!(line.contains("ch/s"));
    assert!(line.contains("Elapsed 2s"));
    assert!(line.contains("ETA "));
    assert!(line.contains("finish ~"));

    assert_eq!(format_delivery("suspicion", 2, "slow", 400), "suspicion (2) · slow · 400ms");
    assert_eq!(format_delivery("neutral", 0, "normal", 0), "neutral");
}

#[test]
fn revision_queue_coalesces_by_chunk_id() {
    let q = RevisionQueue::new();
    q.submit(RevisionRequest {
        chunk_id: "ch0-0".to_string(),
        speaker: Some("elena".to_string()),
        mood: Some("fear".to_string()),
        intensity: Some(1),
        pace: None,
        pause: None,
        text_override: None,
        reroll: false,
    });
    q.submit(RevisionRequest {
        chunk_id: "ch0-1".to_string(),
        speaker: Some("marcus".to_string()),
        mood: Some("relief".to_string()),
        intensity: Some(2),
        pace: Some("slow".to_string()),
        pause: Some(500),
        text_override: None,
        reroll: true,
    });
    // Replacing ch0-0 keeps the queue length at 2 with the newer settings.
    q.submit(RevisionRequest {
        chunk_id: "ch0-0".to_string(),
        speaker: Some("elena".to_string()),
        mood: Some("anger".to_string()),
        intensity: Some(2),
        pace: Some("fast".to_string()),
        pause: Some(150),
        text_override: Some("Updated line.".to_string()),
        reroll: true,
    });
    assert_eq!(q.len(), 2);
    let drained = q.drain();
    assert_eq!(drained[0].chunk_id, "ch0-1");
    assert_eq!(drained[1].chunk_id, "ch0-0");
    assert_eq!(drained[1].mood.as_deref(), Some("anger"));
    assert_eq!(drained[1].text_override.as_deref(), Some("Updated line."));
    assert!(q.is_empty());
}

#[test]
fn studio_controller_in_process_fixture_render_and_mid_run_revision() {
    let mut app = AppState::headless();
    let played = Arc::new(AtomicUsize::new(0));
    let played_cb = played.clone();
    app.studio_controller.set_play_hook(Arc::new(move |_id, buf| {
        assert!(!buf.samples.is_empty());
        assert!(buf.sample_rate > 0);
        played_cb.fetch_add(1, Ordering::SeqCst);
    }));

    let scripts = StudioChunkInput::sample_script("The Silent Observatory");
    let engine = StudioController::fixture_engine();
    // Slight delay between chunks so we reliably observe live progress and inject a mid-run revision.
    app.studio_controller
        .start_with_engine(scripts, engine, Duration::from_millis(60));

    let mut saw_running = false;
    let mut submitted_revision = false;
    let mut saw_revising_status = false;
    let mut saw_revised_verified = false;
    let mut saw_eta = false;

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        for evt in app.studio_controller.drain_events() {
            match &evt {
                StudioEvent::StateChanged(StudioRunState::Running) => saw_running = true,
                StudioEvent::ChunkRevising { chunk_id } if chunk_id == "ch0-0" => {
                    saw_revising_status = true;
                }
                StudioEvent::ChunkUpdated(c) if c.id == "ch0-0" && c.status == ChunkStatus::Revising => {
                    saw_revising_status = true;
                }
                StudioEvent::Progress(p) => {
                    if p.eta_s.is_some() {
                        saw_eta = true;
                    }
                    if p.phase == ProgressPhase::Revision
                        && let Some(c) = &p.chunk
                        && c.id == "ch0-0"
                        && c.status == ChunkStatus::Verified
                        && c.revision_count >= 1
                        && c.mood == "anger"
                    {
                        saw_revised_verified = true;
                    }
                }
                _ => {}
            }
            app.studio.apply_event(evt);
        }

        // As soon as ch0-0 completes while render is still running, submit a mid-run revision via dialog state.
        if !submitted_revision
            && let Some(c0) = app.studio.chunk("ch0-0").cloned()
        {
            app.studio.revise_dialog.open_for(&c0);
            app.studio.revise_dialog.speaker = "elena".to_string();
            app.studio.revise_dialog.mood = "anger".to_string();
            app.studio.revise_dialog.intensity = 2;
            app.studio.revise_dialog.pace = "fast".to_string();
            app.studio.revise_dialog.pause_ms = 500;
            app.studio.revise_dialog.text_override = "Revised observatory line.".to_string();
            app.studio.revise_dialog.reroll = true;
            let req = app.studio.revise_dialog.take_request().expect("revision request");
            app.studio.mark_revising(&req.chunk_id);
            assert_eq!(app.studio.chunk("ch0-0").unwrap().status, ChunkStatus::Revising);
            app.studio_controller.submit_revision(req);
            submitted_revision = true;
        }

        if app.studio.run_state == StudioRunState::Completed {
            break;
        }
        assert!(Instant::now() < deadline, "studio render timed out: {:?}", app.studio.run_state);
        std::thread::sleep(Duration::from_millis(10));
    }

    assert!(saw_running, "expected Running state event");
    assert!(submitted_revision, "expected mid-run revision submission");
    assert!(saw_revising_status, "expected Revising… transition");
    assert!(saw_revised_verified, "expected revised chunk verified event");
    assert!(saw_eta, "expected live ETA calculation during render");
    assert_eq!(app.studio.chunks.len(), 4, "chunk rows must update in place by id");

    let c0 = app.studio.chunk("ch0-0").expect("ch0-0 present");
    assert_eq!(c0.speaker, "elena");
    assert_eq!(c0.mood, "anger");
    assert_eq!(c0.intensity, 2);
    assert_eq!(c0.pace, "fast");
    assert_eq!(c0.pause_ms, 500);
    assert_eq!(c0.text, "Revised observatory line.");
    assert_eq!(c0.status, ChunkStatus::Verified);
    assert!(c0.sample_count > 0);
    assert_eq!(c0.revision_count, 1);

    // Play-chunk hook returns synthesized PCM audio buffer directly in memory.
    let buf = app.studio_controller.play_chunk("ch0-0").expect("audio cached");
    assert_eq!(buf.samples.len(), c0.sample_count);
    assert_eq!(played.load(Ordering::SeqCst), 1);
}

#[test]
fn reader_pane_cross_edition_anchor_toggle_and_seek() {
    let mut reader = ReaderPaneState::default();
    assert_eq!(reader.edition, Edition::Faithful);
    assert_eq!(reader.chapters().len(), 2);

    // Seek inside faithful block ch1-b1 (4_000..9_000 ms).
    let span = reader.seek_to(5_200).expect("active span").clone();
    assert_eq!(span.block_id, "ch1-b1");
    let seek_us = reader.last_seek_us;

    // Toggle to Study: must preserve ch1-b1 source anchor + relative offset (1_200 ms into ch1-b1 = 11_200 ms),
    // NOT copy the raw timestamp 5_200 ms (which falls inside Study commentary!).
    let sw = reader.toggle_edition().expect("switch to study");
    assert_eq!(reader.edition, Edition::Study);
    assert_eq!(sw.source_anchor, "ch1-b1");
    assert_eq!(sw.time_ms, 11_200);
    assert_eq!(reader.active_span.as_ref().unwrap().block_id, "ch1-b1");

    // Seek into Study commentary (4_500..10_000 ms anchored to ch1-b0), then toggle back to Faithful.
    let note = reader.seek_to(6_000).expect("commentary span").clone();
    assert_eq!(note.kind, ReadAlongPassageKind::Commentary);
    let back = reader.toggle_edition().expect("switch back to faithful");
    assert!(back.exited_commentary);
    assert_eq!(back.source_anchor, "ch1-b0");
    assert_eq!(back.time_ms, 0);

    // Chapter jump to Chapter 2.
    let ch2 = reader.jump_to_chapter(1).expect("chapter 2 span").clone();
    assert_eq!(ch2.chapter, "Chapter 2");
    assert_eq!(ch2.block_id, "ch2-b0");

    println!("reader_seek_us={seek_us} switch_to_study_ms={}", sw.time_ms);
}

#[test]
fn headless_egui_render_passes_all_views_and_revise_dialog() {
    let ctx = Context::default();
    let mut state = AppState::headless();
    state.library = LibraryState::with_books(LibraryState::fixture_books(10_000));

    let make_input = || RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
        ..Default::default()
    };

    // Pass 1: Library view with 10,000 books (virtualized ScrollArea::show_rows).
    state.active_tab = ViewTab::Library;
    let out1 = ctx.run_ui(make_input(), |ui| render_app_ui(ui, &mut state));
    assert!(!out1.shapes.is_empty());

    // Keyboard shortcut dispatch switches to Reader.
    state.handle_shortcut(ShortcutAction::OpenReadAlong);
    assert_eq!(state.active_tab, ViewTab::Reader);

    // Pass 2: Read-Along Viewer view (both editions).
    let out2 = ctx.run_ui(make_input(), |ui| render_app_ui(ui, &mut state));
    assert!(!out2.shapes.is_empty());
    state.reader.toggle_edition();
    let out2b = ctx.run_ui(make_input(), |ui| render_app_ui(ui, &mut state));
    assert!(!out2b.shapes.is_empty());

    // Pass 3: Studio view with populated Completed Chunks table and open Revise chunk… dialog.
    state.active_tab = ViewTab::Studio;
    let sample = StudioChunkInput::sample_script("Demo");
    let chunk = genesis_ui::ChunkEvent::from_input(&sample[0], ChunkStatus::Verified);
    state.studio.upsert_chunk(chunk.clone());
    state.studio.latest_progress = Some(ProgressEvent {
        phase: ProgressPhase::Synthesis,
        completed: 1,
        total: 4,
        elapsed_s: 1.5,
        eta_s: Some(4.5),
        rate_cps: 0.67,
        message: "Synthesized chunk 1/4".to_string(),
        chunk: Some(chunk.clone()),
    });
    state.studio.revise_dialog.open_for(&chunk);
    let out3 = ctx.run_ui(make_input(), |ui| render_app_ui(ui, &mut state));
    assert!(!out3.shapes.is_empty());
}
