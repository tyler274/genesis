#![deny(warnings)]
//! Native Rust desktop Library Browser, Read-Along Viewer, and embedded Live Audiobook Studio.
//!
//! All core state types ([`AppState`], [`LibraryState`], [`ReaderPaneState`],
//! [`StudioController`], [`RevisionQueue`], and virtualized row math) are completely
//! testable headlessly without opening a Wayland or X11 window.

pub mod app;
pub mod library;
pub mod reader_view;
pub mod studio;

pub use app::{AppState, CalibreApp, ShortcutAction, ViewTab, render_app_ui, run_desktop};
pub use library::{
    BOOK_ROW_HEIGHT, BookEntry, LibraryEvent, LibraryLoadStatus, LibraryLoader, LibraryState,
    QueryToken, parse_filter_tokens, visible_row_range,
};
pub use reader_view::{
    ReaderPaneState, format_time_ms, render_reader_pane, sample_faithful_timeline,
    sample_study_timeline,
};
pub use studio::{
    CHUNK_COLUMNS, ChunkEvent, ChunkStatus, EtaEstimator, MOODS, PACES, PlayChunkHook,
    ProgressEvent, ProgressPhase, ReviseDialogState, RevisionQueue, RevisionRequest,
    StudioChunkInput, StudioController, StudioEvent, StudioRunState, StudioState, chunk_preview,
    format_chunk_status, format_delivery, format_duration, format_eta, format_eta_at,
    format_telemetry,
};
