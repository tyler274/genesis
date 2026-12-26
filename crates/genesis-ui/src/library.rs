//! Non-blocking library state, background SeaORM loader, and virtualized row viewport math.

use std::ops::Range;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use genesis_db::{BookRecord, Library};
use serde::{Deserialize, Serialize};

/// Default fixed row height (points, excluding item spacing) for virtualized book rows.
pub const BOOK_ROW_HEIGHT: f32 = 28.0;

/// Compact, UI-ready book record with precomputed lowercase search key for instant filtering.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BookEntry {
    pub id: i64,
    pub title: String,
    pub authors: Vec<String>,
    pub authors_display: String,
    pub tags: Vec<String>,
    pub tags_display: String,
    pub series: Option<String>,
    pub series_index: f64,
    pub publisher: Option<String>,
    pub comments: Option<String>,
    pub formats: Vec<String>,
    pub formats_display: String,
    pub format_paths: Vec<(String, PathBuf)>,
    pub path: String,
    pub pubdate: Option<String>,
    pub last_modified: String,
    pub has_cover: bool,
    #[serde(skip)]
    search_blob: String,
}

impl BookEntry {
    /// Build a [`BookEntry`] from a SeaORM-hydrated [`BookRecord`].
    pub fn from_record(rec: BookRecord) -> Self {
        let authors_display = if rec.authors.is_empty() {
            "Unknown".to_string()
        } else {
            rec.authors.join(", ")
        };
        let tags_display = rec.tags.join(", ");
        let formats: Vec<String> = rec.formats.iter().map(|f| f.format.clone()).collect();
        let formats_display = formats.join(", ");
        let format_paths: Vec<(String, PathBuf)> = rec
            .formats
            .into_iter()
            .map(|f| (f.format, f.path))
            .collect();
        let mut entry = Self {
            id: rec.id,
            title: rec.title,
            authors: rec.authors,
            authors_display,
            tags: rec.tags,
            tags_display,
            series: rec.series,
            series_index: rec.series_index,
            publisher: rec.publisher,
            comments: rec.comments,
            formats,
            formats_display,
            format_paths,
            path: rec.path,
            pubdate: rec.pubdate,
            last_modified: rec.last_modified,
            has_cover: rec.has_cover,
            search_blob: String::new(),
        };
        entry.rebuild_search_blob();
        entry
    }

    /// Construct a lightweight synthetic book entry for tests and benchmarks.
    #[allow(clippy::too_many_arguments)]
    pub fn synthetic(
        id: i64,
        title: impl Into<String>,
        authors: Vec<String>,
        tags: Vec<String>,
        series: Option<String>,
        series_index: f64,
        publisher: Option<String>,
        formats: Vec<String>,
    ) -> Self {
        let authors_display = if authors.is_empty() {
            "Unknown".to_string()
        } else {
            authors.join(", ")
        };
        let tags_display = tags.join(", ");
        let formats_display = formats.join(", ");
        let title = title.into();
        let mut entry = Self {
            id,
            path: format!("fixture/book_{id}"),
            title,
            authors,
            authors_display,
            tags,
            tags_display,
            series,
            series_index,
            publisher,
            comments: Some(format!("Fixture description for book #{id}.")),
            formats,
            formats_display,
            format_paths: Vec::new(),
            pubdate: Some("2025-01-01".to_string()),
            last_modified: "2025-01-01 00:00:00".to_string(),
            has_cover: id % 3 == 0,
            search_blob: String::new(),
        };
        entry.rebuild_search_blob();
        entry
    }

    fn rebuild_search_blob(&mut self) {
        let mut blob = String::with_capacity(
            self.title.len() + self.authors_display.len() + self.tags_display.len() + 32,
        );
        blob.push_str(&self.title.to_ascii_lowercase());
        blob.push('\n');
        blob.push_str(&self.authors_display.to_ascii_lowercase());
        blob.push('\n');
        blob.push_str(&self.tags_display.to_ascii_lowercase());
        blob.push('\n');
        if let Some(series) = &self.series {
            blob.push_str(&series.to_ascii_lowercase());
            blob.push('\n');
        }
        if let Some(publisher) = &self.publisher {
            blob.push_str(&publisher.to_ascii_lowercase());
            blob.push('\n');
        }
        blob.push_str(&self.formats_display.to_ascii_lowercase());
        blob.push('\n');
        blob.push_str(&self.id.to_string());
        self.search_blob = blob;
    }

