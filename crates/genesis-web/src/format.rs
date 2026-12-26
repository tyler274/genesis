//! Pure, host-testable formatting, URL, search-chip, and Whispersync helpers.

/// Normalizes a user-supplied server base URL (trims whitespace and trailing slashes).
/// Returns an empty string when using same-origin browser mode.
pub fn normalize_base_url(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    trimmed.to_string()
}

/// Joins an optional `base_url` with a leading-slash API path.
pub fn join_url(base_url: &str, path: &str) -> String {
    let base = normalize_base_url(base_url);
    let clean_path = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    };
    if base.is_empty() {
        clean_path
    } else {
        format!("{base}{clean_path}")
    }
}

/// Formats a byte count into human-readable units (B, KB, MB, GB).
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Formats a duration in seconds as `MM:SS` or `HH:MM:SS`.
pub fn format_duration_secs(total_s: f64) -> String {
    if !total_s.is_finite() || total_s <= 0.0 {
        return "00:00".to_string();
    }
    let secs = total_s.round() as u64;
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

/// Formats a duration in milliseconds as `MM:SS` or `HH:MM:SS`.
pub fn format_duration_ms(ms: u64) -> String {
    format_duration_secs(ms as f64 / 1000.0)
}

/// Formats a Unix epoch timestamp (in seconds) + ETA seconds as a wall-clock `HH:MM:SS` finish estimate.
pub fn format_finish_clock(now_epoch_s: f64, eta_s: f64) -> String {
    if !now_epoch_s.is_finite() || !eta_s.is_finite() || eta_s < 0.0 {
        return "—".to_string();
    }
    let finish = (now_epoch_s + eta_s).round() as u64;
    let day_secs = finish % 86_400;
    let h = day_secs / 3600;
    let m = (day_secs % 3600) / 60;
    let s = day_secs % 60;
    format!("{h:02}:{m:02}:{s:02} UTC")
}

/// Converts a Calibre rating (`0..=10` half-stars) into a 0..=5 star string.
pub fn format_stars(rating: Option<i64>) -> String {
    let clamped = rating.unwrap_or(0).clamp(0, 10);
    let full = (clamped / 2) as usize;
    let empty = 5usize.saturating_sub(full);
    let mut out = String::with_capacity(15);
    for _ in 0..full {
        out.push('★');
    }
    for _ in 0..empty {
        out.push('☆');
    }
    out
}

/// Toggles a Calibre quick-filter token (e.g., `rating:>=4`) inside a search query string.
pub fn toggle_search_token(current: &str, token: &str) -> String {
    let needle = token.trim();
    if needle.is_empty() {
        return current.trim().to_string();
    }
    let parts: Vec<&str> = current.split_whitespace().collect();
    if parts.iter().any(|p| p.eq_ignore_ascii_case(needle)) {
        parts
            .into_iter()
            .filter(|p| !p.eq_ignore_ascii_case(needle))
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        let mut out = parts.join(" ");
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(needle);
        out
    }
}

/// Finds the active interval index for a playback position (in ms) using binary search.
pub fn active_interval_index(cumulative_ms: &[u64], position_ms: u64) -> Option<usize> {
    if cumulative_ms.is_empty() {
        return None;
    }
    let idx = cumulative_ms.partition_point(|&end_ms| end_ms <= position_ms);
    Some(idx.min(cumulative_ms.len() - 1))
}

/// Maps a chunk status string to a CSS badge variant (`ok`, `warn`, `danger`, `info`, `neutral`).
pub fn status_badge_variant(status: &str) -> &'static str {
    match status.trim().to_ascii_lowercase().as_str() {
        "completed" | "complete" | "verified" | "downloaded" | "ok" => "ok",
        "synthesizing" | "revising" | "downloading" | "running" | "direction" | "mastering" => {
            "info"
        }
        "revised" | "unchecked" | "pending" | "preparing" => "warn",
        "flagged" | "failed" | "error" | "blocked" => "danger",
        _ => "neutral",
    }
}

