//! Bidirectional monotonic timestamp-wins sync engine between home media servers,
//! `calibre-db` books, and `calibre-reader::AnchorStore` with Whispersync bridging.

use std::collections::HashMap;

use calibre_db::{BookRecord, Library, library_uuid};
use calibre_reader::{AnchorStore, BookKey, Edition, MARK_SCHEMA_VERSION, ReadingMark, Timeline};

use super::{
    MediaServerConnector, MediaServerError, MediaSyncReport, ProgressPushRequest, RemoteMediaItem,
    RemoteMediaKind, SyncDirection,
};

/// Normalize an ISBN string for exact matching (lowercase ASCII alphanumeric only).
fn normalize_isbn(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Normalize title/author text for fallback matching.
fn normalize_text(raw: &str) -> String {
    raw.chars()
        .map(|c| if c.is_alphanumeric() { c.to_ascii_lowercase() } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Match a [`RemoteMediaItem`] against local Calibre [`BookRecord`] entries.
///
/// Strategy:
/// 1. Exact normalized ISBN match (highest confidence).
/// 2. Fallback: normalized title + overlapping normalized author (or title-only
///    when either side omits authors).
pub fn match_book<'a>(item: &RemoteMediaItem, books: &'a [BookRecord]) -> Option<&'a BookRecord> {
    if let Some(ref remote_isbn) = item.isbn {
        let needle = normalize_isbn(remote_isbn);
        if !needle.is_empty()
            && let Some(found) = books.iter().find(|b| {
                b.identifiers
                    .iter()
                    .filter(|(k, _)| k.eq_ignore_ascii_case("isbn"))
                    .any(|(_, v)| normalize_isbn(v) == needle)
            })
        {
            return Some(found);
        }
    }

    let target_title = normalize_text(&item.title);
    if target_title.is_empty() {
        return None;
    }
    let target_authors: Vec<String> = item
        .authors
        .iter()
        .map(|a| normalize_text(a))
        .filter(|a| !a.is_empty())
        .collect();

    books.iter().find(|b| {
        if normalize_text(&b.title) != target_title {
            return false;
        }
        if target_authors.is_empty() || b.authors.is_empty() {
            return true;
        }
        b.authors.iter().any(|local_author| {
            let norm = normalize_text(local_author);
            !norm.is_empty() && target_authors.iter().any(|ta| ta == &norm)
        })
    })
}

/// Bidirectional progress sync engine using monotonic timestamp-wins semantics.
#[derive(Debug, Clone, Copy)]
pub struct MediaSyncEngine {
    pub sync_direction: SyncDirection,
}

impl Default for MediaSyncEngine {
    fn default() -> Self {
        Self::new(SyncDirection::TwoWay)
    }
}

impl MediaSyncEngine {
    pub fn new(sync_direction: SyncDirection) -> Self {
        Self { sync_direction }
    }

    /// Sync all libraries advertised by `connector`.
    pub async fn sync_all_libraries(
        &self,
        connector: &dyn MediaServerConnector,
        lib: &Library,
        anchor_store: &mut AnchorStore,
        now_ms: i64,
    ) -> Result<MediaSyncReport, MediaServerError> {
        let empty = HashMap::new();
        self.sync_all_libraries_with_timelines(connector, lib, anchor_store, &empty, now_ms)
            .await
    }

    /// Sync all libraries advertised by `connector`, using optional per-book
    /// [`Timeline`] maps to bridge audiobook timestamps and EPUB chapter anchors.
    pub async fn sync_all_libraries_with_timelines(
        &self,
        connector: &dyn MediaServerConnector,
        lib: &Library,
        anchor_store: &mut AnchorStore,
        timelines: &HashMap<i64, Timeline>,
        now_ms: i64,
    ) -> Result<MediaSyncReport, MediaServerError> {
        let libraries = connector.list_libraries().await?;
        let mut total = MediaSyncReport::default();
        for remote_lib in &libraries {
            let part = self
                .sync_library_with_timelines(
                    connector,
                    lib,
                    anchor_store,
                    &remote_lib.id,
                    timelines,
                    now_ms,
                )
                .await?;
            total.matched += part.matched;
            total.pulled += part.pulled;
            total.pushed += part.pushed;
            total.unchanged += part.unchanged;
            total.unmatched += part.unmatched;
            total.whispersync_bridged += part.whispersync_bridged;
            total.errors.extend(part.errors);
        }
        Ok(total)
    }

    /// Sync a single remote library section against `lib` and `anchor_store`.
    pub async fn sync_library(
        &self,
        connector: &dyn MediaServerConnector,
        lib: &Library,
        anchor_store: &mut AnchorStore,
        library_id: &str,
        now_ms: i64,
    ) -> Result<MediaSyncReport, MediaServerError> {
        let empty = HashMap::new();
        self.sync_library_with_timelines(
            connector,
            lib,
            anchor_store,
            library_id,
            &empty,
            now_ms,
        )
        .await
    }

    /// Sync a single remote library section with optional per-book [`Timeline`] maps
    /// for Whispersync bridging between audiobook timestamps and EPUB chapter anchors.
    pub async fn sync_library_with_timelines(
        &self,
        connector: &dyn MediaServerConnector,
        lib: &Library,
        anchor_store: &mut AnchorStore,
        library_id: &str,
        timelines: &HashMap<i64, Timeline>,
        now_ms: i64,
    ) -> Result<MediaSyncReport, MediaServerError> {
        let local_books = lib.list_books().await?;
        let lib_uuid = library_uuid(lib).await?;
        let remote_items = connector.list_items(library_id).await?;

        let mut report = MediaSyncReport::default();

        for item in &remote_items {
            let Some(local_book) = match_book(item, &local_books) else {
                report.unmatched += 1;
                continue;
            };
            report.matched += 1;

            let book_uuid = local_book
                .uuid
                .clone()
                .unwrap_or_else(|| format!("book-{}", local_book.id));
            let book_key = BookKey::new(&lib_uuid, &book_uuid);
            let local_mark = anchor_store.latest_for_book(&lib_uuid, &book_uuid).cloned();
            let timeline = timelines.get(&local_book.id);

            let local_ts = local_mark.as_ref().map(|m| m.updated_at_ms).unwrap_or(-1);
            let remote_ts = item.updated_at_ms;
            let remote_has_progress =
                item.position_ms > 0 || item.page_num.is_some() || item.is_finished;

            if remote_ts > local_ts && remote_has_progress {
                match self.sync_direction {
                    SyncDirection::TwoWay | SyncDirection::PullOnly => {
                        let (mark, bridged) = build_pulled_mark(
                            connector.kind().as_str(),
                            &book_key,
                            item,
                            local_mark.as_ref(),
                            timeline,
                            if remote_ts > 0 { remote_ts } else { now_ms },
                        );
                        if anchor_store.record_mark(mark)? {
                            report.pulled += 1;
                            if bridged {
                                report.whispersync_bridged += 1;
                            }
                        } else {
                            report.unchanged += 1;
                        }
                    }
                    SyncDirection::PushOnly => {
                        report.unchanged += 1;
                    }
                }
            } else if local_ts > remote_ts
                && let Some(ref mark) = local_mark
            {
                match self.sync_direction {
                    SyncDirection::TwoWay | SyncDirection::PushOnly => {
                        let (req, bridged) = build_push_request(item, mark, timeline);
                        match connector.push_progress(&req).await {
                            Ok(()) => {
                                report.pushed += 1;
                                if bridged {
                                    report.whispersync_bridged += 1;
                                }
                            }
                            Err(err) => {
                                report.errors.push(format!(
                                    "push failed for `{}` ({}): {err}",
                                    item.title, item.remote_id
                                ));
                            }
                        }
                    }
                    SyncDirection::PullOnly => {
                        report.unchanged += 1;
                    }
                }
            } else {
                report.unchanged += 1;
            }
        }

        if report.pulled > 0 {
            anchor_store.save()?;
        }

        Ok(report)
    }
}

fn build_pulled_mark(
    server_kind: &str,
    book_key: &BookKey,
    item: &RemoteMediaItem,
    existing_local: Option<&ReadingMark>,
    timeline: Option<&Timeline>,
    updated_at_ms: i64,
) -> (ReadingMark, bool) {
    let mut bridged = false;

    // Resolve offset_ms from remote audio timestamp or proportional page ratio.
    let mut offset_ms = item.position_ms;
    if offset_ms == 0
        && let (Some(page), Some(total)) = (item.page_num, item.total_pages)
        && total > 0
    {
        let dur_ms = timeline
            .map(Timeline::duration_ms)
            .or(item.duration_ms)
            .unwrap_or(0);
        if dur_ms > 0 {
            offset_ms = ((page as f64 / total as f64) * dur_ms as f64).round() as u64;
            bridged = true;
        }
    }

    // Bridge audiobook timestamp <-> EPUB chapter anchor using Timeline when available.
    if let Some(tl) = timeline {
        if item.kind == RemoteMediaKind::Audiobook || offset_ms > 0 {
            let mark = tl.mark_at(book_key, offset_ms, updated_at_ms);
            return (mark, true);
        }
        if let Some(page) = item.page_num {
            let candidate_anchor = format!("epub:page:{page}");
            if let Some(ms) = tl.anchor_start_ms(&candidate_anchor) {
                let mark = ReadingMark::new(
                    book_key,
                    tl.edition(),
                    tl.recording_sha256(),
                    candidate_anchor,
                    ms,
                    updated_at_ms,
                );
                return (mark, true);
            }
        }
    }

    // Cross-modality heuristic bridge when local mark uses an opposite anchor modality.
    let source_anchor = if item.is_finished {
        format!("media:{server_kind}:finished")
    } else if let Some(page) = item.page_num {
        if existing_local.is_some_and(|m| m.offset_ms > 0 && !m.source_anchor.starts_with("epub:")) {
            bridged = true;
        }
        format!("epub:page:{page}")
    } else {
        if existing_local.is_some_and(|m| {
            m.source_anchor.starts_with("epub:") || m.source_anchor.starts_with("ch")
        }) {
            bridged = true;
        }
        format!("audio:ms:{offset_ms}")
    };

    let recording_sha256 = existing_local
        .map(|m| m.recording_sha256.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("media_server:{server_kind}:{}", item.remote_id));

    let edition = existing_local.map(|m| m.edition).unwrap_or(Edition::Faithful);

    let mark = ReadingMark {
        schema_version: MARK_SCHEMA_VERSION,
        library_uuid: book_key.library_uuid.clone(),
        book_uuid: book_key.book_uuid.clone(),
        edition,
        recording_sha256,
        source_anchor,
        offset_ms,
        updated_at_ms,
    };

    (mark, bridged)
}

fn build_push_request(
    item: &RemoteMediaItem,
    local_mark: &ReadingMark,
    timeline: Option<&Timeline>,
) -> (ProgressPushRequest, bool) {
    let mut bridged = false;

    // Resolve position_ms through Timeline if the local mark carries an EPUB/chapter anchor.
    let mut position_ms = local_mark.offset_ms;
    if let Some(tl) = timeline {
        let resolved = tl.position_for_mark(local_mark);
        if resolved != 0 || local_mark.offset_ms == 0 {
            if tl.anchor_index(&local_mark.source_anchor).is_some()
                && (item.kind == RemoteMediaKind::Audiobook || resolved != local_mark.offset_ms)
            {
                bridged = true;
            }
            position_ms = resolved;
        }
    }

    let duration_ms = item.duration_ms.or_else(|| timeline.map(Timeline::duration_ms));

    // Resolve page_num for page-based servers (Kavita/Komga) or from `epub:page:<n>`.
    let mut page_num = local_mark
        .source_anchor
        .strip_prefix("epub:page:")
        .and_then(|s| s.parse::<u32>().ok());

    if page_num.is_none()
        && let Some(total) = item.total_pages
        && total > 0
        && let Some(dur) = duration_ms
        && dur > 0
    {
        let est = ((position_ms as f64 / dur as f64) * total as f64).round() as u32;
        page_num = Some(est.clamp(0, total));
        bridged = true;
    }

    let is_finished = local_mark.source_anchor.ends_with(":finished")
        || duration_ms.is_some_and(|d| d > 0 && position_ms >= d)
        || match (page_num, item.total_pages) {
            (Some(p), Some(t)) if t > 0 => p >= t,
            _ => false,
        };

    (
        ProgressPushRequest {
            remote_id: item.remote_id.clone(),
            position_ms,
            duration_ms,
            page_num,
            total_pages: item.total_pages,
            is_finished,
        },
        bridged,
    )
}