    /// Return true when every whitespace-delimited token matches this book.
    /// Supports lightweight field prefixes: `author:`, `tag:`, `series:`, `format:`, `pub:`.
    pub fn matches_tokens(&self, tokens: &[QueryToken]) -> bool {
        tokens.iter().all(|tok| match tok {
            QueryToken::Any(needle) => self.search_blob.contains(needle),
            QueryToken::Author(needle) => {
                self.authors_display.to_ascii_lowercase().contains(needle)
            }
            QueryToken::Tag(needle) => self.tags_display.to_ascii_lowercase().contains(needle),
            QueryToken::Series(needle) => self
                .series
                .as_deref()
                .is_some_and(|s| s.to_ascii_lowercase().contains(needle)),
            QueryToken::Format(needle) => {
                self.formats_display.to_ascii_lowercase().contains(needle)
            }
            QueryToken::Publisher(needle) => self
                .publisher
                .as_deref()
                .is_some_and(|p| p.to_ascii_lowercase().contains(needle)),
            QueryToken::Title(needle) => self.title.to_ascii_lowercase().contains(needle),
        })
    }
}

/// Parsed lowercase token from the instant search bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryToken {
    Any(String),
    Title(String),
    Author(String),
    Tag(String),
    Series(String),
    Format(String),
    Publisher(String),
}

/// Parse a user search query into lowercase tokens for zero-allocation-per-row filtering.
pub fn parse_filter_tokens(query: &str) -> Vec<QueryToken> {
    let mut tokens = Vec::new();
    for raw in query.split_whitespace() {
        let lower = raw.to_ascii_lowercase();
        if let Some((key, value)) = lower.split_once(':')
            && !value.is_empty()
        {
            match key {
                "title" | "t" => tokens.push(QueryToken::Title(value.to_string())),
                "author" | "authors" | "a" => tokens.push(QueryToken::Author(value.to_string())),
                "tag" | "tags" => tokens.push(QueryToken::Tag(value.to_string())),
                "series" | "s" => tokens.push(QueryToken::Series(value.to_string())),
                "format" | "fmt" | "f" => tokens.push(QueryToken::Format(value.to_string())),
                "pub" | "publisher" => tokens.push(QueryToken::Publisher(value.to_string())),
                _ => tokens.push(QueryToken::Any(lower)),
            }
            continue;
        }
        tokens.push(QueryToken::Any(lower));
    }
    tokens
}

/// Compute the visible row range for a virtualized fixed-height scroll area, matching
/// `egui::ScrollArea::show_rows` math.
pub fn visible_row_range(
    scroll_offset_y: f32,
    viewport_height: f32,
    row_height_sans_spacing: f32,
    item_spacing_y: f32,
    total_rows: usize,
) -> Range<usize> {
    if total_rows == 0 {
        return 0..0;
    }
    let row_h = (row_height_sans_spacing + item_spacing_y).max(1.0);
    let offset = scroll_offset_y.max(0.0);
    let view_h = viewport_height.max(0.0);
    let min_row = (offset / row_h).floor() as usize;
    let mut max_row = ((offset + view_h) / row_h).ceil() as usize + 1;
    if max_row > total_rows {
        let span = max_row.saturating_sub(min_row);
        max_row = total_rows;
        let clamped_min = total_rows.saturating_sub(span);
        return clamped_min.min(min_row)..max_row;
    }
    min_row.min(max_row)..max_row
}

/// Current status of the background library loader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LibraryLoadStatus {
    Idle,
    Loading(PathBuf),
    Loaded {
        root: PathBuf,
        count: usize,
        elapsed: Duration,
    },
    Error(String),
}

/// Events emitted by the background `tokio` SeaORM library loader thread.
#[derive(Debug)]
pub enum LibraryEvent {
    Loading(PathBuf),
    Loaded {
        root: PathBuf,
        books: Vec<BookEntry>,
        elapsed: Duration,
    },
    Error {
        root: PathBuf,
        message: String,
    },
}