/// Computes a safe percentage `0..=100` for progress bars.
pub fn progress_percent(completed: usize, total: usize) -> f64 {
    if total == 0 {
        return 0.0;
    }
    ((completed as f64 / total as f64) * 100.0).clamp(0.0, 100.0)
}

/// Computes a safe byte download percentage `0..=100`.
pub fn byte_progress_percent(done: u64, total: Option<u64>) -> f64 {
    match total {
        Some(t) if t > 0 => ((done as f64 / t as f64) * 100.0).clamp(0.0, 100.0),
        _ => 0.0,
    }
}

/// Builds a concise route title from the current pathname.
pub fn route_title(pathname: &str) -> &'static str {
    if pathname == "/" || pathname.starts_with("/library") {
        "Library"
    } else if pathname.starts_with("/read") {
        "Whispersync Reader"
    } else if pathname.starts_with("/studio") {
        "Audiobook & Voicebox Studio"
    } else if pathname.starts_with("/settings") {
        "Settings & OPDS"
    } else if pathname.starts_with("/login") {
        "Sign In"
    } else {
        "Genesis"
    }
}

/// Parses a comma-separated tag list into trimmed, deduplicated tags.
pub fn parse_tag_list(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in raw.split(',') {
        let trimmed = part.trim();
        if !trimmed.is_empty() && !out.iter().any(|t: &String| t.eq_ignore_ascii_case(trimmed)) {
            out.push(trimmed.to_string());
        }
    }
    out
}

/// Builds an OPDS feed URL for the given server base URL and path.
pub fn opds_url(base_url: &str, origin_fallback: &str, feed_path: &str) -> String {
    let base = normalize_base_url(base_url);
    if !base.is_empty() {
        join_url(&base, feed_path)
    } else {
        join_url(origin_fallback, feed_path)
    }
}

/// Checks whether a mood string maps cleanly to `genesis_studio::Mood`.
pub fn parse_mood_or_neutral(raw: &str) -> genesis_studio::Mood {
    raw.parse().unwrap_or(genesis_studio::Mood::Neutral)
}

/// Maps a numeric pace multiplier (`0.88`, `1.0`, `1.14`) to `genesis_studio::Pace`.
pub fn pace_from_float(pace: f32) -> genesis_studio::Pace {
    if pace < 0.94 {
        genesis_studio::Pace::Slow
    } else if pace > 1.06 {
        genesis_studio::Pace::Fast
    } else {
        genesis_studio::Pace::Normal
    }
}

/// Maps a float intensity (`0.0..=2.0`) to discrete `genesis_studio` intensity (`0 | 1 | 2`).
pub fn discrete_intensity(raw: f32) -> u8 {
    if raw >= 1.5 {
        2
    } else if raw >= 0.4 {
        1
    } else {
        0
    }
}

/// Maps pause seconds to the nearest allowed millisecond value (`0 | 120 | 250 | 500`).
pub fn nearest_pause_ms(pause_s: f32) -> u32 {
    let ms = (pause_s.max(0.0) * 1000.0).round() as u32;
    let mut best = 0u32;
    let mut best_dist = u32::MAX;
    for &candidate in genesis_studio::ALLOWED_PAUSES_MS {
        let dist = ms.abs_diff(candidate);
        if dist < best_dist {
            best = candidate;
            best_dist = dist;
        }
    }
    best
}