enum LoaderCommand {
    Open(PathBuf),
    Refresh,
    Shutdown,
}

/// Background worker owning a dedicated `tokio` runtime so the UI thread never blocks on SeaORM.
pub struct LibraryLoader {
    cmd_tx: Sender<LoaderCommand>,
    event_rx: Receiver<LibraryEvent>,
    worker: Option<thread::JoinHandle<()>>,
}

impl LibraryLoader {
    /// Spawn the background `tokio` runtime worker thread.
    pub fn spawn() -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<LoaderCommand>();
        let (event_tx, event_rx) = mpsc::channel::<LibraryEvent>();

        let worker = thread::Builder::new()
            .name("genesis-ui-db-loader".to_string())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(err) => {
                        let _ = event_tx.send(LibraryEvent::Error {
                            root: PathBuf::new(),
                            message: format!("failed to create tokio runtime: {err}"),
                        });
                        return;
                    }
                };

                let mut current_root: Option<PathBuf> = None;
                while let Ok(cmd) = cmd_rx.recv() {
                    let target = match cmd {
                        LoaderCommand::Open(path) => {
                            current_root = Some(path.clone());
                            path
                        }
                        LoaderCommand::Refresh => match &current_root {
                            Some(path) => path.clone(),
                            None => continue,
                        },
                        LoaderCommand::Shutdown => break,
                    };

                    let _ = event_tx.send(LibraryEvent::Loading(target.clone()));
                    let started = Instant::now();
                    let result = rt.block_on(async {
                        let lib = Library::open(&target).await?;
                        let records = lib.list_books().await?;
                        Ok::<Vec<BookEntry>, genesis_db::Error>(
                            records.into_iter().map(BookEntry::from_record).collect(),
                        )
                    });
                    match result {
                        Ok(books) => {
                            let _ = event_tx.send(LibraryEvent::Loaded {
                                root: target,
                                books,
                                elapsed: started.elapsed(),
                            });
                        }
                        Err(err) => {
                            let _ = event_tx.send(LibraryEvent::Error {
                                root: target,
                                message: err.to_string(),
                            });
                        }
                    }
                }
            })
            .expect("spawn genesis-ui-db-loader thread");

        Self {
            cmd_tx,
            event_rx,
            worker: Some(worker),
        }
    }

    /// Request opening a Calibre library directory asynchronously.
    pub fn open_async(&self, root: impl Into<PathBuf>) {
        let _ = self.cmd_tx.send(LoaderCommand::Open(root.into()));
    }

    /// Reload the most recently opened library directory asynchronously.
    pub fn refresh_async(&self) {
        let _ = self.cmd_tx.send(LoaderCommand::Refresh);
    }

    /// Non-blocking drain of pending loader events.
    pub fn drain_events(&self) -> Vec<LibraryEvent> {
        let mut out = Vec::new();
        while let Ok(evt) = self.event_rx.try_recv() {
            out.push(evt);
        }
        out
    }
}

impl Default for LibraryLoader {
    fn default() -> Self {
        Self::spawn()
    }
}

impl Drop for LibraryLoader {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(LoaderCommand::Shutdown);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

/// Headless Library Browser state supporting 10,000+ books with instant filtering.
#[derive(Debug, Clone)]
pub struct LibraryState {
    pub root: Option<PathBuf>,
    pub load_status: LibraryLoadStatus,
    pub books: Vec<BookEntry>,
    pub search_query: String,
    pub filtered_indices: Vec<usize>,
    pub selected_pos: Option<usize>,
    pub last_filter_duration: Duration,
    pub scroll_to_selection: bool,
    pub row_height: f32,
}

impl Default for LibraryState {
    fn default() -> Self {
        Self {
            root: None,
            load_status: LibraryLoadStatus::Idle,
            books: Vec::new(),
            search_query: String::new(),
            filtered_indices: Vec::new(),
            selected_pos: None,
            last_filter_duration: Duration::ZERO,
            scroll_to_selection: false,
            row_height: BOOK_ROW_HEIGHT,
        }
    }
}

impl LibraryState {
    /// Construct a library state preloaded with `books` and apply the empty filter.
    pub fn with_books(books: Vec<BookEntry>) -> Self {
        let mut state = Self::default();
        state.set_books(books);
        state
    }

    /// Generate a deterministic fixture dataset of `count` books (e.g. 10,000).
    pub fn fixture_books(count: usize) -> Vec<BookEntry> {
        const ADJECTIVES: &[&str] = &[
            "Silent", "Broken", "Glass", "Amber", "Winter", "Iron", "Velvet", "Crimson",
            "Forgotten", "Hollow", "Astral", "Golden", "Sunken", "Quiet", "Wandering", "Copper",
        ];
        const NOUNS: &[&str] = &[
            "Harbor", "Clockwork", "Archive", "Meridian", "Cathedral", "Lantern", "Orchard",
            "Labyrinth", "Chronicle", "Compass", "Observatory", "Voyage", "Signal", "Citadel",
            "Garden", "Theorem",
        ];
        const FIRST_NAMES: &[&str] = &[
            "Elena", "Marcus", "Sora", "Hana", "David", "Clara", "Kenji", "Nadia", "Arthur",
            "Lin", "Mateo", "Freya",
        ];
        const LAST_NAMES: &[&str] = &[
            "Vance", "Okafor", "Sato", "Bauer", "Mercer", "Lindqvist", "Chen", "Kowalski",
            "Rios", "Moreau", "Takahashi", "Patel",
        ];
        const TAGS: &[&str] = &[
            "sci-fi", "fantasy", "history", "mystery", "systems", "math", "classic", "poetry",
            "essay", "thriller", "audiobook", "read-along",
        ];
        const PUBLISHERS: &[&str] = &[
            "Northwind Press", "Harbor Editions", "Meridian Books", "Copper Leaf", "Solstice",
        ];
        const FORMATS: &[&str] = &["EPUB", "PDF", "AZW3", "MOBI", "M4B"];

        let mut books = Vec::with_capacity(count);
        for i in 0..count {
            let id = (i + 1) as i64;
            let adj = ADJECTIVES[i % ADJECTIVES.len()];
            let noun = NOUNS[(i / ADJECTIVES.len()) % NOUNS.len()];
            let vol = (i / (ADJECTIVES.len() * NOUNS.len())) + 1;
            let title = format!("The {adj} {noun} Vol. {vol} #{id}");
            let author = format!(
                "{} {}",
                FIRST_NAMES[i % FIRST_NAMES.len()],
                LAST_NAMES[(i * 7 + 3) % LAST_NAMES.len()]
            );
            let tags = vec![
                TAGS[i % TAGS.len()].to_string(),
                TAGS[(i * 5 + 1) % TAGS.len()].to_string(),
            ];
            let series = if i % 4 == 0 {
                Some(format!("{noun} Cycle"))
            } else {
                None
            };
            let publisher = Some(PUBLISHERS[i % PUBLISHERS.len()].to_string());
            let mut formats = vec![FORMATS[i % FORMATS.len()].to_string()];
            if i % 2 == 0 && formats[0] != "EPUB" {
                formats.insert(0, "EPUB".to_string());
            }
            books.push(BookEntry::synthetic(
                id,
                title,
                vec![author],
                tags,
                series,
                ((i % 9) + 1) as f64,
                publisher,
                formats,
            ));
        }
        books
    }

    /// Replace the loaded books list and re-run the active filter.
    pub fn set_books(&mut self, books: Vec<BookEntry>) {
        let previous_id = self.selected_book().map(|b| b.id);
        self.books = books;
        self.apply_filter();
        if let Some(prev_id) = previous_id
            && let Some(pos) = self
                .filtered_indices
                .iter()
                .position(|&idx| self.books[idx].id == prev_id)
        {
            self.selected_pos = Some(pos);
        }
    }