/// Builds a compact, deterministic `StudioSession` cue node list from API chunk DTOs
/// so the WASM SPA can drive real A/B take switching and undo/redo via `genesis_studio`.
pub fn build_studio_session_from_chunks(
    book_title: &str,
    job_id: &str,
    chunks: &[crate::api_types::StudioChunkDto],
    now_epoch_ms: i64,
) -> genesis_studio::StudioSession {
    use genesis_studio::dto::{ChunkStatus, CueNode, CueSpec, DirectionConfig, TakeVersion};
    use chrono::DateTime;

    let created_at = DateTime::from_timestamp_millis(now_epoch_ms)
        .unwrap_or(DateTime::UNIX_EPOCH);

    let mut session = genesis_studio::StudioSession::new(book_title, DirectionConfig::default());
    session.job_id = job_id.to_string();

    let mut cursor_utf8 = 0usize;
    let mut cursor_utf16 = 0usize;
    for ch in chunks {
        let speaker_key = if ch.speaker.trim().is_empty()
            || ch.speaker.eq_ignore_ascii_case("narrator")
        {
            "narrator".to_string()
        } else {
            ch.speaker.clone()
        };
        if speaker_key != "narrator" && !session.cast.contains_key(&speaker_key) {
            session.cast.insert(
                speaker_key.clone(),
                genesis_studio::CastMember::new(speaker_key.clone(), genesis_studio::Baseline::Neutral),
            );
        }

        let start = cursor_utf8;
        let end = start + ch.text.len();
        let u16_start = cursor_utf16;
        let u16_end = u16_start + ch.text.encode_utf16().count();
        cursor_utf8 = end + 1;
        cursor_utf16 = u16_end + 1;

        let cue = CueSpec {
            id: ch.chunk_id.clone(),
            scene: "scene-1".to_string(),
            speaker: speaker_key,
            mood: parse_mood_or_neutral(&ch.mood),
            intensity: ch.intensity.min(2),
            pace: ch.pace_enum(),
            pause_ms: nearest_pause_ms(ch.pause_ms as f32 / 1000.0),
            uncertain: false,
            text_override: None,
        };

        let take_count = ch.take_count.max(1);
        let takes: Vec<TakeVersion> = (0..take_count)
            .map(|idx| TakeVersion {
                take_number: (idx + 1) as u32,
                created_at,
                audio_ref: ch.audio_url.clone(),
                duration_ms: 0,
                sample_rate: 24_000,
                seed: None,
                cue: cue.clone(),
                spoken_text: ch.text.clone(),
                reason: if idx == 0 {
                    "initial".to_string()
                } else {
                    "revision".to_string()
                },
                is_verified: ch.status == "completed" || ch.status == "verified",
            })
            .collect();

        let active_take = ch.active_take_index.min(takes.len().saturating_sub(1));
        let status = match ch.status.as_str() {
            "verified" | "completed" => ChunkStatus::Verified,
            "revising" => ChunkStatus::Revising,
            "synthesizing" => ChunkStatus::Synthesizing,
            "flagged" => ChunkStatus::Flagged,
            _ => ChunkStatus::Unchecked,
        };

        session.cues.push(CueNode {
            chunk_id: ch.chunk_id.clone(),
            chapter_index: 0,
            chapter_title: book_title.to_string(),
            scene: "scene-1".to_string(),
            index: ch.index,
            is_dialogue: ch.speaker != "narrator" && ch.speaker != "Narrator",
            turn: String::new(),
            text: ch.text.clone(),
            source_start: start,
            source_end: end,
            source_utf16_start: u16_start,
            source_utf16_end: u16_end,
            cue,
            status,
            reason: String::new(),
            takes,
            active_take,
            user_override: false,
        });
    }

    session
}

/// Built-in public-domain Gilbert & Sullivan excerpt from *The Pirates of Penzance* (1879)
/// for one-click exploration of Musical Score / Libretto Mode inside the WASM Studio.
pub const PIRATES_SAMPLE_TITLE: &str = "The Pirates of Penzance";
pub const PIRATES_SAMPLE_LIBRETTO: &str = r#"ACT I
SCENE.—A rocky seashore on the coast of Cornwall.
[Pirates are seated around a rocky table celebrating Frederic's twenty-first birthday.]

CHORUS OF PIRATES.
Pour, oh, pour the pirate sherry;
Fill, oh, fill the pirate glass;
And, to make us more than merry,
Let the pirate bumper pass.

SONG — PIRATE KING
PIRATE KING. Oh, better far to live and die
Under the brave black flag I fly,
Than play a sanctimonious part,
With a pirate head and a pirate heart.

[laughter] Hurrah for our Pirate King!

ALL. For I am a Pirate King! And it is, it is a glorious thing to be a Pirate King!

(Enter Mabel and Frederic.)

MABEL. [surprise-oh] Oh, is there not one maiden breast
Which does not feel the moral beauty
Of making worldly interest
Subordinate to sense of duty?

FREDERIC. [sigh] Alas, my sense of duty binds me to the pirates still!

DUET — MABEL and FREDERIC
MABEL. Ah, leave me not to pine
Alone and desolate;
No fate seemed fair as mine,
No happiness so great!

FREDERIC. And I must leave thee here to weep,
While honour bids me climb the steep.

MABEL & FREDERIC. Farewell, farewell, my love!

SONG — MAJOR-GENERAL
MAJOR-GENERAL. I am the very model of a modern Major-General,
I've information vegetable, animal, and mineral,
I know the kings of England, and I quote the fights historical,
From Marathon to Waterloo, in order categorical!

ACT II
SCENE.—A ruined chapel by moonlight.
[Enter the Pirates softly.]

CHORUS OF PIRATES.
With cat-like tread,
Upon our prey we steal;
In silence dread,
Our cautious way we feel!
"#;

/// Summary counters extracted from a WASM-parsed `genesis_studio::MusicalScore`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibrettoSummary {
    pub acts: usize,
    pub numbers: usize,
    pub cues: usize,
    pub solos: usize,
    pub duets: usize,
    pub choruses: usize,
    pub stage_directions: usize,
    pub cast_count: usize,
    pub non_verbal_tags: usize,
}

/// Computes structural & expression tag counts for a parsed [`genesis_studio::MusicalScore`].
pub fn summarize_musical_score(score: &genesis_studio::MusicalScore) -> LibrettoSummary {
    let mut numbers = 0usize;
    let mut cues = 0usize;
    let mut solos = 0usize;
    let mut duets = 0usize;
    let mut choruses = 0usize;
    let mut stage_directions = 0usize;
    let mut non_verbal_tags = 0usize;

    for act in &score.acts {
        numbers += act.numbers.len();
        for num in &act.numbers {
            match num.kind {
                genesis_studio::CueKind::SongSolo => solos += 1,
                genesis_studio::CueKind::Duet => duets += 1,
                genesis_studio::CueKind::Chorus => choruses += 1,
                _ => {}
            }
            for cue in &num.cues {
                cues += 1;
                if cue.meta.kind == genesis_studio::CueKind::StageDirection {
                    stage_directions += 1;
                }
                non_verbal_tags += cue.meta.non_verbal_tags.len();
            }
        }
    }

    LibrettoSummary {
        acts: score.acts.len(),
        numbers,
        cues,
        solos,
        duets,
        choruses,
        stage_directions,
        cast_count: score.cast.len(),
        non_verbal_tags,
    }
}