    /// Apply a [`LibraryEvent`] emitted by [`LibraryLoader`].
    pub fn apply_event(&mut self, event: LibraryEvent) {
        match event {
            LibraryEvent::Loading(root) => {
                self.root = Some(root.clone());
                self.load_status = LibraryLoadStatus::Loading(root);
            }
            LibraryEvent::Loaded {
                root,
                books,
                elapsed,
            } => {
                let count = books.len();
                self.root = Some(root.clone());
                self.load_status = LibraryLoadStatus::Loaded {
                    root,
                    count,
                    elapsed,
                };
                self.set_books(books);
            }
            LibraryEvent::Error { root, message } => {
                self.root = Some(root);
                self.load_status = LibraryLoadStatus::Error(message);
            }
        }
    }

    /// Update the search query and immediately recompute `filtered_indices`.
    /// Returns the elapsed filtering duration.
    pub fn set_search_query(&mut self, query: impl Into<String>) -> Duration {
        self.search_query = query.into();
        self.apply_filter()
    }

    /// Recompute `filtered_indices` against `self.search_query` and record filter latency.
    pub fn apply_filter(&mut self) -> Duration {
        let started = Instant::now();
        let previous_id = self.selected_book().map(|b| b.id);
        let tokens = parse_filter_tokens(&self.search_query);
        self.filtered_indices.clear();
        if tokens.is_empty() {
            self.filtered_indices.extend(0..self.books.len());
        } else {
            for (idx, book) in self.books.iter().enumerate() {
                if book.matches_tokens(&tokens) {
                    self.filtered_indices.push(idx);
                }
            }
        }
        self.selected_pos = if self.filtered_indices.is_empty() {
            None
        } else if let Some(prev_id) = previous_id {
            self.filtered_indices
                .iter()
                .position(|&idx| self.books[idx].id == prev_id)
                .or(Some(0))
        } else {
            Some(0)
        };
        let elapsed = started.elapsed();
        self.last_filter_duration = elapsed;
        elapsed
    }

    /// Return the currently selected book, if any.
    pub fn selected_book(&self) -> Option<&BookEntry> {
        let pos = self.selected_pos?;
        let idx = *self.filtered_indices.get(pos)?;
        self.books.get(idx)
    }

    /// Select the row at position `pos` within `filtered_indices`.
    pub fn select_pos(&mut self, pos: usize) {
        if pos < self.filtered_indices.len() {
            self.selected_pos = Some(pos);
            self.scroll_to_selection = true;
        }
    }

    /// Move selection to the next visible book.
    pub fn select_next(&mut self) {
        if self.filtered_indices.is_empty() {
            self.selected_pos = None;
            return;
        }
        let next = self
            .selected_pos
            .map(|p| (p + 1).min(self.filtered_indices.len() - 1))
            .unwrap_or(0);
        self.selected_pos = Some(next);
        self.scroll_to_selection = true;
    }

    /// Move selection to the previous visible book.
    pub fn select_prev(&mut self) {
        if self.filtered_indices.is_empty() {
            self.selected_pos = None;
            return;
        }
        let prev = self
            .selected_pos
            .map(|p| p.saturating_sub(1))
            .unwrap_or(0);
        self.selected_pos = Some(prev);
        self.scroll_to_selection = true;
    }

    /// Move selection down by `page` rows.
    pub fn select_page_down(&mut self, page: usize) {
        if self.filtered_indices.is_empty() {
            return;
        }
        let target = self
            .selected_pos
            .unwrap_or(0)
            .saturating_add(page)
            .min(self.filtered_indices.len() - 1);
        self.selected_pos = Some(target);
        self.scroll_to_selection = true;
    }

    /// Move selection up by `page` rows.
    pub fn select_page_up(&mut self, page: usize) {
        if self.filtered_indices.is_empty() {
            return;
        }
        let target = self.selected_pos.unwrap_or(0).saturating_sub(page);
        self.selected_pos = Some(target);
        self.scroll_to_selection = true;
    }

    /// Compute the visible row range for a virtualized viewport.
    pub fn visible_rows(
        &self,
        scroll_offset_y: f32,
        viewport_height: f32,
        item_spacing_y: f32,
    ) -> Range<usize> {
        visible_row_range(
            scroll_offset_y,
            viewport_height,
            self.row_height,
            item_spacing_y,
            self.filtered_indices.len(),
        )
    }
}