/// Converts a parsed [`genesis_studio::MusicalScore`] into a validated `StudioSession`
/// seeded with paired A/B takes plus matching `StudioChunkDto` rows for immediate client-side
/// auditioning, take switching, and undo/redo in the Studio workspace.
pub fn import_musical_score_to_session(
    score: &genesis_studio::MusicalScore,
    now_epoch_ms: i64,
) -> Result<(genesis_studio::StudioSession, Vec<crate::api_types::StudioChunkDto>), String> {
    use genesis_studio::dto::{ChunkStatus, TakeVersion};
    use chrono::DateTime;

    let mut session = score.to_studio_session().map_err(|e| e.to_string())?;
    let created_at =
        DateTime::from_timestamp_millis(now_epoch_ms).unwrap_or(DateTime::UNIX_EPOCH);

    let mut chunks = Vec::with_capacity(session.cues.len());
    for node in &mut session.cues {
        let audio_url = String::new();
        let take_a = TakeVersion {
            take_number: 1,
            created_at,
            audio_ref: audio_url.clone(),
            duration_ms: 0,
            sample_rate: 24_000,
            seed: Some(1),
            cue: node.cue.clone(),
            spoken_text: node.text.clone(),
            reason: "libretto-import-a".to_string(),
            is_verified: true,
        };
        let mut alt_cue = node.cue.clone();
        alt_cue.pace = match alt_cue.pace {
            genesis_studio::Pace::Normal => genesis_studio::Pace::Slow,
            other => other,
        };
        let take_b = TakeVersion {
            take_number: 2,
            created_at,
            audio_ref: audio_url.clone(),
            duration_ms: 0,
            sample_rate: 24_000,
            seed: Some(2),
            cue: alt_cue,
            spoken_text: node.text.clone(),
            reason: "libretto-alt-b".to_string(),
            is_verified: true,
        };
        node.takes = vec![take_a, take_b];
        node.active_take = 0;
        node.status = ChunkStatus::Verified;

        chunks.push(crate::api_types::StudioChunkDto {
            chunk_id: node.chunk_id.clone(),
            index: node.index,
            speaker: node.cue.speaker.clone(),
            mood: node.cue.mood.as_str().to_string(),
            intensity: node.cue.intensity,
            pace: node.cue.pace.as_str().to_string(),
            pause_ms: node.cue.pause_ms,
            status: "completed".to_string(),
            text: node.text.clone(),
            take_count: 2,
            active_take_index: 0,
            audio_url,
        });
    }

    session.validate_invariants().map_err(|e| e.to_string())?;
    Ok((session, chunks))
}

/// Returns `true` when an API error message indicates the server could not be reached.
pub fn is_network_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("network error")
        || lower.contains("failed to fetch")
        || lower.contains("load failed")
        || lower.contains("error sending request")
}

/// Returns a human-friendly label for a `genesis_studio::CueKind`.
pub fn cue_kind_label(kind: genesis_studio::CueKind) -> &'static str {
    match kind {
        genesis_studio::CueKind::Narration => "Narration",
        genesis_studio::CueKind::Dialogue => "Dialogue",
        genesis_studio::CueKind::SongSolo => "Solo",
        genesis_studio::CueKind::Duet => "Duet",
        genesis_studio::CueKind::Chorus => "Chorus",
        genesis_studio::CueKind::StageDirection => "Stage Dir.",
    }
}

/// Returns a CSS badge variant name for a `genesis_studio::CueKind`.
pub fn cue_kind_badge_variant(kind: genesis_studio::CueKind) -> &'static str {
    match kind {
        genesis_studio::CueKind::SongSolo => "accent",
        genesis_studio::CueKind::Duet => "info",
        genesis_studio::CueKind::Chorus => "ok",
        genesis_studio::CueKind::StageDirection => "warn",
        genesis_studio::CueKind::Dialogue => "neutral",
        genesis_studio::CueKind::Narration => "neutral",
    }
}

// ---- Pro E-Reader Telemetry, Highlights, Sleep Timer & Pagination Helpers ----

pub const PLAYBACK_SPEEDS: &[f64] = &[0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 2.5, 3.0];
pub const ANNOTATION_COLORS: &[&str] = &["yellow", "green", "blue", "pink"];

/// Counts whitespace-delimited words in a passage.
pub fn count_words(text: &str) -> usize {
    text.split_whitespace().count()
}

/// Formats an estimated reading duration from word count and WPM (e.g. `"< 1m"`, `"12m"`, `"1h 24m"`).
pub fn format_reading_time(words: usize, wpm: u16) -> String {
    if words == 0 {
        return "0m".to_string();
    }
    let rate = wpm.max(60) as f64;
    let total_mins = (words as f64 / rate).ceil() as u64;
    if total_mins <= 1 {
        if words < (wpm as usize / 2).max(30) {
            return "< 1m".to_string();
        }
        return "1m".to_string();
    }
    let hours = total_mins / 60;
    let mins = total_mins % 60;
    if hours > 0 {
        format!("{hours}h {mins:02}m")
    } else {
        format!("{mins}m")
    }
}

/// Live reading progress telemetry computed from passage/chapter word counts.
#[derive(Debug, Clone, PartialEq)]
pub struct ReadingTelemetry {
    pub percent_complete: f64,
    pub chapter_words_left: usize,
    pub book_words_left: usize,
    pub chapter_eta: String,
    pub book_eta: String,
}

/// Computes live reading completion %, words left in chapter & book, and time-left ETAs.
pub fn compute_reading_telemetry(
    total_words: usize,
    words_read_so_far: usize,
    chapter_words_remaining: usize,
    wpm: u16,
) -> ReadingTelemetry {
    let pct = if total_words == 0 {
        0.0
    } else {
        ((words_read_so_far.min(total_words) as f64 / total_words as f64) * 100.0).clamp(0.0, 100.0)
    };
    let book_words_left = total_words.saturating_sub(words_read_so_far);
    ReadingTelemetry {
        percent_complete: pct,
        chapter_words_left: chapter_words_remaining,
        book_words_left,
        chapter_eta: format_reading_time(chapter_words_remaining, wpm),
        book_eta: format_reading_time(book_words_left, wpm),
    }
}

/// Formats a sleep timer countdown in seconds as `MM:SS`.
pub fn format_sleep_countdown(remaining_secs: u64) -> String {
    let m = remaining_secs / 60;
    let s = remaining_secs % 60;
    format!("{m:02}:{s:02}")
}

/// Formats a playback speed nicely (e.g. `1.0` -> `"1×"`, `1.25` -> `"1.25×"`, `0.5` -> `"0.5×"`).
pub fn format_speed(rate: f64) -> String {
    if (rate - rate.round()).abs() < 0.001 {
        format!("{:.0}×", rate.round())
    } else if (rate * 10.0 - (rate * 10.0).round()).abs() < 0.001 {
        format!("{rate:.1}×")
    } else {
        format!("{rate:.2}×")
    }
}

/// Computes how many pages a passage list spans for paged columnar view (at least 1).
pub fn total_pages_for_passages(passage_count: usize, per_page: usize) -> usize {
    if passage_count == 0 {
        return 1;
    }
    let step = per_page.max(1);
    passage_count.div_ceil(step)
}

/// Normalizes an annotation color string to one of the 4 supported palette names.
pub fn normalize_annotation_color(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "green" => "green",
        "blue" => "blue",
        "pink" => "pink",
        _ => "yellow",
    }
}

/// Returns human-friendly annotation kind label.
pub fn annotation_kind_label(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "bookmark" => "Bookmark",
        "note" => "Note",
        _ => "Highlight",
    }
}

/// Maps a `genesis_*` `localStorage` key to its legacy `calibre_web_*` key for upgrade fallback.
pub fn legacy_storage_key(key: &str) -> Option<String> {
    let suffix = key.strip_prefix("genesis_")?;
    if suffix.is_empty() {
        return None;
    }
    Some(format!("calibre_web_{suffix}"))
}

/// Resolves a storage value by checking `key` first, then falling back to the legacy
/// `calibre_web_*` key when present.
pub fn load_storage_with_fallback(key: &str, mut get: impl FnMut(&str) -> Option<String>) -> Option<String> {
    if let Some(value) = get(key) {
        return Some(value);
    }
    let legacy = legacy_storage_key(key)?;
    get(&legacy)
}
