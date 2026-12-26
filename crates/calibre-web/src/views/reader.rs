//! Pro E-Reader & Whispersync Read-Along Viewer.
//!
//! Features:
//! - Distraction-free Fullscreen Reading Mode (`F11` / toolbar toggle / `Esc` exit) with
//!   hover-reveal floating HUD.
//! - Typography & Layout popover persisted in `localStorage` (4 font families: Literata/Georgia,
//!   Inter/System, JetBrains Mono, OpenDyslexic; 12-32px size; 1.2-2.2 line height; column width &
//!   page margin sliders; 4 reading themes; Scroll vs Paged 2-column book-spread view).
//! - Keyboard page turns (`ArrowLeft`/`ArrowRight`/`PageUp`/`PageDown`/`Space`/`Home`/`End`) and
//!   font-size stepping (`[`/`]`), safely ignored in form controls & `contenteditable`.
//! - Reader footer progress bar & ETA telemetry (`% complete`, time left in chapter & book, custom WPM).
//! - 4-color Highlights, Bookmarks, & Margin Notes persisted via SeaORM `/api/books/{id}/annotations`,
//!   inline highlight rendering, and one-click Markdown / Obsidian export.
//! - Slide-over Drawer with Table of Contents, In-Book Search, and Spoiler-Safe Fictionary lookup.
//! - Pro Audiobook / Whispersync Controls (0.5x-3.0x speed, Sleep Timer with live countdown,
//!   -15s/+30s skip, prev/next chapter, lock-screen mediaSession, monotonic sync).

use std::collections::HashMap;

use gloo_net::http::Request;
use gloo_timers::future::TimeoutFuture;
use js_sys::{Function, Object, Reflect};
use leptos::html::Audio;
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_router::components::A;
use leptos_router::hooks::use_params_map;
use wasm_bindgen::JsCast;
use wasm_bindgen::JsValue;
use wasm_bindgen::closure::Closure;
use web_sys::{Blob, BlobPropertyBag, HtmlAnchorElement, KeyboardEvent, RequestCredentials, Url};

use crate::sanitize::{sanitize_mathml_html, sanitize_reader_html, sanitize_url};
use crate::api_types::{
    AnnotationDto, BookRecordDto, BookSearchHitDto, ChapterBlockDto, ChapterContentDto,
    ChapterSummaryDto, CreateAnnotationRequest, DEFAULT_GEMINI_TRANSLATION_MODEL,
    ErrorResponse, FictionaryEntryDto, RECOMMENDED_GEMINI_MODELS, ReadAlongBundleDto,
    ReadAlongIntervalDto, ReadAlongPassageDto, ReaderFont, ReaderLayoutMode, ReaderMeasure,
    ReaderPrefs, ReaderTheme, TranslateBookRequestDto, TranslationResponseDto, TtsSpeakRequestDto,
    UpsertPositionRequest,
};
use crate::components::{
    A11yPreferences, ComicReader, EmptyState, ErrorBanner, HelpTip, LiveAnnouncer, TapZoneAction,
    ThemeToggle, classify_reader_tap_zone, comic_model::is_comic_format, pause_speaking,
    resume_speaking, speak_text_with_onend, stop_speaking,
};
use crate::format::{
    ANNOTATION_COLORS, PLAYBACK_SPEEDS, active_interval_index, annotation_kind_label,
    compute_reading_telemetry, count_words, format_duration_ms, format_sleep_countdown,
    format_speed, is_network_error, normalize_annotation_color,
};
use crate::state::{
    AppState, MiniPlayerTrack, ReadingProgressRecord, ToastKind, advance_reading_streak,
    load_reader_prefs, load_storage, remove_storage, save_reader_prefs, save_storage,
};
use crate::tauri_bridge;

const KEY_READER_LAYOUT_PREFS: &str = "calibre_web_reader_layout_prefs";
const KEY_READER_USER_CSS: &str = "calibre_web_reader_user_css";
const KEY_READER_HF_TEMPLATES: &str = "calibre_web_reader_hf_templates";
const KEY_READER_STUDY_DOCKED: &str = "calibre_web_reader_study_docked";
const MAX_USER_CSS_LEN: usize = 8192;
const MIN_AUTO_SCROLL_SPEED: u16 = 10;
const MAX_AUTO_SCROLL_SPEED: u16 = 200;
const DEFAULT_AUTO_SCROLL_SPEED: u16 = 36;
const MAX_JUMP_HISTORY_LEN: usize = 64;
const MAX_DISCUSS_HISTORY_CLIENT: usize = 20;
const LOOKUP_LANGUAGES: &[(&str, &str)] = &[
    ("en", "English"),
    ("es", "Spanish"),
    ("fr", "French"),
    ("de", "German"),
    ("it", "Italian"),
    ("ja", "Japanese"),
    ("zh", "Chinese"),
    ("he", "Hebrew"),
    ("ar", "Arabic"),
    ("la", "Latin"),
    ("el", "Greek"),
];
const MIN_FONT_SIZE_PX: u8 = 12;
const MAX_FONT_SIZE_PX: u8 = 32;
const MIN_WPM: u16 = 80;
const MAX_WPM: u16 = 900;
const MIN_LINE_HEIGHT: f32 = 1.2;
const MAX_LINE_HEIGHT: f32 = 2.2;
const MIN_COLUMN_WIDTH_PX: u32 = 520;
const MAX_COLUMN_WIDTH_PX: u32 = 1280;
const MAX_COLUMN_WIDTH_3COL_PX: u32 = 1680;
const MIN_PAGE_MARGIN_PX: u8 = 16;
const MAX_PAGE_MARGIN_PX: u8 = 96;
const MIN_PARAGRAPH_SPACING_EM: f32 = 0.4;
const MAX_PARAGRAPH_SPACING_EM: f32 = 2.0;
const DEFAULT_PARAGRAPH_SPACING_EM: f32 = 0.9;
const MIN_LETTER_SPACING_EM: f32 = -0.02;
const MAX_LETTER_SPACING_EM: f32 = 0.12;
const DEFAULT_LETTER_SPACING_EM: f32 = 0.0;
const MIN_LIGHTBOX_ZOOM: f64 = 0.5;
const MAX_LIGHTBOX_ZOOM: f64 = 4.0;
const LIGHTBOX_ZOOM_STEP: f64 = 0.25;
const FOCUS_RULER_BAND_HALF_PX: f64 = 44.0;

const POPOVER_MARGIN_PX: f64 = 12.0;
const POPOVER_GAP_PX: f64 = 12.0;
const POPOVER_DEFAULT_WIDTH_PX: f64 = 520.0;
const POPOVER_DEFAULT_HEIGHT_PX: f64 = 48.0;
const MAX_FICTIONARY_QUERY_CHARS: usize = 64;
const FULLSCREEN_HUD_REVEAL_Y_PX: f64 = 64.0;
const MAX_WARMTH_PCT: u8 = 50;
const MAX_SINGLE_LOOKUP_WORD_CHARS: usize = 64;
const MINI_DEFINE_WIDTH_PX: f64 = 320.0;
const MINI_DEFINE_HEIGHT_PX: f64 = 176.0;

fn book_prefs_storage_key(book_id: i64) -> String {
    format!("calibre_web_reader_book_prefs_{book_id}")
}

/// Clamps ComfortLight warmth percentage to `0..=50`.
pub fn clamp_warmth_pct(v: u8) -> u8 {
    v.min(MAX_WARMTH_PCT)
}

/// Computes the amber overlay opacity for a given warmth percentage.
pub fn warmth_overlay_alpha(warmth_pct: u8) -> f32 {
    clamp_warmth_pct(warmth_pct) as f32 * 0.0055
}

/// Extracts a single lookup word from a user selection, trimming outer punctuation and quotes.
/// Rejects empty strings, multi-word strings containing whitespace, overly long tokens, and
/// non-alphabetic strings.
pub fn extract_single_lookup_word(sel: &str) -> Option<String> {
    let trimmed = sel
        .trim()
        .trim_matches(|c: char| !c.is_alphanumeric() && c != '-' && c != '\'' && c != '\u{2019}')
        .trim_matches(|c: char| matches!(c, '-' | '\'' | '\u{2019}'));
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    if trimmed.chars().count() > MAX_SINGLE_LOOKUP_WORD_CHARS {
        return None;
    }
    if !trimmed.chars().any(char::is_alphabetic) {
        return None;
    }
    Some(trimmed.to_string())
}

/// One-click curated reading comfort presets combining typography, theme, layout, and warmth.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReaderPreset {
    DaylightPaper,
    WarmSepia,
    MidnightOled,
    EInkCrisp,
    DyslexiaComfort,
}

impl ReaderPreset {
    pub const ALL: &'static [Self] = &[
        Self::DaylightPaper,
        Self::WarmSepia,
        Self::MidnightOled,
        Self::EInkCrisp,
        Self::DyslexiaComfort,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::DaylightPaper => "Daylight Paper",
            Self::WarmSepia => "Warm Sepia",
            Self::MidnightOled => "Midnight OLED",
            Self::EInkCrisp => "E-Ink Crisp",
            Self::DyslexiaComfort => "Dyslexia Comfort",
        }
    }

    pub fn apply(&self, prefs: &mut ReaderPrefs, extra: &mut ReaderLayoutExtra) {
        match self {
            Self::DaylightPaper => {
                prefs.theme = ReaderTheme::LightPaper;
                prefs.font = ReaderFont::EditorialSerif;
                prefs.font_size_px = 18;
                prefs.line_height = 1.7;
                prefs.measure = ReaderMeasure::Comfortable;
                extra.column_width_px = 780;
                extra.page_margin_px = 40;
                extra.paragraph_spacing_em = 0.9;
                extra.letter_spacing_em = 0.0;
                extra.text_align = ReaderTextAlign::Left;
                extra.warmth_pct = 0;
            }
            Self::WarmSepia => {
                prefs.theme = ReaderTheme::WarmSepia;
                prefs.font = ReaderFont::EditorialSerif;
                prefs.font_size_px = 19;
                prefs.line_height = 1.8;
                prefs.measure = ReaderMeasure::Comfortable;
                extra.column_width_px = 740;
                extra.page_margin_px = 44;
                extra.paragraph_spacing_em = 1.0;
                extra.letter_spacing_em = 0.0;
                extra.text_align = ReaderTextAlign::Justified;
                extra.warmth_pct = 24;
            }
            Self::MidnightOled => {
                prefs.theme = ReaderTheme::AmoledBlack;
                prefs.font = ReaderFont::CleanSans;
                prefs.font_size_px = 18;
                prefs.line_height = 1.7;
                prefs.measure = ReaderMeasure::Comfortable;
                extra.column_width_px = 760;
                extra.page_margin_px = 36;
                extra.paragraph_spacing_em = 0.9;
                extra.letter_spacing_em = 0.01;
                extra.text_align = ReaderTextAlign::Left;
                extra.warmth_pct = 18;
            }
            Self::EInkCrisp => {
                prefs.theme = ReaderTheme::LightPaper;
                prefs.font = ReaderFont::EditorialSerif;
                prefs.font_size_px = 19;
                prefs.line_height = 1.6;
                prefs.measure = ReaderMeasure::Narrow;
                extra.column_width_px = 640;
                extra.page_margin_px = 32;
                extra.paragraph_spacing_em = 0.7;
                extra.letter_spacing_em = 0.0;
                extra.text_align = ReaderTextAlign::Justified;
                extra.warmth_pct = 0;
            }
            Self::DyslexiaComfort => {
                prefs.theme = ReaderTheme::WarmSepia;
                prefs.font = ReaderFont::DyslexicFriendly;
                prefs.font_size_px = 20;
                prefs.line_height = 1.9;
                prefs.measure = ReaderMeasure::Comfortable;
                extra.column_width_px = 720;
                extra.page_margin_px = 44;
                extra.paragraph_spacing_em = 1.2;
                extra.letter_spacing_em = 0.04;
                extra.text_align = ReaderTextAlign::Left;
                extra.warmth_pct = 12;
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
struct PerBookReaderOverride {
    prefs: ReaderPrefs,
    extra: ReaderLayoutExtra,
}

fn load_global_layout_extra(prefs: &ReaderPrefs) -> ReaderLayoutExtra {
    load_storage(KEY_READER_LAYOUT_PREFS)
        .and_then(|raw| serde_json::from_str::<ReaderLayoutExtra>(&raw).ok())
        .map(ReaderLayoutExtra::sanitized)
        .unwrap_or_else(|| ReaderLayoutExtra {
            column_width_px: clamp_column_width_px(prefs.measure.max_width_px()),
            page_margin_px: 40,
            ..ReaderLayoutExtra::default()
        })
}

fn load_book_override(book_id: i64) -> Option<PerBookReaderOverride> {
    load_storage(&book_prefs_storage_key(book_id))
        .and_then(|raw| serde_json::from_str::<PerBookReaderOverride>(&raw).ok())
        .map(|mut ov| {
            ov.prefs = ov.prefs.sanitized();
            ov.extra = ov.extra.sanitized();
            ov
        })
}

fn save_book_override(book_id: i64, prefs: &ReaderPrefs, extra: &ReaderLayoutExtra) {
    let ov = PerBookReaderOverride {
        prefs: prefs.clone().sanitized(),
        extra: extra.sanitized(),
    };
    if let Ok(json) = serde_json::to_string(&ov) {
        save_storage(&book_prefs_storage_key(book_id), &json);
    }
}

fn today_iso_local() -> String {
    let date = js_sys::Date::new_0();
    format!(
        "{:04}-{:02}-{:02}",
        date.get_full_year(),
        date.get_month() + 1,
        date.get_date()
    )
}

#[derive(Debug, Clone, PartialEq)]
struct MiniDefineState {
    word: String,
    left_px: f64,
    top_px: f64,
    placed_below: bool,
    loading: bool,
    result: Option<LookupResponseDto>,
    error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FootnoteEntry {
    label: String,
    normalized_key: String,
    text: String,
    passage_idx: usize,
}

#[derive(Debug, Clone, PartialEq)]
struct FootnotePopoverState {
    label: String,
    text: String,
    origin_passage_idx: usize,
    note_passage_idx: Option<usize>,
    left_px: f64,
    top_px: f64,
    placed_below: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct LightboxState {
    src: String,
    caption: String,
    zoom: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReaderTextAlign {
    #[default]
    Left,
    Justified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
struct LocalBookPosition {
    #[serde(default)]
    chapter_index: usize,
    #[serde(default)]
    passage_idx: usize,
    #[serde(default)]
    page_index: usize,
}

fn local_pos_storage_key(book_id: i64) -> String {
    format!("calibre_web_local_pos_{book_id}")
}

fn serialize_local_pos(pos: &LocalBookPosition) -> Result<String, String> {
    serde_json::to_string(pos).map_err(|e| e.to_string())
}

fn parse_local_pos(raw: &str) -> Option<LocalBookPosition> {
    serde_json::from_str::<LocalBookPosition>(raw).ok()
}

fn save_local_pos(book_id: i64, pos: LocalBookPosition) {
    if let Ok(json) = serialize_local_pos(&pos) {
        save_storage(&local_pos_storage_key(book_id), &json);
    }
}

fn load_local_pos(book_id: i64) -> Option<LocalBookPosition> {
    load_storage(&local_pos_storage_key(book_id)).and_then(|raw| parse_local_pos(&raw))
}

fn resolve_saved_resume_position(
    local: Option<LocalBookPosition>,
    progress: Option<&ReadingProgressRecord>,
) -> Option<LocalBookPosition> {
    local.or_else(|| {
        progress.map(|rec| LocalBookPosition {
            chapter_index: rec.chapter_index,
            passage_idx: rec.passage_idx,
            page_index: 0,
        })
    })
}

fn clamp_chapter_index(target: usize, total_chapters: usize) -> usize {
    target.min(total_chapters.saturating_sub(1))
}

fn should_try_readalong_first(book: &BookRecordDto) -> bool {
    book.audio_format().is_some()
}

fn clamp_lightbox_zoom(zoom: f64) -> f64 {
    if !zoom.is_finite() {
        return 1.0;
    }
    (zoom.clamp(MIN_LIGHTBOX_ZOOM, MAX_LIGHTBOX_ZOOM) * 100.0).round() / 100.0
}

fn scrubber_fraction(client_x: f64, track_left: f64, track_width: f64) -> f64 {
    if !client_x.is_finite() || !track_left.is_finite() || !track_width.is_finite() || track_width <= 0.0 {
        return 0.0;
    }
    ((client_x - track_left) / track_width).clamp(0.0, 1.0)
}

fn scrubber_target_index(fraction: f64, count: usize) -> usize {
    if count <= 1 || !fraction.is_finite() {
        return 0;
    }
    let f = fraction.clamp(0.0, 1.0);
    ((f * (count - 1) as f64).round() as usize).min(count - 1)
}

/// Classifies a horizontal touch swipe delta into `Some(-1)` (prev page), `Some(1)` (next page),
/// or `None` for vertical scrolling, short taps, or non-finite values.
pub fn classify_swipe_delta(dx: f64, dy: f64) -> Option<i32> {
    if !dx.is_finite() || !dy.is_finite() {
        return None;
    }
    if dx.abs() >= 48.0 && dx.abs() > dy.abs() * 1.4 {
        if dx > 0.0 {
            Some(-1)
        } else {
            Some(1)
        }
    } else {
        None
    }
}

fn find_literal_match_ranges_ci(text: &str, needle: &str) -> Vec<(usize, usize)> {
    let n_chars: Vec<char> = needle.chars().flat_map(char::to_lowercase).collect();
    if n_chars.is_empty() {
        return Vec::new();
    }
    let mut folded: Vec<(char, usize, usize)> = Vec::new();
    for (byte_idx, ch) in text.char_indices() {
        let end_byte = byte_idx + ch.len_utf8();
        for lc in ch.to_lowercase() {
            folded.push((lc, byte_idx, end_byte));
        }
    }
    let n_len = n_chars.len();
    if folded.len() < n_len {
        return Vec::new();
    }
    let mut ranges = Vec::new();
    let mut i = 0usize;
    while i + n_len <= folded.len() {
        let mut matched = true;
        for j in 0..n_len {
            if folded[i + j].0 != n_chars[j] {
                matched = false;
                break;
            }
        }
        if matched {
            let start_b = folded[i].1;
            let end_b = folded[i + n_len - 1].2;
            ranges.push((start_b, end_b));
            i += n_len;
        } else {
            i += 1;
        }
    }
    ranges
}

/// Counts case-insensitive literal occurrences of `term` in plain text.
pub fn count_literal_matches_ci(text: &str, term: &str) -> usize {
    let t = term.trim();
    if t.is_empty() {
        return 0;
    }
    find_literal_match_ranges_ci(text, t).len()
}

/// Highlights case-insensitive literal matches of `term` strictly inside HTML text nodes
/// (never inside `<...>` tag names or attributes). Returns `(highlighted_html, match_count)`.
pub fn apply_search_highlights_html(
    html: &str,
    term: &str,
    active_match_idx: usize,
) -> (String, usize) {
    let trimmed = term.trim();
    if trimmed.is_empty() {
        return (html.to_string(), 0);
    }
    let needle = escape_html(trimmed);
    if needle.is_empty() {
        return (html.to_string(), 0);
    }
    let mut out = String::with_capacity(html.len() + 64);
    let mut pos = 0usize;
    let mut match_count = 0usize;
    let bytes = html.as_bytes();
    while pos < bytes.len() {
        if let Some(rel_lt) = html[pos..].find('<') {
            let text_end = pos + rel_lt;
            if text_end > pos {
                let seg = &html[pos..text_end];
                let ranges = find_literal_match_ranges_ci(seg, &needle);
                if ranges.is_empty() {
                    out.push_str(seg);
                } else {
                    let mut cursor = 0usize;
                    for (start, end) in ranges {
                        out.push_str(&seg[cursor..start]);
                        let cls = if match_count == active_match_idx {
                            "reader-search-hit reader-search-hit-active"
                        } else {
                            "reader-search-hit"
                        };
                        out.push_str(&format!("<mark class=\"{cls}\">"));
                        out.push_str(&seg[start..end]);
                        out.push_str("</mark>");
                        match_count += 1;
                        cursor = end;
                    }
                    out.push_str(&seg[cursor..]);
                }
            }
            if let Some(rel_gt) = html[text_end..].find('>') {
                let tag_end = text_end + rel_gt + 1;
                out.push_str(&html[text_end..tag_end]);
                pos = tag_end;
            } else {
                out.push_str(&html[text_end..]);
                break;
            }
        } else {
            let seg = &html[pos..];
            let ranges = find_literal_match_ranges_ci(seg, &needle);
            if ranges.is_empty() {
                out.push_str(seg);
            } else {
                let mut cursor = 0usize;
                for (start, end) in ranges {
                    out.push_str(&seg[cursor..start]);
                    let cls = if match_count == active_match_idx {
                        "reader-search-hit reader-search-hit-active"
                    } else {
                        "reader-search-hit"
                    };
                    out.push_str(&format!("<mark class=\"{cls}\">"));
                    out.push_str(&seg[start..end]);
                    out.push_str("</mark>");
                    match_count += 1;
                    cursor = end;
                }
                out.push_str(&seg[cursor..]);
            }
            break;
        }
    }
    (out, match_count)
}

/// Computes normalized chapter boundary start percentages (`0.0..=100.0`) from chapter char counts.
pub fn compute_chapter_tick_positions(chapters: &[ChapterSummaryDto]) -> Vec<(usize, String, f64)> {
    if chapters.is_empty() {
        return Vec::new();
    }
    let total_chars: usize = chapters.iter().map(|c| c.char_count.max(1)).sum();
    if total_chars == 0 {
        return Vec::new();
    }
    let mut acc = 0usize;
    let mut ticks = Vec::with_capacity(chapters.len());
    for ch in chapters {
        let pct = (acc as f64 / total_chars as f64 * 100.0).clamp(0.0, 100.0);
        ticks.push((ch.index, ch.title.clone(), pct));
        acc += ch.char_count.max(1);
    }
    ticks
}

/// Formats the footer scrubber hover tooltip as `Ch. N: <Title> · XX%`.
pub fn scrubber_tooltip_label(pct: f64, chapters: &[ChapterSummaryDto]) -> String {
    let clamped = if pct.is_finite() {
        pct.clamp(0.0, 100.0)
    } else {
        0.0
    };
    let ticks = compute_chapter_tick_positions(chapters);
    if ticks.is_empty() {
        return format!("{clamped:.0}%");
    }
    let active = ticks
        .iter()
        .rposition(|&(_, _, start)| clamped >= start - 0.001)
        .unwrap_or(0);
    let (ch_idx, ref title, _) = ticks[active];
    let clean_title = title.trim();
    if clean_title.is_empty() {
        format!("Ch. {} · {clamped:.0}%", ch_idx + 1)
    } else {
        let short: String = if clean_title.chars().count() > 28 {
            let s: String = clean_title.chars().take(27).collect();
            format!("{s}…")
        } else {
            clean_title.to_string()
        };
        format!("Ch. {}: {short} · {clamped:.0}%", ch_idx + 1)
    }
}

/// Computes normalized bookmark pin positions (`(annotation_id, chapter_index, pct)`) on the
/// footer scrubber track from `kind == "bookmark"` annotations and chapter lengths.
pub fn compute_bookmark_pin_positions(
    annotations: &[AnnotationDto],
    chapters: &[ChapterSummaryDto],
) -> Vec<(i64, usize, f64)> {
    let ticks = compute_chapter_tick_positions(chapters);
    if ticks.is_empty() {
        return Vec::new();
    }
    let total_chars: f64 = chapters.iter().map(|c| c.char_count.max(1) as f64).sum();
    let mut pins = Vec::new();
    for ann in annotations {
        if ann.kind != "bookmark" {
            continue;
        }
        let ch_idx = ann.chapter_index.max(0) as usize;
        if let Some((pos, &(_, _, start_pct))) = ticks
            .iter()
            .enumerate()
            .find(|(_, (ci, _, _))| *ci == ch_idx)
        {
            let span_pct = if total_chars > 0.0 {
                chapters[pos].char_count.max(1) as f64 / total_chars * 100.0
            } else {
                0.0
            };
            let within = if chapters[pos].char_count > 0 && ann.start_offset > 0 {
                (ann.start_offset as f64 / (chapters[pos].char_count as f64 / 40.0).max(1.0))
                    .clamp(0.0, 0.92)
            } else {
                0.05
            };
            let pct = (start_pct + span_pct * within).clamp(0.0, 100.0);
            pins.push((ann.id, ch_idx, pct));
        }
    }
    pins
}

fn touch_client_xy(ev: &JsValue, list_prop: &str) -> Option<(f64, f64)> {
    let list = Reflect::get(ev, &JsValue::from_str(list_prop)).ok()?;
    let len = Reflect::get(&list, &JsValue::from_str("length"))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    if len < 1.0 {
        return None;
    }
    let item_fn = Reflect::get(&list, &JsValue::from_str("item"))
        .ok()
        .and_then(|v| v.dyn_into::<Function>().ok())?;
    let touch = item_fn.call1(&list, &JsValue::from_f64(0.0)).ok()?;
    if touch.is_null() || touch.is_undefined() {
        return None;
    }
    let x = Reflect::get(&touch, &JsValue::from_str("clientX"))
        .ok()
        .and_then(|v| v.as_f64())?;
    let y = Reflect::get(&touch, &JsValue::from_str("clientY"))
        .ok()
        .and_then(|v| v.as_f64())?;
    Some((x, y))
}

fn is_interactive_target(el: &web_sys::Element) -> bool {
    let mut cur: Option<web_sys::Element> = Some(el.clone());
    for _ in 0..5 {
        let Some(node) = cur else {
            break;
        };
        let tag = node.tag_name().to_ascii_uppercase();
        if matches!(
            tag.as_str(),
            "BUTTON" | "A" | "INPUT" | "SELECT" | "TEXTAREA" | "SUMMARY" | "LABEL" | "AUDIO"
        ) {
            return true;
        }
        cur = node.parent_element();
    }
    false
}

fn is_tap_zone_ignored_target(el: &web_sys::Element) -> bool {
    const IGNORED_CLASSES: &[&str] = &[
        "passage-actions",
        "passage-tools",
        "word-define-popover",
        "reader-mini-define",
        "highlight-toolbar",
        "typo-popover",
        "footnote-popover",
        "selection-popover",
        "doc-noteref",
        "footnote-ref",
        "reader-turn-zone",
        "paged-footer",
        "reader-note-el",
    ];
    let mut cur: Option<web_sys::Element> = Some(el.clone());
    for _ in 0..6 {
        let Some(node) = cur else {
            break;
        };
        let tag = node.tag_name().to_ascii_uppercase();
        if matches!(
            tag.as_str(),
            "A" | "BUTTON"
                | "INPUT"
                | "SELECT"
                | "TEXTAREA"
                | "LABEL"
                | "SUMMARY"
                | "AUDIO"
                | "IMG"
        ) {
            return true;
        }
        if node
            .get_attribute("role")
            .is_some_and(|r| r.eq_ignore_ascii_case("button"))
        {
            return true;
        }
        if let Some(cls) = node.get_attribute("class")
            && cls
                .split_whitespace()
                .any(|c| IGNORED_CLASSES.contains(&c))
        {
            return true;
        }
        cur = node.parent_element();
    }
    false
}

fn element_computed_is_rtl(el: &web_sys::Element) -> bool {
    let Some(win) = web_sys::window() else {
        return false;
    };
    win.get_computed_style(el)
        .ok()
        .flatten()
        .and_then(|s| s.get_property_value("direction").ok())
        .is_some_and(|d| d.trim().eq_ignore_ascii_case("rtl"))
}

fn normalize_footnote_key(raw: &str) -> String {
    let trimmed = raw
        .trim()
        .trim_matches(|c: char| matches!(c, '[' | ']' | '(' | ')' | '^' | '.' | ':' | ' ' | '\t'));
    let lower = trimmed.to_ascii_lowercase();
    let stripped = lower
        .strip_prefix("footnote")
        .or_else(|| lower.strip_prefix("note"))
        .or_else(|| lower.strip_prefix("fn"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&lower);
    stripped.to_string()
}

fn is_footnote_symbol(ch: char) -> bool {
    matches!(ch, '*' | '†' | '‡' | '§')
}

fn is_valid_footnote_inner(inner: &str) -> bool {
    let t = inner.trim();
    if t.is_empty() || t.chars().count() > 10 {
        return false;
    }
    let key = normalize_footnote_key(t);
    if key.is_empty() {
        return false;
    }
    let chars: Vec<char> = key.chars().collect();
    if chars.len() <= 3 && chars.iter().all(|c| c.is_ascii_digit()) {
        return true;
    }
    if chars.len() == 1 && (chars[0].is_ascii_alphabetic() || is_footnote_symbol(chars[0])) {
        return true;
    }
    if chars.len() == 2 && chars.iter().all(|c| is_footnote_symbol(*c)) {
        return true;
    }
    false
}

fn extract_note_label_from_block(text: &str) -> Option<(String, String)> {
    let trimmed = text.trim_start();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('[')
        && let Some(end) = rest.find(']')
    {
        let inner = &rest[..end];
        if is_valid_footnote_inner(inner) {
            let key = normalize_footnote_key(inner);
            return Some((key, inner.trim().to_string()));
        }
    }
    if let Some(rest) = trimmed.strip_prefix('^') {
        let len = rest
            .char_indices()
            .take_while(|&(_, c)| c.is_ascii_alphanumeric() || is_footnote_symbol(c))
            .last()
            .map(|(i, c)| i + c.len_utf8())
            .unwrap_or(0);
        if len > 0 {
            let label = &rest[..len];
            let after = rest[len..].chars().next();
            if is_valid_footnote_inner(label)
                && after.is_none_or(|c| c.is_whitespace() || matches!(c, '.' | ':' | ')'))
            {
                return Some((normalize_footnote_key(label), label.to_string()));
            }
        }
    }
    // Leading numeric label: "1. Text", "12) Text", "1: Text", "1 Text"
    let digit_end = trimmed
        .char_indices()
        .take_while(|&(_, c)| c.is_ascii_digit())
        .last()
        .map(|(i, c)| i + c.len_utf8())
        .unwrap_or(0);
    if digit_end > 0 && digit_end <= 3 {
        let digits = &trimmed[..digit_end];
        let rest = &trimmed[digit_end..];
        if rest.starts_with('.') || rest.starts_with(')') || rest.starts_with(':') {
            return Some((digits.to_string(), digits.to_string()));
        }
    }
    // Leading dagger / asterisk marker
    if let Some(ch) = trimmed.chars().next()
        && is_footnote_symbol(ch)
    {
        let len = trimmed
            .char_indices()
            .take_while(|&(_, c)| c == ch)
            .last()
            .map(|(i, c)| i + c.len_utf8())
            .unwrap_or(ch.len_utf8());
        if len <= 2 * ch.len_utf8() {
            let label = &trimmed[..len];
            if trimmed[len..].starts_with(char::is_whitespace) {
                return Some((label.to_string(), label.to_string()));
            }
        }
    }
    None
}

fn build_footnote_map(intervals: &[ReadAlongIntervalDto]) -> Vec<FootnoteEntry> {
    let mut entries = Vec::new();
    let mut auto_num = 1usize;
    for (idx, iv) in intervals.iter().enumerate() {
        let kind = normalize_block_kind(&iv.passage.kind);
        let is_note = kind == "note" || iv.passage.kind.eq_ignore_ascii_case("commentary");
        if !is_note {
            continue;
        }
        let text = iv.passage.text.trim().to_string();
        if text.is_empty() {
            continue;
        }
        let (key, label) = extract_note_label_from_block(&text).unwrap_or_else(|| {
            let s = auto_num.to_string();
            auto_num += 1;
            (s.clone(), s)
        });
        if key.parse::<usize>().ok().is_some_and(|n| n >= auto_num)
            && let Ok(n) = key.parse::<usize>()
        {
            auto_num = n + 1;
        }
        entries.push(FootnoteEntry {
            label,
            normalized_key: key,
            text,
            passage_idx: idx,
        });
    }
    entries
}

fn find_footnote_entry<'a>(notes: &'a [FootnoteEntry], ref_key: &str) -> Option<&'a FootnoteEntry> {
    let norm = normalize_footnote_key(ref_key);
    if norm.is_empty() {
        return None;
    }
    if let Some(exact) = notes.iter().find(|n| n.normalized_key == norm) {
        return Some(exact);
    }
    if let Ok(num) = norm.parse::<usize>()
        && num > 0
        && let Some(entry) = notes.get(num - 1)
    {
        return Some(entry);
    }
    None
}

/// Finds inline footnote marker spans `(start_byte, end_byte, normalized_key)` in a text segment.
fn extract_inline_footnote_refs(segment: &str) -> Vec<(usize, usize, String)> {
    let mut refs = Vec::new();
    let bytes = segment.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'['
            && let Some(rel_end) = segment[i + 1..].find(']')
        {
            let inner = &segment[i + 1..i + 1 + rel_end];
            if is_valid_footnote_inner(inner) {
                let end = i + 1 + rel_end + 1;
                refs.push((i, end, normalize_footnote_key(inner)));
                i = end;
                continue;
            }
        }
        if b == b'^' && i + 1 < bytes.len() {
            let rest = &segment[i + 1..];
            if let Some(inner_rest) = rest.strip_prefix('[')
                && let Some(rel_end) = inner_rest.find(']')
            {
                let inner = &inner_rest[..rel_end];
                if is_valid_footnote_inner(inner) {
                    let end = i + 2 + rel_end + 1;
                    refs.push((i, end, normalize_footnote_key(inner)));
                    i = end;
                    continue;
                }
            }
            let len = rest
                .char_indices()
                .take_while(|&(_, c)| c.is_ascii_alphanumeric() || is_footnote_symbol(c))
                .last()
                .map(|(idx, c)| idx + c.len_utf8())
                .unwrap_or(0);
            if len > 0 {
                let candidate = &rest[..len];
                if is_valid_footnote_inner(candidate) {
                    let end = i + 1 + len;
                    refs.push((i, end, normalize_footnote_key(candidate)));
                    i = end;
                    continue;
                }
            }
        }
        let ch_len = segment[i..].chars().next().map(char::len_utf8).unwrap_or(1);
        i += ch_len;
    }
    refs
}

fn decorate_footnote_text_segment(segment: &str, notes: &[FootnoteEntry]) -> String {
    let refs = extract_inline_footnote_refs(segment);
    if refs.is_empty() {
        return segment.to_string();
    }
    let mut out = String::with_capacity(segment.len() + refs.len() * 88);
    let mut cursor = 0usize;
    for (start, end, key) in refs {
        let raw = &segment[start..end];
        let has_note = find_footnote_entry(notes, &key).is_some();
        let cls = if has_note {
            "footnote-ref-btn"
        } else {
            "footnote-ref-btn is-unresolved"
        };
        let esc_key = escape_html(&key);
        out.push_str(&segment[cursor..start]);
        out.push_str(&format!(
            "<button type=\"button\" class=\"{cls}\" data-fn-ref=\"{esc_key}\" aria-label=\"View footnote {esc_key}\">{raw}</button>"
        ));
        cursor = end;
    }
    out.push_str(&segment[cursor..]);
    out
}

fn decorate_inline_footnote_refs_html(html: &str, notes: &[FootnoteEntry]) -> String {
    let mut out = String::with_capacity(html.len() + 64);
    let mut pos = 0usize;
    let mut inside_button = 0usize;
    let bytes = html.as_bytes();
    while pos < bytes.len() {
        if let Some(rel_lt) = html[pos..].find('<') {
            let text_end = pos + rel_lt;
            if text_end > pos {
                let seg = &html[pos..text_end];
                if inside_button == 0 {
                    out.push_str(&decorate_footnote_text_segment(seg, notes));
                } else {
                    out.push_str(seg);
                }
            }
            if let Some(rel_gt) = html[text_end..].find('>') {
                let tag_end = text_end + rel_gt + 1;
                let tag = &html[text_end..tag_end];
                let lower = tag.to_ascii_lowercase();
                if lower.starts_with("<button") {
                    inside_button += 1;
                } else if lower.starts_with("</button") {
                    inside_button = inside_button.saturating_sub(1);
                }
                // Ensure doc-noteref / epub:type="noteref" anchor links expose data-fn-ref.
                if (lower.contains("doc-noteref") || lower.contains("noteref"))
                    && lower.starts_with("<a ")
                    && !lower.contains("data-fn-ref=")
                {
                    let mut patched = tag[..tag.len() - 1].to_string();
                    patched.push_str(" data-fn-ref=\"auto\">");
                    out.push_str(&patched);
                } else {
                    out.push_str(tag);
                }
                pos = tag_end;
            } else {
                out.push_str(&html[text_end..]);
                break;
            }
        } else {
            let seg = &html[pos..];
            if inside_button == 0 {
                out.push_str(&decorate_footnote_text_segment(seg, notes));
            } else {
                out.push_str(seg);
            }
            break;
        }
    }
    out
}

fn find_closest_footnote_trigger(target: &web_sys::Element) -> Option<(String, web_sys::Element)> {
    let mut cur: Option<web_sys::Element> = Some(target.clone());
    for _ in 0..5 {
        let el = cur?;
        if let Some(key) = el.get_attribute("data-fn-ref") {
            let resolved = if key == "auto" || key.trim().is_empty() {
                normalize_footnote_key(&el.text_content().unwrap_or_default())
            } else {
                normalize_footnote_key(&key)
            };
            return Some((resolved, el));
        }
        let role = el.get_attribute("role").unwrap_or_default();
        let epub_type = el.get_attribute("epub:type").unwrap_or_default();
        if role.eq_ignore_ascii_case("doc-noteref")
            || epub_type.to_ascii_lowercase().contains("noteref")
        {
            let resolved = normalize_footnote_key(&el.text_content().unwrap_or_default());
            return Some((resolved, el));
        }
        if el.tag_name().eq_ignore_ascii_case("a")
            && let Some(parent) = el.parent_element()
            && parent.tag_name().eq_ignore_ascii_case("sup")
        {
            let resolved = normalize_footnote_key(&el.text_content().unwrap_or_default());
            return Some((resolved, el));
        }
        cur = el.parent_element();
    }
    None
}

fn element_rect_bounds(el: &web_sys::Element) -> (f64, f64, f64, f64) {
    if let Ok(func) = Reflect::get(el.as_ref(), &JsValue::from_str("getBoundingClientRect"))
        .and_then(|v| v.dyn_into::<Function>().map_err(Into::into))
        && let Ok(rect) = func.call0(el.as_ref())
    {
        let left = Reflect::get(&rect, &JsValue::from_str("left"))
            .ok()
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        let top = Reflect::get(&rect, &JsValue::from_str("top"))
            .ok()
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        let width = Reflect::get(&rect, &JsValue::from_str("width"))
            .ok()
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        let height = Reflect::get(&rect, &JsValue::from_str("height"))
            .ok()
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        return (left, top, width, height);
    }
    (0.0, 0.0, 0.0, 0.0)
}

fn passage_center_y(article_el: &web_sys::Element, idx: usize) -> Option<f64> {
    let selector = format!("[data-passage-idx=\"{idx}\"]");
    let el = article_el.query_selector(&selector).ok().flatten()?;
    let (_, top, _, height) = element_rect_bounds(&el);
    if height > 0.0 {
        Some((top + height / 2.0).max(40.0))
    } else {
        None
    }
}

fn clamp_fictionary_query(raw: &str) -> String {
    let normalized = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut iter = normalized.chars();
    let count = normalized.chars().count();
    if count <= MAX_FICTIONARY_QUERY_CHARS {
        return normalized;
    }
    let truncated: String = iter.by_ref().take(MAX_FICTIONARY_QUERY_CHARS).collect();
    if let Some(pos) = truncated.rfind(' ')
        && pos >= MAX_FICTIONARY_QUERY_CHARS / 2
    {
        return truncated[..pos].trim().to_string();
    }
    truncated.trim().to_string()
}

fn is_not_found_error(err: &str) -> bool {
    let trimmed = err.trim();
    trimmed.starts_with("HTTP 404") || trimmed.contains("HTTP 404:")
}

fn normalize_block_kind(kind: &str) -> &'static str {
    match kind.trim().to_ascii_lowercase().replace(['-', '_'], "").as_str() {
        "heading" | "title" | "h1" | "h2" | "h3" | "h4" => "heading",
        "equation" | "formula" | "math" => "equation",
        "proof" => "proof",
        "table" => "table",
        "figure" | "image" | "illustration" => "figure",
        "caption" | "figcaption" => "caption",
        "note" | "footnote" | "endnote" | "aside" | "commentary" => "note",
        "reference" | "citation" | "bibliography" => "reference",
        "scenebreak" | "separator" | "hr" | "break" => "scenebreak",
        _ => "paragraph",
    }
}

fn should_use_two_column_paged(layout: ReaderLayoutMode, vertical_rl: bool) -> bool {
    layout == ReaderLayoutMode::Paged && !vertical_rl
}

pub fn effective_spread_columns(
    layout: ReaderLayoutMode,
    vertical_rl: bool,
    viewport: crate::state::ViewportTier,
    wide_3col: bool,
) -> u8 {
    if layout == ReaderLayoutMode::Paged && !vertical_rl {
        if viewport == crate::state::ViewportTier::Ultrawide && wide_3col {
            3
        } else {
            2
        }
    } else {
        1
    }
}

/// Choose the first real story/content chapter when opening a book with no saved position.
/// Skips front-matter boilerplate (cover, title page, copyright, contents, Gutenberg notice, etc.).
pub fn choose_initial_story_chapter(chapters: &[ChapterSummaryDto]) -> usize {
    if chapters.is_empty() {
        return 0;
    }
    const FRONT_MATTER_KEYWORDS: &[&str] = &[
        "opening",
        "cover",
        "title",
        "title page",
        "copyright",
        "contents",
        "table of contents",
        "toc",
        "dedication",
        "epigraph",
        "project gutenberg",
        "millennium fulcrum",
        "front matter",
        "half title",
    ];
    let is_boilerplate = |title: &str| -> bool {
        let lower = title.trim().to_ascii_lowercase();
        FRONT_MATTER_KEYWORDS.iter().any(|kw| lower.contains(kw))
    };
    let is_story_heading = |title: &str| -> bool {
        let lower = title.trim().to_ascii_lowercase();
        lower.starts_with("chapter ")
            || lower.contains("chapter ")
            || lower.starts_with("prologue")
            || lower.contains("prologue")
            || lower.starts_with("part ")
            || lower.contains("part ")
            || lower.starts_with("book ")
            || lower.contains("book ")
    };

    if let Some(ch) = chapters.iter().find(|ch| {
        !is_boilerplate(&ch.title) && (ch.char_count >= 160 || is_story_heading(&ch.title))
    }) {
        return ch.index;
    }
    if let Some(ch) = chapters.iter().find(|ch| ch.char_count >= 160) {
        return ch.index;
    }
    chapters[0].index
}

/// Partition `0..intervals.len()` into contiguous `[start, end)` page slices using a
/// word budget tuned to spread column count and scaled inversely by font size.
pub fn compute_page_slices(
    intervals: &[ReadAlongIntervalDto],
    spread_cols: u8,
    font_size_px: u8,
) -> Vec<(usize, usize)> {
    if intervals.is_empty() {
        return Vec::new();
    }
    let base_words = match spread_cols {
        3 => 580.0_f32,
        2 => 400.0_f32,
        _ => 210.0_f32,
    };
    let scale = (18.0_f32 / font_size_px.max(12) as f32).clamp(0.45, 1.5);
    let budget = (base_words * scale).round().max(1.0) as usize;

    let mut slices = Vec::new();
    let mut start = 0usize;
    let mut words_on_page = 0usize;

    for (i, iv) in intervals.iter().enumerate() {
        let w = count_words(&iv.passage.text).max(1);
        if i > start && words_on_page + w > budget {
            slices.push((start, i));
            start = i;
            words_on_page = w;
        } else {
            words_on_page += w;
        }
    }
    slices.push((start, intervals.len()));
    slices
}

/// Return the page index containing `interval_idx`, clamped to the last valid page.
pub fn page_index_for_interval(slices: &[(usize, usize)], interval_idx: usize) -> usize {
    if slices.is_empty() {
        return 0;
    }
    slices
        .iter()
        .position(|&(start, end)| interval_idx >= start && interval_idx < end)
        .unwrap_or_else(|| slices.len() - 1)
}

fn chapter_content_to_bundle(content: &ChapterContentDto) -> ReadAlongBundleDto {
    let intervals = content
        .blocks
        .iter()
        .map(|b| ReadAlongIntervalDto {
            ms: 0,
            passage: ReadAlongPassageDto {
                keys: vec![format!("ch{}:blk{}", content.index, b.index)],
                chapter: content.title.clone(),
                text: b.text.clone(),
                kind: b.kind.clone(),
                source_start: Some(b.index),
                source_end: Some(b.index + 1),
            },
        })
        .collect();
    ReadAlongBundleDto {
        version: 1,
        edition: "text-only".to_string(),
        digest: "text-only".to_string(),
        duration: 0,
        intervals,
        checksum: String::new(),
    }
}

fn escape_html(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn is_full_passage_highlight(passage_text: &str, anns: &[AnnotationDto]) -> Option<&'static str> {
    let p_norm = passage_text.split_whitespace().collect::<Vec<_>>().join(" ");
    for ann in anns {
        if ann.kind == "bookmark" {
            continue;
        }
        let q = ann.quote.trim();
        if q.is_empty() {
            return Some(normalize_annotation_color(&ann.color));
        }
        let q_norm = q.split_whitespace().collect::<Vec<_>>().join(" ");
        if !p_norm.is_empty() && q_norm == p_norm {
            return Some(normalize_annotation_color(&ann.color));
        }
    }
    None
}

fn apply_inline_highlights_html(html: &str, anns: &[AnnotationDto]) -> String {
    let mut needles: Vec<(String, &'static str)> = Vec::new();
    for ann in anns {
        if ann.kind == "bookmark" {
            continue;
        }
        let q = ann.quote.trim();
        if q.is_empty() {
            continue;
        }
        let col = normalize_annotation_color(&ann.color);
        let escaped = escape_html(q);
        if !escaped.is_empty() && !needles.iter().any(|(n, _)| n == &escaped) {
            needles.push((escaped, col));
        }
    }
    if needles.is_empty() {
        return html.to_string();
    }
    // Highlight only inside text segments outside HTML tags so ruby/rt/rp tags remain intact.
    let mut out = String::with_capacity(html.len() + 32 * needles.len());
    let mut pos = 0usize;
    let bytes = html.as_bytes();
    while pos < bytes.len() {
        if let Some(rel_lt) = html[pos..].find('<') {
            let text_end = pos + rel_lt;
            if text_end > pos {
                out.push_str(&highlight_text_segment(&html[pos..text_end], &needles));
            }
            if let Some(rel_gt) = html[text_end..].find('>') {
                let tag_end = text_end + rel_gt + 1;
                out.push_str(&html[text_end..tag_end]);
                pos = tag_end;
            } else {
                out.push_str(&html[text_end..]);
                break;
            }
        } else {
            out.push_str(&highlight_text_segment(&html[pos..], &needles));
            break;
        }
    }
    out
}

fn highlight_text_segment(segment: &str, needles: &[(String, &'static str)]) -> String {
    let mut ranges: Vec<(usize, usize, &'static str)> = Vec::new();
    let seg_lower = segment.to_ascii_lowercase();
    for (needle, col) in needles {
        let found = segment.find(needle.as_str()).map(|s| (s, s + needle.len())).or_else(|| {
            let n_lower = needle.to_ascii_lowercase();
            let s = seg_lower.find(&n_lower)?;
            if segment.is_char_boundary(s) && segment.is_char_boundary(s + needle.len()) {
                Some((s, s + needle.len()))
            } else {
                None
            }
        });
        if let Some((start, end)) = found
            && start < end
            && !ranges.iter().any(|&(a, b, _)| start < b && end > a)
        {
            ranges.push((start, end, *col));
        }
    }
    if ranges.is_empty() {
        return segment.to_string();
    }
    ranges.sort_by_key(|&(start, _, _)| start);
    let mut out = String::with_capacity(segment.len() + ranges.len() * 32);
    let mut cursor = 0usize;
    for (start, end, col) in ranges {
        out.push_str(&segment[cursor..start]);
        out.push_str(&format!("<mark class=\"hl-{col}\">"));
        out.push_str(&segment[start..end]);
        out.push_str("</mark>");
        cursor = end;
    }
    out.push_str(&segment[cursor..]);
    out
}

async fn fetch_chapter_content(
    url: String,
    token: Option<String>,
    use_include_creds: bool,
) -> Result<ChapterContentDto, String> {
    let creds = if use_include_creds {
        RequestCredentials::Include
    } else {
        RequestCredentials::SameOrigin
    };
    let mut req = Request::get(&url).credentials(creds);
    if let Some(tok) = token.filter(|t| !t.trim().is_empty()) {
        req = req.header("Authorization", &format!("Bearer {tok}"));
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("Network error: {e}"))?;
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| format!("Failed reading response body: {e}"))?;
    if (200..300).contains(&status) {
        serde_json::from_str::<ChapterContentDto>(&text)
            .map_err(|e| format!("Invalid chapter JSON ({status}): {e}"))
    } else if let Ok(err) = serde_json::from_str::<ErrorResponse>(&text) {
        Err(format!("HTTP {status}: {}", err.error))
    } else if text.trim().is_empty() {
        Err(format!("HTTP {status}"))
    } else {
        Err(format!("HTTP {status}: {text}"))
    }
}

fn focus_element_by_id(id: &str) {
    if let Some(doc) = web_sys::window().and_then(|w| w.document())
        && let Some(el) = doc.get_element_by_id(id)
        && let Ok(html_el) = el.dyn_into::<web_sys::HtmlElement>()
    {
        let _ = html_el.focus();
    }
}

fn scroll_passage_into_view(article_el: &web_sys::Element, idx: usize) {
    let selector = format!("[data-passage-idx=\"{idx}\"]");
    if let Ok(Some(el)) = article_el.query_selector(&selector) {
        let opts = Object::new();
        let _ = Reflect::set(&opts, &JsValue::from_str("block"), &JsValue::from_str("center"));
        let _ = Reflect::set(&opts, &JsValue::from_str("behavior"), &JsValue::from_str("instant"));
        if let Ok(func) = Reflect::get(el.as_ref(), &JsValue::from_str("scrollIntoView"))
            .and_then(|v| v.dyn_into::<Function>().map_err(Into::into))
        {
            let _ = func.call1(el.as_ref(), &opts);
        } else {
            el.scroll_into_view();
        }
    }
}

fn detect_visible_passage_idx(article_el: &web_sys::Element, fallback: usize) -> usize {
    let Ok(qsa_val) = Reflect::get(article_el.as_ref(), &JsValue::from_str("querySelectorAll"))
    else {
        return fallback;
    };
    let Ok(qsa_fn) = qsa_val.dyn_into::<Function>() else {
        return fallback;
    };
    let Ok(list) = qsa_fn.call1(article_el.as_ref(), &JsValue::from_str("[data-passage-idx]"))
    else {
        return fallback;
    };
    let len = Reflect::get(&list, &JsValue::from_str("length"))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0) as u32;
    let item_fn = Reflect::get(&list, &JsValue::from_str("item"))
        .ok()
        .and_then(|v| v.dyn_into::<Function>().ok());
    let Some(item_fn) = item_fn else {
        return fallback;
    };
    for i in 0..len {
        let Ok(node) = item_fn.call1(&list, &JsValue::from_f64(i as f64)) else {
            continue;
        };
        let Ok(el) = node.dyn_into::<web_sys::Element>() else {
            continue;
        };
        let rect_ok = Reflect::get(el.as_ref(), &JsValue::from_str("getBoundingClientRect"))
            .ok()
            .and_then(|v| v.dyn_into::<Function>().ok())
            .and_then(|f| f.call0(el.as_ref()).ok())
            .and_then(|rect| {
                Reflect::get(&rect, &JsValue::from_str("bottom"))
                    .ok()
                    .and_then(|v| v.as_f64())
            })
            .is_some_and(|bottom| bottom >= 96.0);
        if rect_ok
            && let Some(raw) = el.get_attribute("data-passage-idx")
            && let Ok(idx) = raw.parse::<usize>()
        {
            return idx;
        }
    }
    fallback
}

fn exit_browser_fullscreen_if_active() {
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    let active = Reflect::get(doc.as_ref(), &JsValue::from_str("fullscreenElement"))
        .ok()
        .is_some_and(|v| !v.is_null() && !v.is_undefined());
    if active
        && let Ok(exit_fn) = Reflect::get(doc.as_ref(), &JsValue::from_str("exitFullscreen"))
            .and_then(|v| v.dyn_into::<Function>().map_err(Into::into))
    {
        let _ = exit_fn.call0(doc.as_ref());
    }
}

/// UI color labels for the text-selection floating toolbar mapped to canonical annotation colors.
const SELECTION_HIGHLIGHT_COLORS: &[(&str, &str, &str)] = &[
    ("gold", "Yellow", "yellow"),
    ("mint", "Mint", "green"),
    ("sky", "Sky", "blue"),
    ("rose", "Rose", "pink"),
];

#[derive(Debug, Clone, Copy, PartialEq)]
struct PopoverAnchor {
    left_px: f64,
    top_px: f64,
    caret_left_px: f64,
    placed_below: bool,
    max_width_px: f64,
}

#[derive(Debug, Clone, PartialEq)]
struct SelectionPopoverState {
    text: String,
    passage_idx: usize,
    anchor: PopoverAnchor,
}

fn normalize_selection_text(raw: &str) -> Option<String> {
    let normalized = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() {
        None
    } else {
        Some(normalized)
    }
}

fn format_quote_citation(quote: &str, title: &str, author: &str) -> String {
    let q = quote.split_whitespace().collect::<Vec<_>>().join(" ");
    let t = title.trim();
    let a = author.trim();
    match (t.is_empty(), a.is_empty()) {
        (false, false) => format!("\"{q}\" — {t}, {a}"),
        (false, true) => format!("\"{q}\" — {t}"),
        (true, false) => format!("\"{q}\" — {a}"),
        (true, true) => format!("\"{q}\""),
    }
}

#[allow(clippy::too_many_arguments)]
fn clamp_selection_popover_in_bounds(
    rect_left: f64,
    rect_top: f64,
    rect_width: f64,
    rect_height: f64,
    viewport_width: f64,
    viewport_height: f64,
    popover_width: f64,
    popover_height: f64,
    bounds_left: f64,
    bounds_right: f64,
) -> PopoverAnchor {
    let vw = if viewport_width.is_finite() && viewport_width > 0.0 {
        viewport_width
    } else {
        1024.0
    };
    let vh = if viewport_height.is_finite() && viewport_height > 0.0 {
        viewport_height
    } else {
        768.0
    };
    let safe_left = if bounds_left.is_finite() {
        bounds_left.max(POPOVER_MARGIN_PX).min((vw - POPOVER_MARGIN_PX).max(POPOVER_MARGIN_PX))
    } else {
        POPOVER_MARGIN_PX
    };
    let safe_right = if bounds_right.is_finite() && bounds_right > safe_left {
        bounds_right.min(vw - POPOVER_MARGIN_PX).max(safe_left)
    } else {
        (vw - POPOVER_MARGIN_PX).max(safe_left)
    };
    let avail_w = (safe_right - safe_left).max(160.0).min((vw - 2.0 * POPOVER_MARGIN_PX).max(160.0));
    let max_width_px = avail_w;
    let pw = if popover_width.is_finite() && popover_width > 0.0 {
        popover_width.min(max_width_px)
    } else {
        POPOVER_DEFAULT_WIDTH_PX.min(max_width_px)
    };
    let ph = if popover_height.is_finite() && popover_height > 0.0 {
        popover_height.min((vh - 2.0 * POPOVER_MARGIN_PX).max(40.0))
    } else {
        POPOVER_DEFAULT_HEIGHT_PX
    };
    let rw = if rect_width.is_finite() && rect_width > 0.0 {
        rect_width
    } else {
        0.0
    };
    let rh = if rect_height.is_finite() && rect_height > 0.0 {
        rect_height
    } else {
        0.0
    };
    let rl = if rect_left.is_finite() {
        rect_left
    } else {
        (safe_left + safe_right) / 2.0
    };
    let rt = if rect_top.is_finite() {
        rect_top
    } else {
        POPOVER_MARGIN_PX
    };

    let sel_center_x = rl + rw / 2.0;
    let desired_left = sel_center_x - pw / 2.0;
    let min_left = safe_left;
    let max_left = (safe_right - pw).max(min_left);
    let left_px = desired_left.clamp(min_left, max_left);

    let caret_pad = 18.0_f64.min(pw / 2.0);
    let caret_left_px = (sel_center_x - left_px).clamp(caret_pad, (pw - caret_pad).max(caret_pad));

    let above_top = rt - ph - POPOVER_GAP_PX;
    let max_top = (vh - ph - POPOVER_MARGIN_PX).max(POPOVER_MARGIN_PX);
    let (top_px, placed_below) = if above_top >= POPOVER_MARGIN_PX {
        (above_top.min(max_top), false)
    } else {
        let below_top = rt + rh + POPOVER_GAP_PX;
        (below_top.clamp(POPOVER_MARGIN_PX, max_top), true)
    };

    PopoverAnchor {
        left_px,
        top_px,
        caret_left_px,
        placed_below,
        max_width_px,
    }
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn clamp_selection_popover(
    rect_left: f64,
    rect_top: f64,
    rect_width: f64,
    rect_height: f64,
    viewport_width: f64,
    viewport_height: f64,
    popover_width: f64,
    popover_height: f64,
) -> PopoverAnchor {
    clamp_selection_popover_in_bounds(
        rect_left,
        rect_top,
        rect_width,
        rect_height,
        viewport_width,
        viewport_height,
        popover_width,
        popover_height,
        0.0,
        viewport_width,
    )
}

fn clear_window_selection() {
    let Some(win) = web_sys::window() else {
        return;
    };
    if let Ok(get_sel) = Reflect::get(win.as_ref(), &JsValue::from_str("getSelection"))
        && let Ok(func) = get_sel.dyn_into::<Function>()
        && let Ok(sel) = func.call0(win.as_ref())
        && !sel.is_null()
        && !sel.is_undefined()
        && let Ok(remove_all) = Reflect::get(&sel, &JsValue::from_str("removeAllRanges"))
        && let Ok(rm_fn) = remove_all.dyn_into::<Function>()
    {
        let _ = rm_fn.call0(&sel);
    }
}

fn has_non_empty_selection() -> bool {
    let Some(win) = web_sys::window() else {
        return false;
    };
    let Ok(get_sel) = Reflect::get(win.as_ref(), &JsValue::from_str("getSelection")) else {
        return false;
    };
    let Ok(func) = get_sel.dyn_into::<Function>() else {
        return false;
    };
    let Ok(sel) = func.call0(win.as_ref()) else {
        return false;
    };
    if sel.is_null() || sel.is_undefined() {
        return false;
    }
    let collapsed = Reflect::get(&sel, &JsValue::from_str("isCollapsed"))
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    if collapsed {
        return false;
    }
    let Ok(to_str) = Reflect::get(&sel, &JsValue::from_str("toString")) else {
        return false;
    };
    let Ok(str_fn) = to_str.dyn_into::<Function>() else {
        return false;
    };
    str_fn
        .call0(&sel)
        .ok()
        .and_then(|v| v.as_string())
        .and_then(|s| normalize_selection_text(&s))
        .is_some()
}

fn js_element_contains(container: &web_sys::Element, node: &JsValue) -> bool {
    if node.is_null() || node.is_undefined() {
        return false;
    }
    if let Ok(contains_val) = Reflect::get(container.as_ref(), &JsValue::from_str("contains"))
        && let Ok(contains_fn) = contains_val.dyn_into::<Function>()
    {
        return contains_fn
            .call1(container.as_ref(), node)
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
    }
    false
}

fn js_node_is_editable(node: &JsValue) -> bool {
    let mut current = node.clone();
    for _ in 0..8 {
        if current.is_null() || current.is_undefined() {
            return false;
        }
        if let Some(el) = current.dyn_ref::<web_sys::HtmlElement>() {
            let ce = el.get_attribute("contenteditable");
            if el.is_content_editable() || is_editable_tag_or_attr(&el.tag_name(), ce.as_deref()) {
                return true;
            }
        }
        match Reflect::get(&current, &JsValue::from_str("parentElement")) {
            Ok(parent) => current = parent,
            Err(_) => return false,
        }
    }
    false
}

fn js_node_passage_idx(container: &web_sys::Element, node: &JsValue) -> Option<usize> {
    let mut current = node.clone();
    for _ in 0..16 {
        if current.is_null() || current.is_undefined() {
            return None;
        }
        if let Some(el) = current.dyn_ref::<web_sys::Element>() {
            if let Some(raw) = el.get_attribute("data-passage-idx")
                && let Ok(idx) = raw.parse::<usize>()
            {
                return Some(idx);
            }
            if el.is_same_node(Some(container)) {
                return None;
            }
        }
        current = Reflect::get(&current, &JsValue::from_str("parentNode")).ok()?;
    }
    None
}

fn inspect_reader_selection(
    article_el: &web_sys::Element,
    popover_el: Option<&web_sys::Element>,
    fallback_idx: usize,
) -> Option<SelectionPopoverState> {
    let win = web_sys::window()?;
    let get_sel = Reflect::get(win.as_ref(), &JsValue::from_str("getSelection")).ok()?;
    let get_sel_fn = get_sel.dyn_into::<Function>().ok()?;
    let sel = get_sel_fn.call0(win.as_ref()).ok()?;
    if sel.is_null() || sel.is_undefined() {
        return None;
    }

    let is_collapsed = Reflect::get(&sel, &JsValue::from_str("isCollapsed"))
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    if is_collapsed {
        return None;
    }

    let range_count = Reflect::get(&sel, &JsValue::from_str("rangeCount"))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0) as u32;
    if range_count == 0 {
        return None;
    }

    let raw_text = Reflect::get(&sel, &JsValue::from_str("toString"))
        .ok()
        .and_then(|v| v.dyn_into::<Function>().ok())
        .and_then(|f| f.call0(&sel).ok())
        .and_then(|v| v.as_string())?;
    let text = normalize_selection_text(&raw_text)?;

    let range = Reflect::get(&sel, &JsValue::from_str("getRangeAt"))
        .ok()
        .and_then(|v| v.dyn_into::<Function>().ok())
        .and_then(|f| f.call1(&sel, &JsValue::from_f64(0.0)).ok())?;
    if range.is_null() || range.is_undefined() {
        return None;
    }

    let common = Reflect::get(&range, &JsValue::from_str("commonAncestorContainer")).ok()?;
    let start_container = Reflect::get(&range, &JsValue::from_str("startContainer"))
        .ok()
        .unwrap_or_else(|| common.clone());
    if !js_element_contains(article_el, &common)
        && !js_element_contains(article_el, &start_container)
    {
        return None;
    }
    if js_node_is_editable(&common) || js_node_is_editable(&start_container) {
        return None;
    }

    let rect = Reflect::get(&range, &JsValue::from_str("getBoundingClientRect"))
        .ok()
        .and_then(|v| v.dyn_into::<Function>().ok())
        .and_then(|f| f.call0(&range).ok())?;
    let rect_left = Reflect::get(&rect, &JsValue::from_str("left"))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let rect_top = Reflect::get(&rect, &JsValue::from_str("top"))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let rect_width = Reflect::get(&rect, &JsValue::from_str("width"))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let rect_height = Reflect::get(&rect, &JsValue::from_str("height"))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    if rect_width <= 0.0 && rect_height <= 0.0 {
        return None;
    }

    let vw = win
        .inner_width()
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(1024.0);
    let vh = win
        .inner_height()
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(768.0);

    let (est_w, est_h) = if let Some(el) = popover_el {
        if let Ok(pr) = Reflect::get(el.as_ref(), &JsValue::from_str("getBoundingClientRect"))
            .and_then(|v| v.dyn_into::<Function>().map_err(Into::into))
            .and_then(|f| f.call0(el.as_ref()))
        {
            let w = Reflect::get(&pr, &JsValue::from_str("width"))
                .ok()
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            let h = Reflect::get(&pr, &JsValue::from_str("height"))
                .ok()
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            if w > 40.0 && h > 20.0 {
                (w, h)
            } else {
                (
                    POPOVER_DEFAULT_WIDTH_PX,
                    if vw < 560.0 {
                        88.0
                    } else {
                        POPOVER_DEFAULT_HEIGHT_PX
                    },
                )
            }
        } else {
            (
                POPOVER_DEFAULT_WIDTH_PX,
                if vw < 560.0 {
                    88.0
                } else {
                    POPOVER_DEFAULT_HEIGHT_PX
                },
            )
        }
    } else {
        (
            POPOVER_DEFAULT_WIDTH_PX,
            if vw < 560.0 {
                88.0
            } else {
                POPOVER_DEFAULT_HEIGHT_PX
            },
        )
    };

    let (bounds_left, bounds_right) = Reflect::get(
        article_el.as_ref(),
        &JsValue::from_str("getBoundingClientRect"),
    )
    .ok()
    .and_then(|v| v.dyn_into::<Function>().ok())
    .and_then(|f| f.call0(article_el.as_ref()).ok())
    .map(|ar| {
        let l = Reflect::get(&ar, &JsValue::from_str("left"))
            .ok()
            .and_then(|v| v.as_f64())
            .unwrap_or(POPOVER_MARGIN_PX);
        let r = Reflect::get(&ar, &JsValue::from_str("right"))
            .ok()
            .and_then(|v| v.as_f64())
            .unwrap_or(vw - POPOVER_MARGIN_PX);
        (l, r)
    })
    .unwrap_or((POPOVER_MARGIN_PX, vw - POPOVER_MARGIN_PX));

    let anchor = clamp_selection_popover_in_bounds(
        rect_left,
        rect_top,
        rect_width,
        rect_height,
        vw,
        vh,
        est_w,
        est_h,
        bounds_left,
        bounds_right,
    );
    let passage_idx = js_node_passage_idx(article_el, &start_container)
        .or_else(|| js_node_passage_idx(article_el, &common))
        .unwrap_or(fallback_idx);

    Some(SelectionPopoverState {
        text,
        passage_idx,
        anchor,
    })
}

fn default_column_width_px() -> u32 {
    780
}

fn default_page_margin_px() -> u8 {
    40
}

fn default_paragraph_spacing_em() -> f32 {
    DEFAULT_PARAGRAPH_SPACING_EM
}

fn default_letter_spacing_em() -> f32 {
    DEFAULT_LETTER_SPACING_EM
}

fn default_auto_scroll_speed() -> u16 {
    DEFAULT_AUTO_SCROLL_SPEED
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HighlightStyle {
    #[default]
    Solid,
    Underline,
    Squiggly,
    Outline,
}

impl HighlightStyle {
    const ALL: &'static [Self] = &[
        Self::Solid,
        Self::Underline,
        Self::Squiggly,
        Self::Outline,
    ];

    fn css_class(self) -> &'static str {
        match self {
            Self::Solid => "hl-style-solid",
            Self::Underline => "hl-style-underline",
            Self::Squiggly => "hl-style-squiggly",
            Self::Outline => "hl-style-outline",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Solid => "Solid",
            Self::Underline => "Underline",
            Self::Squiggly => "Squiggly",
            Self::Outline => "Outline",
        }
    }
}

fn clamp_auto_scroll_speed(px_per_sec: u16) -> u16 {
    px_per_sec.clamp(MIN_AUTO_SCROLL_SPEED, MAX_AUTO_SCROLL_SPEED)
}

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ReaderLayoutExtra {
    #[serde(default = "default_column_width_px")]
    pub column_width_px: u32,
    #[serde(default = "default_page_margin_px")]
    pub page_margin_px: u8,
    #[serde(default = "default_paragraph_spacing_em")]
    pub paragraph_spacing_em: f32,
    #[serde(default = "default_letter_spacing_em")]
    pub letter_spacing_em: f32,
    #[serde(default)]
    pub text_align: ReaderTextAlign,
    #[serde(default)]
    pub drop_caps: bool,
    #[serde(default)]
    pub focus_ruler: bool,
    #[serde(default)]
    pub reference_mode: bool,
    #[serde(default)]
    pub highlight_style: HighlightStyle,
    #[serde(default = "default_auto_scroll_speed")]
    pub auto_scroll_speed_px: u16,
    #[serde(default)]
    pub warmth_pct: u8,
    #[serde(default)]
    pub wide_3col_spread: bool,
    #[serde(default)]
    pub left_handed_taps: bool,
}

impl Default for ReaderLayoutExtra {
    fn default() -> Self {
        Self {
            column_width_px: default_column_width_px(),
            page_margin_px: default_page_margin_px(),
            paragraph_spacing_em: default_paragraph_spacing_em(),
            letter_spacing_em: default_letter_spacing_em(),
            text_align: ReaderTextAlign::Left,
            drop_caps: false,
            focus_ruler: false,
            reference_mode: false,
            highlight_style: HighlightStyle::Solid,
            auto_scroll_speed_px: DEFAULT_AUTO_SCROLL_SPEED,
            warmth_pct: 0,
            wide_3col_spread: false,
            left_handed_taps: false,
        }
    }
}

impl ReaderLayoutExtra {
    fn sanitized(mut self) -> Self {
        let max_col = if self.wide_3col_spread {
            MAX_COLUMN_WIDTH_3COL_PX
        } else {
            MAX_COLUMN_WIDTH_PX
        };
        self.column_width_px = self.column_width_px.clamp(MIN_COLUMN_WIDTH_PX, max_col);
        self.page_margin_px = clamp_page_margin_px(self.page_margin_px);
        self.paragraph_spacing_em = clamp_paragraph_spacing_em(self.paragraph_spacing_em);
        self.letter_spacing_em = clamp_letter_spacing_em(self.letter_spacing_em);
        self.auto_scroll_speed_px = clamp_auto_scroll_speed(self.auto_scroll_speed_px);
        self.warmth_pct = clamp_warmth_pct(self.warmth_pct);
        self
    }
}

// ---------------------------------------------------------------------------
// Custom User CSS sanitization & scoping (Feature 1)
// ---------------------------------------------------------------------------

fn strip_css_comments(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            out.push(' ');
        } else {
            let ch = raw[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn validate_user_css(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.len() > MAX_USER_CSS_LEN {
        return Err(format!(
            "Custom CSS exceeds maximum size of {MAX_USER_CSS_LEN} bytes."
        ));
    }
    let lowered = strip_css_comments(trimmed).to_ascii_lowercase();
    let compact: String = lowered.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    if compact.contains("@import") {
        return Err("Rejected: @import rules are not allowed in custom reader CSS.".to_string());
    }
    if compact.contains("javascript:") {
        return Err("Rejected: javascript: URLs are not allowed in custom reader CSS.".to_string());
    }
    if compact.contains("vbscript:") {
        return Err("Rejected: vbscript: URLs are not allowed in custom reader CSS.".to_string());
    }
    if compact.contains("expression(") {
        return Err("Rejected: expression() is not allowed in custom reader CSS.".to_string());
    }
    if compact.contains("</style") {
        return Err("Rejected: </style tags are not allowed in custom reader CSS.".to_string());
    }
    if compact.contains("-moz-binding") || compact.contains("behavior:") {
        return Err("Rejected: unsafe browser binding directive in custom reader CSS.".to_string());
    }
    Ok(trimmed.to_string())
}

fn scope_selector_list(selector_list: &str) -> String {
    selector_list
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|sel| {
            let lower = sel.to_ascii_lowercase();
            if lower == "html" || lower == "body" || lower == ":root" {
                ".reader-paper".to_string()
            } else if sel.starts_with(".reader-paper") {
                sel.to_string()
            } else {
                format!(".reader-paper {sel}")
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn scope_user_css_blocks(css: &str) -> String {
    let mut out = String::new();
    let mut rest = css.trim();
    while !rest.is_empty() {
        let Some(open_idx) = rest.find('{') else {
            break;
        };
        let header = rest[..open_idx].trim();
        let after_open = &rest[open_idx + 1..];
        let mut depth = 1usize;
        let mut close_idx = None;
        for (idx, ch) in after_open.char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        close_idx = Some(idx);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(c_idx) = close_idx else {
            break;
        };
        let body = after_open[..c_idx].trim();
        if !header.is_empty() && !body.is_empty() {
            let lower_h = header.to_ascii_lowercase();
            if lower_h.starts_with("@media") || lower_h.starts_with("@supports") {
                let inner = scope_user_css_blocks(body);
                if !inner.is_empty() {
                    out.push_str(&format!("{header} {{ {inner} }}\n"));
                }
            } else if lower_h.starts_with('@') {
                // Skip arbitrary at-rules (e.g. @font-face / @import / @charset) for strict scoping.
            } else {
                let scoped = scope_selector_list(header);
                if !scoped.is_empty() {
                    out.push_str(&format!("{scoped} {{ {body} }}\n"));
                }
            }
        }
        rest = after_open[c_idx + 1..].trim();
    }
    out
}

fn scope_user_css_to_paper(raw: &str) -> Result<String, String> {
    let validated = validate_user_css(raw)?;
    if validated.is_empty() {
        return Ok(String::new());
    }
    let stripped = strip_css_comments(&validated);
    let trimmed = stripped.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if !trimmed.contains('{') {
        return Ok(format!(".reader-paper {{ {trimmed} }}"));
    }
    Ok(scope_user_css_blocks(trimmed).trim().to_string())
}

fn apply_user_css_dom(scoped_css: &str) {
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    if let Some(existing) = doc.get_element_by_id("reader-user-css") {
        if scoped_css.is_empty() {
            existing.remove();
        } else {
            existing.set_text_content(Some(scoped_css));
        }
        return;
    }
    if scoped_css.is_empty() {
        return;
    }
    if let Some(head) = doc.head()
        && let Ok(style_el) = doc.create_element("style")
    {
        let _ = style_el.set_attribute("id", "reader-user-css");
        style_el.set_text_content(Some(scoped_css));
        let _ = head.append_child(&style_el);
    }
}

// ---------------------------------------------------------------------------
// 6-Slot Header & Footer Templates (Feature 2)
// ---------------------------------------------------------------------------

fn default_hf_top_left() -> String {
    "{title}".to_string()
}

fn default_hf_top_right() -> String {
    "{chapter}".to_string()
}

fn default_hf_bottom_left() -> String {
    "{page}/{pages}".to_string()
}

fn default_hf_bottom_right() -> String {
    "{percent} · {time_left}".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct ReaderHeaderFooterTemplates {
    #[serde(default = "default_hf_top_left")]
    top_left: String,
    #[serde(default)]
    top_center: String,
    #[serde(default = "default_hf_top_right")]
    top_right: String,
    #[serde(default = "default_hf_bottom_left")]
    bottom_left: String,
    #[serde(default)]
    bottom_center: String,
    #[serde(default = "default_hf_bottom_right")]
    bottom_right: String,
}

impl Default for ReaderHeaderFooterTemplates {
    fn default() -> Self {
        Self {
            top_left: default_hf_top_left(),
            top_center: String::new(),
            top_right: default_hf_top_right(),
            bottom_left: default_hf_bottom_left(),
            bottom_center: String::new(),
            bottom_right: default_hf_bottom_right(),
        }
    }
}

struct HfTemplateContext<'a> {
    title: &'a str,
    author: &'a str,
    chapter: &'a str,
    page: usize,
    pages: usize,
    percent: f64,
    time_left: &'a str,
    clock: &'a str,
}

fn expand_hf_template(template: &str, ctx: &HfTemplateContext<'_>) -> String {
    if template.trim().is_empty() {
        return String::new();
    }
    let pct_str = format!("{:.0}%", ctx.percent.clamp(0.0, 100.0));
    let page_str = ctx.page.max(1).to_string();
    let pages_str = ctx.pages.max(1).to_string();
    template
        .replace("{title}", ctx.title)
        .replace("{author}", ctx.author)
        .replace("{chapter}", ctx.chapter)
        .replace("{page}", &page_str)
        .replace("{pages}", &pages_str)
        .replace("{percent}", &pct_str)
        .replace("{time_left}", ctx.time_left)
        .replace("{clock}", ctx.clock)
        .trim()
        .to_string()
}

fn current_clock_hh_mm() -> String {
    let date = js_sys::Date::new_0();
    format!("{:02}:{:02}", date.get_hours(), date.get_minutes())
}

// ---------------------------------------------------------------------------
// Reference Mode citation formatting (Feature 6)
// ---------------------------------------------------------------------------

fn format_ref_badge(chapter_idx: usize, passage_idx: usize) -> String {
    format!("{}.{}", chapter_idx + 1, passage_idx + 1)
}

fn format_ref_citation(title: &str, chapter_idx: usize, passage_idx: usize) -> String {
    let clean_title = title.trim();
    if clean_title.is_empty() {
        format!("Ch. {}, §{}", chapter_idx + 1, passage_idx + 1)
    } else {
        format!("{clean_title}, Ch. {}, §{}", chapter_idx + 1, passage_idx + 1)
    }
}

// ---------------------------------------------------------------------------
// Back / Forward Jump History Stack (Feature 7)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct JumpLocation {
    chapter_index: usize,
    passage_idx: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct JumpHistory {
    entries: Vec<JumpLocation>,
    cursor: Option<usize>,
    max_len: usize,
}

impl JumpHistory {
    fn new(max_len: usize) -> Self {
        Self {
            entries: Vec::new(),
            cursor: None,
            max_len: max_len.max(2),
        }
    }

    fn push_jump(&mut self, from: JumpLocation, to: JumpLocation) {
        if from == to {
            return;
        }
        match self.cursor {
            None => {
                self.entries.push(from);
                self.entries.push(to);
                self.cursor = Some(1);
            }
            Some(c) => {
                if c + 1 < self.entries.len() {
                    self.entries.truncate(c + 1);
                }
                if self.entries.last().copied() != Some(from) {
                    self.entries.push(from);
                }
                if self.entries.last().copied() != Some(to) {
                    self.entries.push(to);
                }
                if self.entries.len() > self.max_len {
                    let overflow = self.entries.len() - self.max_len;
                    self.entries.drain(0..overflow);
                }
                self.cursor = self.entries.len().checked_sub(1);
            }
        }
    }

    fn can_go_back(&self) -> bool {
        matches!(self.cursor, Some(c) if c > 0)
    }

    fn can_go_forward(&self) -> bool {
        matches!(self.cursor, Some(c) if c + 1 < self.entries.len())
    }

    fn go_back(&mut self) -> Option<JumpLocation> {
        let c = self.cursor?;
        if c == 0 {
            return None;
        }
        let next = c - 1;
        self.cursor = Some(next);
        self.entries.get(next).copied()
    }

    fn go_forward(&mut self) -> Option<JumpLocation> {
        let c = self.cursor?;
        if c + 1 >= self.entries.len() {
            return None;
        }
        let next = c + 1;
        self.cursor = Some(next);
        self.entries.get(next).copied()
    }
}

// ---------------------------------------------------------------------------
// In-Reader AI Discuss & Multi-Source Lookup DTOs (Features 3 & 4)
// Exact match to `crates/calibre-server/src/research_api.rs` and `calibre-studio/src/discuss.rs`
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct DiscussMessageDto {
    role: String,
    content: String,
}

#[derive(Debug, Clone, serde::Serialize)]
struct DiscussBookHttpRequestDto {
    question: String,
    chapter_index: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_chapter: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    selected_passage: Option<String>,
    history: Vec<DiscussMessageDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    spoiler_safe: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
struct DiscussBookHttpResponseDto {
    #[allow(dead_code)]
    book_id: i64,
    #[allow(dead_code)]
    chapter_index: usize,
    max_chapter: usize,
    chapters_included: usize,
    answer: String,
    model: String,
    spoiler_safe: bool,
    latency_ms: u64,
    fallback_used: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
struct LookupEntryDto {
    term: String,
    category: String,
    part_of_speech: String,
    definition: String,
    #[serde(default)]
    example: Option<String>,
    source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
struct LookupExternalLinkDto {
    source: String,
    label: String,
    url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
struct LookupResponseDto {
    query: String,
    #[allow(dead_code)]
    normalized_query: String,
    source: String,
    lang: String,
    offline: bool,
    definitions: Vec<LookupEntryDto>,
    external_links: Vec<LookupExternalLinkDto>,
    note: String,
}

fn percent_encode_query(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.as_bytes() {
        match *byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char);
            }
            b' ' => out.push_str("%20"),
            b => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn is_safe_external_url(url: &str) -> bool {
    let trimmed = url.trim();
    trimmed.starts_with("https://") || trimmed.starts_with("http://")
}

async fn post_book_discuss(
    url: String,
    token: Option<String>,
    use_include_creds: bool,
    payload: &DiscussBookHttpRequestDto,
) -> Result<DiscussBookHttpResponseDto, String> {
    let creds = if use_include_creds {
        RequestCredentials::Include
    } else {
        RequestCredentials::SameOrigin
    };
    let mut req = Request::post(&url).credentials(creds);
    if let Some(tok) = token.filter(|t| !t.trim().is_empty()) {
        req = req.header("Authorization", &format!("Bearer {tok}"));
    }
    let req = req
        .json(payload)
        .map_err(|e| format!("Failed serializing discuss request: {e}"))?;
    let resp = req
        .send()
        .await
        .map_err(|e| format!("Network error: {e}"))?;
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| format!("Failed reading discuss response: {e}"))?;
    if (200..300).contains(&status) {
        serde_json::from_str::<DiscussBookHttpResponseDto>(&text)
            .map_err(|e| format!("Invalid discuss JSON ({status}): {e}"))
    } else if let Ok(err) = serde_json::from_str::<ErrorResponse>(&text) {
        Err(format!("HTTP {status}: {}", err.error))
    } else if text.trim().is_empty() {
        Err(format!("HTTP {status}"))
    } else {
        Err(format!("HTTP {status}: {text}"))
    }
}

async fn fetch_lookup(
    url: String,
    token: Option<String>,
    use_include_creds: bool,
) -> Result<LookupResponseDto, String> {
    let creds = if use_include_creds {
        RequestCredentials::Include
    } else {
        RequestCredentials::SameOrigin
    };
    let mut req = Request::get(&url).credentials(creds);
    if let Some(tok) = token.filter(|t| !t.trim().is_empty()) {
        req = req.header("Authorization", &format!("Bearer {tok}"));
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("Network error: {e}"))?;
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| format!("Failed reading lookup response: {e}"))?;
    if (200..300).contains(&status) {
        serde_json::from_str::<LookupResponseDto>(&text)
            .map_err(|e| format!("Invalid lookup JSON ({status}): {e}"))
    } else if let Ok(err) = serde_json::from_str::<ErrorResponse>(&text) {
        Err(format!("HTTP {status}: {}", err.error))
    } else if text.trim().is_empty() {
        Err(format!("HTTP {status}"))
    } else {
        Err(format!("HTTP {status}: {text}"))
    }
}

fn trigger_window_print() {
    if let Some(win) = web_sys::window() {
        let _ = win.print();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PageTurnAction {
    Prev,
    Next,
    First,
    Last,
}

fn clamp_font_size_px(px: u8) -> u8 {
    px.clamp(MIN_FONT_SIZE_PX, MAX_FONT_SIZE_PX)
}

fn step_font_size_px(current: u8, delta: i8) -> u8 {
    let next = (current as i16 + delta as i16).clamp(MIN_FONT_SIZE_PX as i16, MAX_FONT_SIZE_PX as i16);
    next as u8
}

fn clamp_wpm(wpm: u16) -> u16 {
    wpm.clamp(MIN_WPM, MAX_WPM)
}

fn clamp_line_height(lh: f32) -> f32 {
    if !lh.is_finite() {
        return 1.75;
    }
    (lh.clamp(MIN_LINE_HEIGHT, MAX_LINE_HEIGHT) * 10.0).round() / 10.0
}

fn clamp_column_width_px(px: u32) -> u32 {
    px.clamp(MIN_COLUMN_WIDTH_PX, MAX_COLUMN_WIDTH_PX)
}

fn clamp_page_margin_px(px: u8) -> u8 {
    px.clamp(MIN_PAGE_MARGIN_PX, MAX_PAGE_MARGIN_PX)
}

fn clamp_paragraph_spacing_em(em: f32) -> f32 {
    if !em.is_finite() {
        return DEFAULT_PARAGRAPH_SPACING_EM;
    }
    (em.clamp(MIN_PARAGRAPH_SPACING_EM, MAX_PARAGRAPH_SPACING_EM) * 10.0).round() / 10.0
}

fn clamp_letter_spacing_em(em: f32) -> f32 {
    if !em.is_finite() {
        return DEFAULT_LETTER_SPACING_EM;
    }
    (em.clamp(MIN_LETTER_SPACING_EM, MAX_LETTER_SPACING_EM) * 100.0).round() / 100.0
}

fn compute_percent_complete(words_read: usize, total_words: usize) -> f64 {
    if total_words == 0 {
        return 0.0;
    }
    ((words_read.min(total_words) as f64 / total_words as f64) * 100.0).clamp(0.0, 100.0)
}

fn estimate_reading_minutes(words: usize, wpm: u16) -> u64 {
    if words == 0 {
        return 0;
    }
    let rate = clamp_wpm(wpm) as f64;
    (words as f64 / rate).ceil() as u64
}

fn format_eta_label(words: usize, wpm: u16) -> String {
    if words == 0 {
        return "0m".to_string();
    }
    let clamped_wpm = clamp_wpm(wpm);
    let total_mins = estimate_reading_minutes(words, clamped_wpm);
    if total_mins <= 1 {
        if words < (clamped_wpm as usize / 2).max(30) {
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

fn page_turn_target(current: usize, total: usize, action: PageTurnAction) -> usize {
    let max_p = total.saturating_sub(1);
    match action {
        PageTurnAction::Prev => current.saturating_sub(1),
        PageTurnAction::Next => (current + 1).min(max_p),
        PageTurnAction::First => 0,
        PageTurnAction::Last => max_p,
    }
}

fn is_editable_tag_or_attr(tag_name: &str, content_editable_attr: Option<&str>) -> bool {
    let tag = tag_name.to_ascii_lowercase();
    if matches!(tag.as_str(), "input" | "textarea" | "select") {
        return true;
    }
    if let Some(val) = content_editable_attr {
        let norm = val.trim().to_ascii_lowercase();
        if norm.is_empty() || norm == "true" || norm == "plaintext-only" {
            return true;
        }
    }
    false
}

fn reader_font_display_label(font: ReaderFont) -> &'static str {
    match font {
        ReaderFont::EditorialSerif => "Literata / Georgia",
        ReaderFont::CleanSans => "Inter / System",
        ReaderFont::Monospace => "JetBrains Mono",
        ReaderFont::DyslexicFriendly => "OpenDyslexic",
    }
}

fn apply_fullscreen_dom(active: bool) {
    if let Some(doc) = web_sys::window().and_then(|w| w.document())
        && let Some(root) = doc.document_element()
    {
        if active {
            let _ = root.set_attribute("data-reader-fullscreen", "true");
        } else {
            let _ = root.remove_attribute("data-reader-fullscreen");
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DrawerTab {
    Toc,
    Search,
    Fictionary,
    Lookup,
    Discuss,
    Notes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SleepTimerMode {
    Off,
    Minutes15,
    Minutes30,
    EndOfChapter,
}

impl SleepTimerMode {
    fn as_str(self) -> &'static str {
        match self {
            SleepTimerMode::Off => "off",
            SleepTimerMode::Minutes15 => "15m",
            SleepTimerMode::Minutes30 => "30m",
            SleepTimerMode::EndOfChapter => "chapter",
        }
    }

    fn from_str_key(s: &str) -> Self {
        match s {
            "15m" => SleepTimerMode::Minutes15,
            "30m" => SleepTimerMode::Minutes30,
            "chapter" => SleepTimerMode::EndOfChapter,
            _ => SleepTimerMode::Off,
        }
    }
}

fn media_session_object() -> Option<Object> {
    let nav = web_sys::window()?.navigator();
    let ms = Reflect::get(nav.as_ref(), &JsValue::from_str("mediaSession")).ok()?;
    if ms.is_undefined() || ms.is_null() {
        return None;
    }
    ms.dyn_into::<Object>().ok()
}

fn set_action_handler(ms: &Object, action: &str, handler: Closure<dyn FnMut()>) {
    if let Ok(setter) = Reflect::get(ms, &JsValue::from_str("setActionHandler"))
        && let Ok(func) = setter.dyn_into::<Function>()
    {
        let _ = func.call2(
            ms,
            &JsValue::from_str(action),
            handler.as_ref().unchecked_ref(),
        );
        handler.forget();
    }
}

fn play_audio_safe(el: &web_sys::HtmlAudioElement) {
    if let Ok(promise) = el.play() {
        spawn_local(async move {
            let _ = wasm_bindgen_futures::JsFuture::from(promise).await;
        });
    }
}

fn wire_media_session(
    audio_el: web_sys::HtmlAudioElement,
    title: &str,
    artist: &str,
    artwork_url: Option<&str>,
) {
    let Some(ms) = media_session_object() else {
        return;
    };

    if let Ok(ctor_val) = Reflect::get(&js_sys::global(), &JsValue::from_str("MediaMetadata"))
        && let Ok(ctor) = ctor_val.dyn_into::<Function>()
    {
        let init = Object::new();
        let _ = Reflect::set(&init, &JsValue::from_str("title"), &JsValue::from_str(title));
        let _ = Reflect::set(&init, &JsValue::from_str("artist"), &JsValue::from_str(artist));
        let _ = Reflect::set(
            &init,
            &JsValue::from_str("album"),
            &JsValue::from_str("Genesis Whispersync"),
        );
        if let Some(url) = artwork_url {
            let img = Object::new();
            let _ = Reflect::set(&img, &JsValue::from_str("src"), &JsValue::from_str(url));
            let arr = js_sys::Array::of1(&img);
            let _ = Reflect::set(&init, &JsValue::from_str("artwork"), arr.as_ref());
        }
        let args = js_sys::Array::of1(&init);
        if let Ok(meta) = Reflect::construct(&ctor, &args) {
            let _ = Reflect::set(&ms, &JsValue::from_str("metadata"), &meta);
        }
    }

    let el_play = audio_el.clone();
    set_action_handler(
        &ms,
        "play",
        Closure::wrap(Box::new(move || {
            play_audio_safe(&el_play);
        }) as Box<dyn FnMut()>),
    );

    let el_pause = audio_el.clone();
    set_action_handler(
        &ms,
        "pause",
        Closure::wrap(Box::new(move || {
            let _ = el_pause.pause();
        }) as Box<dyn FnMut()>),
    );

    let el_back = audio_el.clone();
    set_action_handler(
        &ms,
        "seekbackward",
        Closure::wrap(Box::new(move || {
            el_back.set_current_time((el_back.current_time() - 15.0).max(0.0));
        }) as Box<dyn FnMut()>),
    );

    let el_fwd = audio_el;
    set_action_handler(
        &ms,
        "seekforward",
        Closure::wrap(Box::new(move || {
            let dur = el_fwd.duration();
            let next = el_fwd.current_time() + 30.0;
            el_fwd.set_current_time(if dur.is_finite() { next.min(dur) } else { next });
        }) as Box<dyn FnMut()>),
    );
}

fn update_media_position_state(audio_el: &web_sys::HtmlAudioElement, playing: bool) {
    let Some(ms) = media_session_object() else {
        return;
    };
    let state_str = if playing { "playing" } else { "paused" };
    let _ = Reflect::set(
        &ms,
        &JsValue::from_str("playbackState"),
        &JsValue::from_str(state_str),
    );
    let dur = audio_el.duration();
    if dur.is_finite()
        && dur > 0.0
        && let Ok(setter) = Reflect::get(&ms, &JsValue::from_str("setPositionState"))
        && let Ok(func) = setter.dyn_into::<Function>()
    {
        let pos = Object::new();
        let _ = Reflect::set(&pos, &JsValue::from_str("duration"), &JsValue::from_f64(dur));
        let _ = Reflect::set(
            &pos,
            &JsValue::from_str("position"),
            &JsValue::from_f64(audio_el.current_time().clamp(0.0, dur)),
        );
        let _ = Reflect::set(
            &pos,
            &JsValue::from_str("playbackRate"),
            &JsValue::from_f64(audio_el.playback_rate()),
        );
        let _ = func.call1(&ms, &pos);
    }
}

fn iso_now() -> String {
    js_sys::Date::new_0()
        .to_iso_string()
        .as_string()
        .unwrap_or_else(|| "1970-01-01T00:00:00.000Z".to_string())
}

fn safe_export_slug(title: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in title.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "book-annotations.md".to_string()
    } else {
        format!("{trimmed}-annotations.md")
    }
}

fn trigger_markdown_download(filename: &str, content: &str) -> bool {
    let Some(win) = web_sys::window() else {
        return false;
    };
    let Some(doc) = win.document() else {
        return false;
    };
    let parts = js_sys::Array::of1(&JsValue::from_str(content));
    let bag = BlobPropertyBag::new();
    bag.set_type("text/markdown;charset=utf-8");
    let Ok(blob) = Blob::new_with_str_sequence_and_options(&parts, &bag) else {
        return false;
    };
    let Ok(url) = Url::create_object_url_with_blob(&blob) else {
        return false;
    };
    let Ok(el) = doc.create_element("a") else {
        let _ = Url::revoke_object_url(&url);
        return false;
    };
    let Ok(anchor) = el.dyn_into::<HtmlAnchorElement>() else {
        let _ = Url::revoke_object_url(&url);
        return false;
    };
    anchor.set_href(&url);
    anchor.set_download(filename);
    if let Some(body) = doc.body() {
        let _ = body.append_child(&anchor);
        anchor.click();
        let _ = body.remove_child(&anchor);
    } else {
        anchor.click();
    }
    let _ = Url::revoke_object_url(&url);
    true
}

fn chapter_index_for_title(chapters: &[ChapterSummaryDto], title: &str) -> usize {
    let target = title.trim();
    if target.is_empty() {
        return 0;
    }
    chapters
        .iter()
        .find(|c| c.title.trim().eq_ignore_ascii_case(target))
        .map(|c| c.index)
        .unwrap_or(0)
}

fn preferred_comic_format(book: &BookRecordDto) -> Option<String> {
    let first = book.formats.first()?;
    if is_comic_format(&first.format) {
        return Some(first.format.to_ascii_uppercase());
    }
    let has_text_ebook = book.formats.iter().any(|f| {
        matches!(
            f.format.trim().to_ascii_uppercase().as_str(),
            "EPUB" | "KEPUB" | "AZW3" | "MOBI" | "PDF" | "TXT" | "FB2" | "HTML" | "MD" | "RTF"
                | "DOCX"
        )
    });
    if has_text_ebook {
        return None;
    }
    book.formats
        .iter()
        .find(|f| is_comic_format(&f.format))
        .map(|f| f.format.to_ascii_uppercase())
}

#[component]
pub fn ReaderView() -> impl IntoView {
    let state = expect_context::<AppState>();
    let a11y_prefs = expect_context::<RwSignal<A11yPreferences>>();
    let announcer = expect_context::<LiveAnnouncer>();
    let params = use_params_map();
    let audio_ref = NodeRef::<Audio>::new();
    let article_ref = NodeRef::<leptos::html::Article>::new();
    let popover_ref = NodeRef::<leptos::html::Div>::new();
    let scrubber_ref = NodeRef::<leptos::html::Div>::new();
    let fn_popover_ref = NodeRef::<leptos::html::Div>::new();
    let mini_define_ref = NodeRef::<leptos::html::Div>::new();
    let overflow_ref = NodeRef::<leptos::html::Div>::new();
    let typo_ref = NodeRef::<leptos::html::Section>::new();
    let typo_btn_ref = NodeRef::<leptos::html::Button>::new();

    let book_id = Memo::new(move |_| {
        params
            .read()
            .get("id")
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(1)
    });

    // Core book & Whispersync state
    let book = RwSignal::new(None::<BookRecordDto>);
    let chapters = RwSignal::new(Vec::<ChapterSummaryDto>::new());
    let edition = RwSignal::new("faithful".to_string());
    let bundle = RwSignal::new(None::<ReadAlongBundleDto>);
    let is_text_only = RwSignal::new(false);
    let text_chapter_idx = RwSignal::new(0usize);
    let chapter_content = RwSignal::new(None::<ChapterContentDto>);
    let readalong_missing_book = RwSignal::new(None::<i64>);
    let loaded_book_id = RwSignal::new(None::<i64>);
    let error_msg = RwSignal::new(None::<String>);
    let loading = RwSignal::new(true);
    let content_loading = RwSignal::new(false);
    let load_generation = RwSignal::new(0u64);
    let active_idx = RwSignal::new(0usize);
    let current_ms = RwSignal::new(0u64);
    let is_playing = RwSignal::new(false);
    let sync_status = RwSignal::new("Not synced yet".to_string());
    let last_pushed_ms = RwSignal::new(0i64);
    let hud_hover_top = RwSignal::new(false);
    let hud_tap_open = RwSignal::new(false);
    let listen_bar_open = RwSignal::new(false);
    let overflow_open = RwSignal::new(false);
    let page_turn_toggle = RwSignal::new(false);
    let swipe_start = RwSignal::new(None::<(f64, f64)>);
    let pending_restore_last_page = RwSignal::new(false);
    let pending_mini_restore = RwSignal::new(None::<MiniPlayerTrack>);

    let audio_src = move || {
        let b = book.get()?;
        let fmt = b.audio_format()?;
        Some(state.client().format_url(b.id, &fmt.format))
    };
    let has_audio_src = move || {
        book.get_untracked()
            .and_then(|b| b.audio_format().map(|_| ()))
            .is_some()
    };
    let comic_format = Memo::new(move |_| book.get().and_then(|b| preferred_comic_format(&b)));

    // Pro typography & layout preferences (persisted to localStorage, with optional per-book override)
    let init_bid = book_id.get_untracked();
    let (initial_prefs, initial_layout_extra, initial_override_enabled) =
        if let Some(ov) = load_book_override(init_bid) {
            (ov.prefs, ov.extra, true)
        } else {
            let p = load_reader_prefs();
            let ex = load_global_layout_extra(&p);
            (p, ex, false)
        };
    let prefs = RwSignal::new(initial_prefs);
    let layout_extra = RwSignal::new(initial_layout_extra);
    let per_book_override = RwSignal::new(initial_override_enabled);
    let last_prefs_book_id = RwSignal::new(init_bid);
    let typo_open = RwSignal::new(false);
    let current_page = RwSignal::new(0usize);
    let fullscreen = RwSignal::new(false);

    // Reload per-book override vs global typography prefs when navigating between books.
    Effect::new(move |_| {
        let bid = book_id.get();
        if bid == last_prefs_book_id.get_untracked() {
            return;
        }
        last_prefs_book_id.set(bid);
        if let Some(ov) = load_book_override(bid) {
            per_book_override.set(true);
            prefs.set(ov.prefs);
            layout_extra.set(ov.extra);
        } else {
            let p = load_reader_prefs();
            let ex = load_global_layout_extra(&p);
            per_book_override.set(false);
            prefs.set(p);
            layout_extra.set(ex);
        }
    });

    // M31.2 Pro E-Reader P2 signals
    let active_footnote = RwSignal::new(None::<FootnotePopoverState>);
    let footnote_return_idx = RwSignal::new(None::<usize>);
    let lightbox = RwSignal::new(None::<LightboxState>);
    let focus_ruler_y_px = RwSignal::new(320.0_f64);
    let scrubber_dragging = RwSignal::new(false);
    let scrubber_preview_pct = RwSignal::new(None::<f64>);
    let pending_restore_pos = RwSignal::new(None::<LocalBookPosition>);

    // M34.1 Calibre 9.17 Viewer Parity signals
    let initial_user_css = load_storage(KEY_READER_USER_CSS).unwrap_or_default();
    let user_css_raw = RwSignal::new(initial_user_css);
    let user_css_error = RwSignal::new(None::<String>);
    let initial_hf = load_storage(KEY_READER_HF_TEMPLATES)
        .and_then(|raw| serde_json::from_str::<ReaderHeaderFooterTemplates>(&raw).ok())
        .unwrap_or_default();
    let hf_templates = RwSignal::new(initial_hf);
    let hf_clock = RwSignal::new(current_clock_hh_mm());

    // Jump history stack (Back / Forward)
    let jump_history = RwSignal::new(JumpHistory::new(MAX_JUMP_HISTORY_LEN));

    // Smooth auto-scroll state
    let auto_scroll_active = RwSignal::new(false);
    let auto_scroll_gen = RwSignal::new(0u64);
    let scrubber_drag_origin = RwSignal::new(None::<JumpLocation>);

    // In-reader AI Discuss state
    let discuss_spoiler_safe = RwSignal::new(true);
    let discuss_passage = RwSignal::new(None::<String>);
    let discuss_input = RwSignal::new(String::new());
    let discuss_history = RwSignal::new(Vec::<DiscussMessageDto>::new());
    let discuss_busy = RwSignal::new(false);
    let discuss_last_meta = RwSignal::new(None::<(String, u64, usize, bool)>);
    let discuss_error = RwSignal::new(None::<String>);

    // Multi-source Lookup state
    let lookup_query = RwSignal::new(String::new());
    let lookup_source = RwSignal::new("local".to_string());
    let lookup_lang = RwSignal::new("en".to_string());
    let lookup_busy = RwSignal::new(false);
    let lookup_result = RwSignal::new(None::<LookupResponseDto>);
    let lookup_error = RwSignal::new(None::<String>);

    Effect::new(move |_| {
        apply_fullscreen_dom(fullscreen.get());
    });

    // Apply & persist Custom User CSS scoped safely to `.reader-paper`.
    Effect::new(move |_| {
        let raw = user_css_raw.get();
        match scope_user_css_to_paper(&raw) {
            Ok(scoped) => {
                user_css_error.set(None);
                apply_user_css_dom(&scoped);
                save_storage(KEY_READER_USER_CSS, &raw);
            }
            Err(err) => {
                user_css_error.set(Some(err));
            }
        }
    });

    // Persist 6-slot Header & Footer templates in localStorage.
    let save_hf_templates = move |f: &dyn Fn(&mut ReaderHeaderFooterTemplates)| {
        hf_templates.update(|t| {
            f(t);
            if let Ok(json) = serde_json::to_string(t) {
                save_storage(KEY_READER_HF_TEMPLATES, &json);
            }
        });
    };

    // Refresh `{clock}` token every 30s while ReaderView is mounted.
    let clock_alive = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let clock_alive_task = std::sync::Arc::clone(&clock_alive);
    let clock_alive_cleanup = std::sync::Arc::clone(&clock_alive);
    spawn_local(async move {
        while clock_alive_task.load(std::sync::atomic::Ordering::Relaxed) {
            TimeoutFuture::new(30_000).await;
            if !clock_alive_task.load(std::sync::atomic::Ordering::Relaxed) {
                break;
            }
            if hf_clock.try_set(current_clock_hh_mm()).is_some() {
                break;
            }
        }
    });

    // Track local reading session time & daily streak every 15s (using Arc<AtomicBool>, never RwSignal alive flag).
    let session_seconds = RwSignal::new(0u64);
    let last_counted_passage = RwSignal::new(None::<(i64, usize, usize)>);
    let stats_alive = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let stats_alive_task = std::sync::Arc::clone(&stats_alive);
    let stats_alive_cleanup = std::sync::Arc::clone(&stats_alive);
    spawn_local(async move {
        while stats_alive_task.load(std::sync::atomic::Ordering::Relaxed) {
            TimeoutFuture::new(15_000).await;
            if !stats_alive_task.load(std::sync::atomic::Ordering::Relaxed) {
                break;
            }
            if session_seconds
                .try_update(|s| *s = s.saturating_add(15))
                .is_none()
            {
                break;
            }
            let today = today_iso_local();
            let updated = state.reading_stats.try_update(|stats| {
                advance_reading_streak(stats, &today, 15, 0);
            });
            if updated.is_some() {
                state.save_reading_stats();
            } else {
                break;
            }
        }
    });

    let stop_auto_scroll = move |announce: bool| {
        if auto_scroll_active.get_untracked() {
            auto_scroll_gen.update(|g| *g += 1);
            auto_scroll_active.set(false);
            if announce {
                announcer.announce_polite("Auto-scroll paused.");
            }
        }
    };

    let start_auto_scroll = move || {
        let next_gen = auto_scroll_gen.get_untracked() + 1;
        auto_scroll_gen.set(next_gen);
        auto_scroll_active.set(true);
        announcer.announce_polite("Auto-scroll started. Scroll manually or press Escape to pause.");
        spawn_local(async move {
            let mut accum = 0.0_f64;
            while auto_scroll_gen.try_get_untracked() == Some(next_gen)
                && auto_scroll_active.try_get_untracked() == Some(true)
            {
                TimeoutFuture::new(32).await;
                if auto_scroll_gen.try_get_untracked() != Some(next_gen)
                    || auto_scroll_active.try_get_untracked() != Some(true)
                {
                    break;
                }
                let Some(extra) = layout_extra.try_get_untracked() else {
                    break;
                };
                let speed = clamp_auto_scroll_speed(extra.auto_scroll_speed_px) as f64;
                accum += speed * 0.032;
                let step = accum.floor();
                if step >= 1.0 {
                    accum -= step;
                    if let Some(win) = web_sys::window() {
                        let before = win.scroll_y().unwrap_or(0.0);
                        win.scroll_by_with_x_and_y(0.0, step);
                        let after = win.scroll_y().unwrap_or(before);
                        if let Some(doc) = win.document()
                            && let Some(root) = doc.document_element()
                        {
                            let max_y = (root.scroll_height() as f64 - win.inner_height().ok().and_then(|v| v.as_f64()).unwrap_or(0.0)).max(0.0);
                            if after >= max_y - 1.0 && max_y > 0.0 {
                                let _ = auto_scroll_active.try_set(false);
                                state.push_toast("Reached end of chapter — auto-scroll paused", ToastKind::Info);
                                break;
                            }
                        }
                    }
                }
            }
        });
    };

    let update_prefs = move |f: &dyn Fn(&mut ReaderPrefs)| {
        prefs.update(|p| {
            f(p);
            p.font_size_px = clamp_font_size_px(p.font_size_px);
            p.line_height = clamp_line_height(p.line_height);
            p.wpm = clamp_wpm(p.wpm);
            *p = p.clone().sanitized();
            if per_book_override.get_untracked() {
                save_book_override(
                    book_id.get_untracked(),
                    p,
                    &layout_extra.get_untracked(),
                );
            } else {
                save_reader_prefs(p);
            }
        });
    };

    let update_layout_extra = move |f: &dyn Fn(&mut ReaderLayoutExtra)| {
        layout_extra.update(|x| {
            f(x);
            *x = x.sanitized();
            if per_book_override.get_untracked() {
                save_book_override(book_id.get_untracked(), &prefs.get_untracked(), x);
            } else if let Ok(json) = serde_json::to_string(x) {
                save_storage(KEY_READER_LAYOUT_PREFS, &json);
            }
        });
    };

    let apply_reader_preset = move |preset: ReaderPreset| {
        let mut next_p = prefs.get_untracked();
        let mut next_x = layout_extra.get_untracked();
        preset.apply(&mut next_p, &mut next_x);
        if preset == ReaderPreset::EInkCrisp {
            state.set_eink_mode(true);
            next_p.layout = ReaderLayoutMode::Paged;
        } else {
            state.set_eink_mode(false);
        }
        next_p.font_size_px = clamp_font_size_px(next_p.font_size_px);
        next_p.line_height = clamp_line_height(next_p.line_height);
        next_p.wpm = clamp_wpm(next_p.wpm);
        next_p = next_p.sanitized();
        next_x = next_x.sanitized();
        if per_book_override.get_untracked() {
            save_book_override(book_id.get_untracked(), &next_p, &next_x);
        } else {
            save_reader_prefs(&next_p);
            if let Ok(json) = serde_json::to_string(&next_x) {
                save_storage(KEY_READER_LAYOUT_PREFS, &json);
            }
        }
        prefs.set(next_p);
        layout_extra.set(next_x);
        announcer.announce_polite(&format!("Applied {} reading preset", preset.label()));
    };

    let mobile_hud_visible = RwSignal::new(true);

    let toggle_fullscreen = move || {
        let next = !fullscreen.get_untracked();
        if !next {
            hud_hover_top.set(false);
            hud_tap_open.set(false);
            exit_browser_fullscreen_if_active();
        }
        fullscreen.set(next);
        announcer.announce_polite(if next {
            "Entered distraction-free fullscreen reading mode. Press Escape or F11 to exit."
        } else {
            "Exited distraction-free fullscreen reading mode."
        });
    };

    // Respond to native Tauri menu bar Fullscreen toggle (`genesis://menu-action`).
    let last_fullscreen_tick = RwSignal::new(state.fullscreen_toggle_tick.get_untracked());
    Effect::new(move |_| {
        let tick = state.fullscreen_toggle_tick.get();
        if tick > 0 && tick != last_fullscreen_tick.get_untracked() {
            last_fullscreen_tick.set(tick);
            toggle_fullscreen();
        }
    });

    // Drawer state (TOC / Search / Spoiler-Safe Fictionary / Notes)
    let drawer_open = RwSignal::new(false);
    let drawer_tab = RwSignal::new(DrawerTab::Toc);

    // M39.3 Ultrawide 3-pane workspace signals
    let toc_rail_open = RwSignal::new(state.viewport_tier.get_untracked().is_ultrawide());
    let toc_rail_user_toggled = RwSignal::new(false);
    Effect::new(move |_| {
        let is_uw = state.is_ultrawide();
        if !toc_rail_user_toggled.get_untracked() {
            toc_rail_open.set(is_uw);
        }
    });
    let initial_study_docked = load_storage(KEY_READER_STUDY_DOCKED)
        .map(|v| v != "false" && v != "0")
        .unwrap_or(true);
    let study_pane_docked = RwSignal::new(initial_study_docked);
    let set_study_docked = move |docked: bool| {
        study_pane_docked.set(docked);
        save_storage(KEY_READER_STUDY_DOCKED, if docked { "true" } else { "false" });
    };

    // Annotations (Highlights, Bookmarks, Margin Notes)
    let annotations = RwSignal::new(Vec::<AnnotationDto>::new());
    let notes_filter = RwSignal::new("all".to_string());
    let composer_idx = RwSignal::new(None::<usize>);
    let composer_color = RwSignal::new("yellow".to_string());
    let composer_note = RwSignal::new(String::new());
    let composer_quote = RwSignal::new(None::<String>);
    let exporting_md = RwSignal::new(false);

    // Floating text-selection action bar state + inline quick note
    let selection_popover = RwSignal::new(None::<SelectionPopoverState>);
    let sel_note_open = RwSignal::new(false);
    let sel_note_color = RwSignal::new("yellow".to_string());
    let sel_note_text = RwSignal::new(String::new());

    // Instant double-click word define mini-popover state
    let mini_define = RwSignal::new(None::<MiniDefineState>);
    let mini_define_gen = RwSignal::new(0u64);

    // In-book search state
    let search_query = RwSignal::new(String::new());
    let search_results = RwSignal::new(Vec::<BookSearchHitDto>::new());
    let search_busy = RwSignal::new(false);
    let search_ran = RwSignal::new(false);
    let active_search_term = RwSignal::new(None::<String>);
    let active_search_match_idx = RwSignal::new(0usize);
    let pending_search_scroll = RwSignal::new(false);

    // Spoiler-safe Fictionary state
    let fict_query = RwSignal::new(String::new());
    let fict_entries = RwSignal::new(Vec::<FictionaryEntryDto>::new());
    let fict_max_ch = RwSignal::new(0usize);
    let fict_busy = RwSignal::new(false);
    let fict_ran = RwSignal::new(false);

    // Sleep timer state
    let sleep_mode = RwSignal::new(SleepTimerMode::Off);
    let sleep_remaining_s = RwSignal::new(0u64);
    let sleep_generation = RwSignal::new(0u64);
    let sleep_start_chapter = RwSignal::new(0usize);

    // Blind-first instant Read-Aloud (Neural TTS + Web Speech API fallback) state
    let ra_playing = RwSignal::new(false);
    let ra_paused = RwSignal::new(false);
    let ra_gen = RwSignal::new(0u64);
    let ra_status = RwSignal::new("Ready to read aloud".to_string());
    let neural_tts_enabled = RwSignal::new(true);
    let ra_audio_url = RwSignal::new(None::<String>);
    let ra_audio_el: StoredValue<Option<web_sys::HtmlAudioElement>, LocalStorage> =
        StoredValue::new_local(None);

    // Script & typography controls (Cantillation/Niqqud, Furigana/Ruby, vertical-rl)
    let diacritic_mode = RwSignal::new(calibre_i18n::DiacriticDisplayMode::Full);
    let ruby_mode = RwSignal::new(calibre_i18n::RubyDisplayMode::ShowAbove);
    let vertical_rl = RwSignal::new(false);

    // Gemini Parallel Translation drawer state
    let translate_open = RwSignal::new(false);
    let translate_target_lang = RwSignal::new(state.ui_lang.get_untracked());
    let translate_model = RwSignal::new(DEFAULT_GEMINI_TRANSLATION_MODEL.to_string());
    let tr_furigana = RwSignal::new(true);
    let tr_vocalization = RwSignal::new(true);
    let tr_cantillation = RwSignal::new(true);
    let tr_tones = RwSignal::new(true);
    let translate_busy = RwSignal::new(false);
    let translate_error = RwSignal::new(None::<String>);
    let translate_result = RwSignal::new(None::<TranslationResponseDto>);
    let translate_source_text = RwSignal::new(None::<String>);

    // Precompute cumulative timing starts/ends & passage word counts
    let cumulative_starts = Memo::new(move |_| {
        let Some(b) = bundle.get() else {
            return (Vec::<u64>::new(), Vec::<u64>::new());
        };
        let mut starts = Vec::with_capacity(b.intervals.len());
        let mut ends = Vec::with_capacity(b.intervals.len());
        let mut acc = 0u64;
        for iv in &b.intervals {
            starts.push(acc);
            acc += iv.ms;
            ends.push(acc);
        }
        (starts, ends)
    });

    // Determine chapter index of every passage and current active chapter
    let current_chapter_idx = Memo::new(move |_| {
        if is_text_only.get() {
            return text_chapter_idx.get();
        }
        let idx = active_idx.get();
        let ch_list = chapters.get();
        if let Some(b) = bundle.get()
            && let Some(iv) = b.intervals.get(idx)
        {
            return chapter_index_for_title(&ch_list, &iv.passage.chapter);
        }
        0usize
    });

    // Distinct chapter starts inside the loaded read-along bundle
    let chapter_jump_points = Memo::new(move |_| {
        let Some(b) = bundle.get() else {
            return Vec::<(usize, String)>::new();
        };
        let mut pts: Vec<(usize, String)> = Vec::new();
        for (i, iv) in b.intervals.iter().enumerate() {
            let title = iv.passage.chapter.clone();
            if pts.last().map(|(_, t)| t == &title).unwrap_or(false) {
                continue;
            }
            pts.push((i, title));
        }
        pts
    });

    // Current / previous / next chapter summaries for calm header pill, cross-chapter stepping, and EOC card
    let current_chapter_title = Memo::new(move |_| {
        let ch_idx = current_chapter_idx.get();
        chapters
            .get()
            .into_iter()
            .find(|c| c.index == ch_idx)
            .map(|c| c.title)
            .unwrap_or_else(|| format!("Chapter {}", ch_idx + 1))
    });

    let prev_chapter_summary = Memo::new(move |_| {
        let cur = current_chapter_idx.get();
        chapters
            .get()
            .into_iter()
            .filter(|c| c.index < cur)
            .max_by_key(|c| c.index)
    });

    let next_chapter_summary = Memo::new(move |_| {
        let cur = current_chapter_idx.get();
        chapters
            .get()
            .into_iter()
            .filter(|c| c.index > cur)
            .min_by_key(|c| c.index)
    });

    // Per-passage literal match counts for the active in-book search highlight term
    let chapter_search_counts = Memo::new(move |_| {
        let Some(term) = active_search_term.get().filter(|s| !s.trim().is_empty()) else {
            return (Vec::<usize>::new(), 0usize);
        };
        let Some(rd) = bundle.get() else {
            return (Vec::<usize>::new(), 0usize);
        };
        let mut starts = Vec::with_capacity(rd.intervals.len());
        let mut acc = 0usize;
        for iv in &rd.intervals {
            starts.push(acc);
            acc += count_literal_matches_ci(&iv.passage.text, &term);
        }
        (starts, acc)
    });

    // Reading progress telemetry (live % complete, words/time left in chapter & book)
    let telemetry = Memo::new(move |_| {
        let wpm = clamp_wpm(prefs.get().wpm);
        let idx = active_idx.get();
        if is_text_only.get() {
            let chs = chapters.get();
            let active_ch = text_chapter_idx.get();
            let ch_total_words = chapter_content
                .get()
                .map(|c| c.word_count)
                .filter(|&w| w > 0)
                .or_else(|| chs.iter().find(|c| c.index == active_ch).map(|c| c.char_count / 5))
                .unwrap_or(0);
            let mut ch_words_done = 0usize;
            let mut ch_words_left = ch_total_words;
            if let Some(b) = bundle.get()
                && !b.intervals.is_empty()
            {
                let mut sum_done = 0usize;
                let mut sum_left = 0usize;
                for (i, iv) in b.intervals.iter().enumerate() {
                    let wc = count_words(&iv.passage.text);
                    if i <= idx {
                        sum_done += wc;
                    } else {
                        sum_left += wc;
                    }
                }
                ch_words_done = sum_done;
                ch_words_left = sum_left;
            }
            let total_words: usize = chs.iter().map(|c| c.char_count / 5).sum();
            let prev_words: usize = chs
                .iter()
                .filter(|c| c.index < active_ch)
                .map(|c| c.char_count / 5)
                .sum();
            let effective_total = total_words.max(prev_words + ch_words_done + ch_words_left);
            let words_read = prev_words + ch_words_done;
            let mut tel = compute_reading_telemetry(effective_total, words_read, ch_words_left, wpm);
            tel.percent_complete = compute_percent_complete(words_read, effective_total);
            tel.chapter_eta = format_eta_label(ch_words_left, wpm);
            tel.book_eta = format_eta_label(tel.book_words_left, wpm);
            return tel;
        }
        if let Some(b) = bundle.get()
            && !b.intervals.is_empty()
        {
            let active_ch_title = b
                .intervals
                .get(idx)
                .map(|iv| iv.passage.chapter.clone())
                .unwrap_or_default();
            let mut total_words = 0usize;
            let mut words_read = 0usize;
            let mut ch_words_left = 0usize;
            for (i, iv) in b.intervals.iter().enumerate() {
                let wc = count_words(&iv.passage.text);
                total_words += wc;
                if i <= idx {
                    words_read += wc;
                } else if iv.passage.chapter == active_ch_title {
                    ch_words_left += wc;
                }
            }
            let mut tel = compute_reading_telemetry(total_words, words_read, ch_words_left, wpm);
            tel.percent_complete = compute_percent_complete(words_read, total_words);
            tel.chapter_eta = format_eta_label(ch_words_left, wpm);
            tel.book_eta = format_eta_label(tel.book_words_left, wpm);
            return tel;
        }
        // Fallback telemetry from chapter summaries when no read-along bundle exists yet
        let chs = chapters.get();
        let total_words: usize = chs.iter().map(|c| c.char_count / 5).sum();
        let active_ch = current_chapter_idx.get();
        let words_read: usize = chs
            .iter()
            .filter(|c| c.index < active_ch)
            .map(|c| c.char_count / 5)
            .sum();
        let ch_left = chs
            .iter()
            .find(|c| c.index == active_ch)
            .map(|c| c.char_count / 5)
            .unwrap_or(0);
        let mut tel = compute_reading_telemetry(total_words, words_read, ch_left, wpm);
        tel.percent_complete = compute_percent_complete(words_read, total_words);
        tel.chapter_eta = format_eta_label(ch_left, wpm);
        tel.book_eta = format_eta_label(tel.book_words_left, wpm);
        tel
    });

    // Map passage index -> annotations matching that passage
    let footnote_entries = Memo::new(move |_| {
        bundle
            .get()
            .map(|b| build_footnote_map(&b.intervals))
            .unwrap_or_default()
    });

    let annotations_by_passage = Memo::new(move |_| {
        let mut map: HashMap<usize, Vec<AnnotationDto>> = HashMap::new();
        let anns = annotations.get();
        let ch_list = chapters.get();
        let Some(b) = bundle.get() else {
            return map;
        };
        for ann in anns {
            let target_ch = ann.chapter_index.max(0) as usize;
            let matched = b
                .intervals
                .iter()
                .enumerate()
                .find(|(_, iv)| {
                    let ch_idx = chapter_index_for_title(&ch_list, &iv.passage.chapter);
                    if ch_idx != target_ch {
                        return false;
                    }
                    if !ann.quote.trim().is_empty() {
                        let q = ann.quote.trim();
                        iv.passage.text.contains(q) || q.contains(iv.passage.text.trim())
                    } else {
                        false
                    }
                })
                .map(|(i, _)| i)
                .or_else(|| {
                    let offset_idx = (ann.start_offset.max(0) as usize).min(b.intervals.len().saturating_sub(1));
                    let ch_match = b.intervals.iter().position(|iv| {
                        chapter_index_for_title(&ch_list, &iv.passage.chapter) == target_ch
                    });
                    if let Some(first) = ch_match {
                        Some(offset_idx.max(first))
                    } else {
                        Some(offset_idx)
                    }
                });
            if let Some(pi) = matched {
                map.entry(pi).or_default().push(ann);
            }
        }
        map
    });

    // Word-budget pagination slices for Paged 1/2/3-column book spreads
    let page_slices = Memo::new(move |_| {
        let p = prefs.get();
        let x = layout_extra.get();
        let cols = effective_spread_columns(
            p.layout,
            vertical_rl.get(),
            state.viewport_tier.get(),
            x.wide_3col_spread,
        );
        bundle
            .get()
            .map(|b| compute_page_slices(&b.intervals, cols, p.font_size_px))
            .unwrap_or_default()
    });

    let total_pages = Memo::new(move |_| page_slices.get().len().max(1));

    // Keep current_page clamped when layout/font size/bundle changes
    Effect::new(move |_| {
        let max_p = total_pages.get().saturating_sub(1);
        if current_page.get_untracked() > max_p {
            current_page.set(max_p);
        }
    });

    // Apply persisted playback rate whenever audio element or prefs update
    Effect::new(move |_| {
        let rate = prefs.get().playback_rate;
        if let Some(el) = audio_ref.get() {
            el.set_playback_rate(rate);
        }
    });

    let refresh_annotations = move |id: i64| {
        let client = state.client();
        spawn_local(async move {
            if let Ok(resp) = client.list_annotations(id).await {
                annotations.set(resp.annotations);
            }
        });
    };

    let load_chapter_text = move |id: i64, ch_idx: usize, scroll_top: bool| {
        let req_gen = load_generation.get_untracked().wrapping_add(1);
        load_generation.set(req_gen);
        content_loading.set(true);
        let path = format!("/api/books/{id}/chapters/{ch_idx}");
        let url = untrack(|| state.api_url(&path));
        let token = state.token.get_untracked();
        let use_include_creds = !state.api_base_url.get_untracked().trim().is_empty();
        spawn_local(async move {
            match fetch_chapter_content(url, token, use_include_creds).await {
                Ok(content) => {
                    if load_generation.try_get_untracked() != Some(req_gen) {
                        return;
                    }
                    let ch_num = content.index;
                    let synth = chapter_content_to_bundle(&content);
                    let total_passages = synth.intervals.len();
                    let cur_prefs = prefs.get_untracked();
                    let cols = effective_spread_columns(
                        cur_prefs.layout,
                        vertical_rl.get_untracked(),
                        state.viewport_tier.get_untracked(),
                        layout_extra.get_untracked().wide_3col_spread,
                    );
                    let slices = compute_page_slices(&synth.intervals, cols, cur_prefs.font_size_px);
                    let total_p = slices.len().max(1);
                    let restored = pending_restore_pos
                        .get_untracked()
                        .filter(|pos| pos.chapter_index == ch_num);
                    let restore_last = pending_restore_last_page.get_untracked();
                    let (target_idx, target_page) = if restore_last {
                        pending_restore_last_page.set(false);
                        pending_restore_pos.set(None);
                        let last_p = total_p.saturating_sub(1);
                        let last_idx = slices
                            .get(last_p)
                            .map(|&(start, _)| start)
                            .unwrap_or(0)
                            .min(total_passages.saturating_sub(1));
                        (last_idx, last_p)
                    } else if let Some(pos) = restored {
                        let p_idx = pos.passage_idx.min(total_passages.saturating_sub(1));
                        let pg = if cur_prefs.layout == ReaderLayoutMode::Paged {
                            pos.page_index.min(total_p.saturating_sub(1))
                        } else {
                            page_index_for_interval(&slices, p_idx)
                        };
                        pending_restore_pos.set(None);
                        (p_idx, pg)
                    } else {
                        pending_restore_pos.set(None);
                        (0, 0)
                    };
                    is_text_only.set(true);
                    text_chapter_idx.set(ch_num);
                    chapter_content.set(Some(content));
                    bundle.set(Some(synth));
                    active_idx.set(target_idx);
                    current_page.set(target_page);
                    footnote_return_idx.set(None);
                    active_footnote.set(None);
                    error_msg.set(None);
                    content_loading.set(false);
                    if pending_search_scroll.try_get_untracked() == Some(true) {
                        let _ = pending_search_scroll.try_set(false);
                        let _ = active_search_match_idx.try_set(0);
                        spawn_local(async move {
                            TimeoutFuture::new(40).await;
                            let Some(Some(el)) = article_ref.try_get_untracked() else {
                                return;
                            };
                            if let Ok(Some(mark)) = el.query_selector(".reader-search-hit-active") {
                                mark.scroll_into_view();
                            }
                        });
                    } else if restored.is_some() && (target_idx > 0 || target_page > 0 || ch_num > 0) {
                        sync_status.set(format!("Restored Ch. {} · §{}", ch_num + 1, target_idx + 1));
                        spawn_local(async move {
                            TimeoutFuture::new(30).await;
                            if prefs
                                .try_get_untracked()
                                .is_some_and(|p| p.layout == ReaderLayoutMode::Scroll)
                                && let Some(Some(el)) = article_ref.try_get_untracked()
                            {
                                scroll_passage_into_view(el.as_ref(), target_idx);
                            }
                        });
                    } else {
                        sync_status.set("Text-only".to_string());
                        if scroll_top && let Some(win) = web_sys::window() {
                            win.scroll_to_with_x_and_y(0.0, 0.0);
                        }
                    }
                }
                Err(e) => {
                    if load_generation.try_get_untracked() != Some(req_gen) {
                        return;
                    }
                    pending_restore_pos.set(None);
                    if is_not_found_error(&e) {
                        is_text_only.set(true);
                        chapter_content.set(None);
                        bundle.set(None);
                        error_msg.set(None);
                        sync_status.set("Text-only".to_string());
                    } else {
                        error_msg.set(Some(format!("Could not load chapter {}: {e}", ch_idx + 1)));
                    }
                    content_loading.set(false);
                }
            }
        });
    };

    let load_readalong = move |id: i64, ed: String| {
        let req_gen = load_generation.get_untracked().wrapping_add(1);
        load_generation.set(req_gen);
        content_loading.set(true);
        let client = state.client();
        spawn_local(async move {
            match client.book_readalong(id, &ed).await {
                Ok(b) => {
                    if load_generation.try_get_untracked() != Some(req_gen) {
                        return;
                    }
                    let total_passages = b.intervals.len();
                    let cur_prefs = prefs.get_untracked();
                    let cols = effective_spread_columns(
                        cur_prefs.layout,
                        vertical_rl.get_untracked(),
                        state.viewport_tier.get_untracked(),
                        layout_extra.get_untracked().wide_3col_spread,
                    );
                    let slices = compute_page_slices(&b.intervals, cols, cur_prefs.font_size_px);
                    let total_p = slices.len().max(1);
                    is_text_only.set(false);
                    readalong_missing_book.set(None);
                    chapter_content.set(None);
                    bundle.set(Some(b));
                    error_msg.set(None);
                    if let Some(pos) = pending_restore_pos.get_untracked() {
                        pending_restore_pos.set(None);
                        if current_ms.get_untracked() == 0 && total_passages > 0 {
                            let p_idx = pos.passage_idx.min(total_passages.saturating_sub(1));
                            let pg = pos.page_index.min(total_p.saturating_sub(1));
                            active_idx.set(p_idx);
                            current_page.set(pg);
                            sync_status.set(format!("Restored §{}", p_idx + 1));
                            spawn_local(async move {
                                TimeoutFuture::new(30).await;
                                if prefs
                                    .try_get_untracked()
                                    .is_some_and(|p| p.layout == ReaderLayoutMode::Scroll)
                                    && let Some(Some(el)) = article_ref.try_get_untracked()
                                {
                                    scroll_passage_into_view(el.as_ref(), p_idx);
                                }
                            });
                        }
                    }
                    content_loading.set(false);
                }
                Err(e) if is_not_found_error(&e) => {
                    if load_generation.try_get_untracked() != Some(req_gen) {
                        return;
                    }
                    readalong_missing_book.set(Some(id));
                    is_text_only.set(true);
                    error_msg.set(None);
                    let target_ch = text_chapter_idx.get_untracked();
                    load_chapter_text(id, target_ch, false);
                }
                Err(e) => {
                    if load_generation.try_get_untracked() != Some(req_gen) {
                        return;
                    }
                    bundle.set(None);
                    error_msg.set(Some(format!(
                        "Unable to load read-along transcript for book #{id}: {e}"
                    )));
                    content_loading.set(false);
                }
            }
        });
    };

    let push_sync_position = move |offset_ms: i64, force: bool| {
        let Some(b) = book.get_untracked() else {
            return;
        };
        if !force && (offset_ms - last_pushed_ms.get_untracked()).abs() < 4000 {
            return;
        }
        last_pushed_ms.set(offset_ms);
        let uuid = b.sync_uuid();
        let ed = edition.get_untracked();
        let (digest, anchor) = bundle
            .get_untracked()
            .map(|rd| {
                let anchor = rd
                    .intervals
                    .get(active_idx.get_untracked())
                    .and_then(|iv| iv.passage.keys.first().cloned())
                    .unwrap_or_else(|| format!("ms:{offset_ms}"));
                (rd.digest, anchor)
            })
            .unwrap_or_else(|| ("local".to_string(), format!("ms:{offset_ms}")));
        let client = state.client();
        let req = UpsertPositionRequest {
            edition: ed,
            recording_sha256: digest,
            source_anchor: anchor,
            offset_ms,
            updated_at: iso_now(),
        };
        sync_status.set("Syncing…".to_string());
        spawn_local(async move {
            match client.put_position(&uuid, &req).await {
                Ok(resp) => {
                    if resp.applied {
                        sync_status.set(format!(
                            "Synced @ {}",
                            format_duration_ms(offset_ms.max(0) as u64)
                        ));
                    } else {
                        sync_status.set("Newer remote position kept".to_string());
                    }
                }
                Err(_) => sync_status.set("Sync offline".to_string()),
            }
        });
    };

    Effect::new(move |_| {
        let id = book_id.get();
        let ed = edition.get();
        let same_book = loaded_book_id.get_untracked() == Some(id);
        if same_book && readalong_missing_book.get_untracked() == Some(id) {
            return;
        }
        if !same_book {
            let saved_pos = resolve_saved_resume_position(
                load_local_pos(id),
                state
                    .reading_progress
                    .with_untracked(|m| m.get(&id).cloned())
                    .as_ref(),
            );
            state.record_last_opened_book(id);
            let mini_track = state.take_mini_player_for_book(id);
            pending_mini_restore.set(mini_track);
            loaded_book_id.set(Some(id));
            readalong_missing_book.set(None);
            is_text_only.set(false);
            text_chapter_idx.set(saved_pos.map(|p| p.chapter_index).unwrap_or(0));
            pending_restore_pos.set(saved_pos);
            pending_restore_last_page.set(false);
            chapter_content.set(None);
            bundle.set(None);
            active_idx.set(0);
            current_page.set(0);
            active_footnote.set(None);
            footnote_return_idx.set(None);
            lightbox.set(None);
            overflow_open.set(false);
            active_search_term.set(None);
            active_search_match_idx.set(0);
            pending_search_scroll.set(false);
            jump_history.set(JumpHistory::new(MAX_JUMP_HISTORY_LEN));
            discuss_history.set(Vec::new());
            discuss_passage.set(None);
            discuss_last_meta.set(None);
            discuss_error.set(None);
            lookup_result.set(None);
            lookup_error.set(None);
            stop_auto_scroll(false);
        }
        let load_gen = load_generation.get_untracked().wrapping_add(1);
        load_generation.set(load_gen);
        let client = state.client();
        loading.set(true);
        content_loading.set(true);
        spawn_local(async move {
            let mut has_server_pos = false;
            match client.get_book(id).await {
                Ok(b) => {
                    if load_generation.try_get_untracked() != Some(load_gen) {
                        return;
                    }
                    state.mark_online();
                    let uuid = b.sync_uuid();
                    let title = b.title.clone();
                    let author = b.primary_author();
                    let cover = if b.has_cover {
                        Some(client.cover_url(b.id))
                    } else {
                        None
                    };
                    let book_has_audio = should_try_readalong_first(&b);
                    state.cache_book_title(b.id, &title);
                    let is_comic = preferred_comic_format(&b).is_some();
                    book.set(Some(b));
                    if is_comic {
                        let _ = loading.try_set(false);
                        let _ = content_loading.try_set(false);
                        return;
                    }
                    if !book_has_audio {
                        let _ = is_text_only.try_set(true);
                        let _ = readalong_missing_book.try_set(Some(id));
                        refresh_annotations(id);
                        match client.book_chapters(id).await {
                            Ok(ch) => {
                                if load_generation.try_get_untracked() != Some(load_gen) {
                                    return;
                                }
                                if ch.chapters.is_empty() {
                                    let _ = chapters.try_set(ch.chapters);
                                    let _ = content_loading.try_set(false);
                                    let _ = loading.try_set(false);
                                    return;
                                }
                                let target_ch = if let Some(saved) =
                                    pending_restore_pos.try_get_untracked().flatten()
                                {
                                    let clamped =
                                        clamp_chapter_index(saved.chapter_index, ch.chapters.len());
                                    let _ = pending_restore_pos.try_set(Some(LocalBookPosition {
                                        chapter_index: clamped,
                                        ..saved
                                    }));
                                    clamped
                                } else {
                                    choose_initial_story_chapter(&ch.chapters)
                                };
                                let _ = text_chapter_idx.try_set(target_ch);
                                let _ = chapters.try_set(ch.chapters);
                                let _ = loading.try_set(false);
                                load_chapter_text(id, target_ch, false);
                            }
                            Err(_) => {
                                if load_generation.try_get_untracked() != Some(load_gen) {
                                    return;
                                }
                                let _ = content_loading.try_set(false);
                                let _ = loading.try_set(false);
                            }
                        }
                        return;
                    }
                    let mini_restored = pending_mini_restore.try_get_untracked().flatten();
                    if let Some(track) = mini_restored {
                        has_server_pos = true;
                        let _ = pending_mini_restore.try_set(None);
                        let target_ms = (track.current_secs.max(0.0) * 1000.0) as u64;
                        let _ = current_ms.try_set(target_ms);
                        let _ = sync_status.try_set(format!("Resumed @ {}", format_duration_ms(target_ms)));
                        if let Some(Some(el)) = audio_ref.try_get_untracked() {
                            el.set_playback_rate(track.playback_rate);
                            el.set_current_time(track.current_secs.max(0.0));
                            wire_media_session(el.clone(), &title, &author, cover.as_deref());
                            if track.playing {
                                play_audio_safe(&el);
                                let _ = is_playing.try_set(true);
                                update_media_position_state(&el, true);
                            }
                        }
                    } else {
                        if let Some(el) = audio_ref.get_untracked() {
                            el.set_playback_rate(prefs.get_untracked().playback_rate);
                            wire_media_session(el, &title, &author, cover.as_deref());
                        }
                        if let Ok(pos_resp) = client.get_positions(&uuid).await {
                            if load_generation.try_get_untracked() != Some(load_gen) {
                                return;
                            }
                            if let Some(latest) = pos_resp
                                .positions
                                .iter()
                                .find(|p| p.edition.eq_ignore_ascii_case(&ed))
                                .or_else(|| pos_resp.positions.first())
                            {
                                has_server_pos = true;
                                let target_ms = latest.offset_ms.max(0) as u64;
                                current_ms.set(target_ms);
                                sync_status.set(format!("Resumed @ {}", format_duration_ms(target_ms)));
                                if let Some(el) = audio_ref.get_untracked() {
                                    el.set_current_time(target_ms as f64 / 1000.0);
                                }
                            }
                        }
                    }
                }
                Err(e) => {
                    if load_generation.try_get_untracked() != Some(load_gen) {
                        return;
                    }
                    if is_network_error(&e) {
                        state.mark_offline(e.clone());
                    }
                    error_msg.set(Some(format!("Failed loading book #{id}: {e}")));
                }
            }
            if load_generation.try_get_untracked() != Some(load_gen) {
                return;
            }
            if let Ok(ch) = client.book_chapters(id).await {
                if load_generation.try_get_untracked() != Some(load_gen) {
                    return;
                }
                let has_local_pos = pending_restore_pos.try_get_untracked().flatten().is_some();
                if !has_local_pos && !has_server_pos && !ch.chapters.is_empty() {
                    let smart_ch = choose_initial_story_chapter(&ch.chapters);
                    let _ = text_chapter_idx.try_set(smart_ch);
                }
                let _ = chapters.try_set(ch.chapters);
            }
            if load_generation.try_get_untracked() != Some(load_gen) {
                return;
            }
            refresh_annotations(id);
            load_readalong(id, ed);
            let _ = loading.try_set(false);
        });
    });

    // Persist exact local (chapter_index, passage_idx, page_index) per book ID in localStorage,
    // and push live ReadingProgressRecord into shared AppState for Library's Continue Reading strip.
    Effect::new(move |_| {
        let id = book_id.get();
        let ch = current_chapter_idx.get();
        let p_idx = active_idx.get();
        let pg = current_page.get();
        let tel = telemetry.get();
        let ch_title = current_chapter_title.get();
        let is_last_ch = next_chapter_summary.get().is_none() && !chapters.get().is_empty();
        let total_p = total_pages.get().max(1);
        if loading.get()
            || content_loading.get()
            || bundle.get().is_none()
            || pending_restore_pos.get_untracked().is_some()
        {
            return;
        }
        save_local_pos(
            id,
            LocalBookPosition {
                chapter_index: ch,
                passage_idx: p_idx,
                page_index: pg,
            },
        );
        let finished = tel.percent_complete >= 99.0 || (is_last_ch && pg + 1 >= total_p);
        state.record_reading_progress(ReadingProgressRecord {
            book_id: id,
            chapter_index: ch,
            chapter_title: ch_title,
            passage_idx: p_idx,
            percent: tel.percent_complete,
            eta_label: tel.book_eta,
            updated_at_ms: js_sys::Date::now() as i64,
            finished,
        });
        let cur_key = (id, ch, p_idx);
        let prev_key = last_counted_passage.get_untracked();
        if prev_key != Some(cur_key) {
            last_counted_passage.set(Some(cur_key));
            if prev_key.is_some() {
                let today = today_iso_local();
                let _ = state.reading_stats.try_update(|stats| {
                    advance_reading_streak(stats, &today, 0, 1);
                });
                state.save_reading_stats();
            }
        }
    });

    // Update focus ruler vertical band when active passage changes (e.g. via j/k or page turn).
    Effect::new(move |_| {
        let idx = active_idx.get();
        let _pg = current_page.get();
        if !layout_extra.get().focus_ruler {
            return;
        }
        if let Some(el) = article_ref.get_untracked()
            && let Some(y) = passage_center_y(el.as_ref(), idx)
        {
            focus_ruler_y_px.set(y);
        }
    });

    let seek_to_index = move |idx: usize| {
        if is_text_only.get_untracked() {
            let max_idx = bundle
                .get_untracked()
                .map(|b| b.intervals.len().saturating_sub(1))
                .unwrap_or(0);
            let target = idx.min(max_idx);
            active_idx.set(target);
            if prefs.get_untracked().layout == ReaderLayoutMode::Paged {
                current_page.set(page_index_for_interval(&page_slices.get_untracked(), target));
            }
            return;
        }
        let (starts, _) = cumulative_starts.get_untracked();
        if let Some(&start_ms) = starts.get(idx) {
            active_idx.set(idx);
            current_ms.set(start_ms);
            if prefs.get_untracked().layout == ReaderLayoutMode::Paged {
                current_page.set(page_index_for_interval(&page_slices.get_untracked(), idx));
            }
            if has_audio_src() && let Some(el) = audio_ref.get_untracked() {
                el.set_current_time(start_ms as f64 / 1000.0);
                play_audio_safe(&el);
                is_playing.set(true);
                update_media_position_state(&el, true);
            }
            push_sync_position(start_ms as i64, true);
        }
    };

    let jump_to_chapter_index_with_history = move |target_ch_idx: usize, record_history: bool| {
        let from_loc = JumpLocation {
            chapter_index: current_chapter_idx.get_untracked(),
            passage_idx: active_idx.get_untracked(),
        };
        if is_text_only.get_untracked() {
            let id = book_id.get_untracked();
            if record_history {
                jump_history.update(|h| {
                    h.push_jump(
                        from_loc,
                        JumpLocation {
                            chapter_index: target_ch_idx,
                            passage_idx: 0,
                        },
                    )
                });
            }
            load_chapter_text(id, target_ch_idx, true);
            return;
        }
        let ch_list = chapters.get_untracked();
        let target_title = ch_list
            .iter()
            .find(|c| c.index == target_ch_idx)
            .map(|c| c.title.clone());
        if let Some(rd) = bundle.get_untracked() {
            let pos = target_title
                .as_deref()
                .and_then(|tt| {
                    rd.intervals
                        .iter()
                        .position(|iv| iv.passage.chapter.trim().eq_ignore_ascii_case(tt.trim()))
                })
                .or_else(|| {
                    rd.intervals
                        .iter()
                        .position(|iv| chapter_index_for_title(&ch_list, &iv.passage.chapter) == target_ch_idx)
                });
            if let Some(i) = pos {
                if record_history {
                    jump_history.update(|h| {
                        h.push_jump(
                            from_loc,
                            JumpLocation {
                                chapter_index: target_ch_idx,
                                passage_idx: i,
                            },
                        )
                    });
                }
                seek_to_index(i);
                return;
            }
        }
        if record_history {
            jump_history.update(|h| {
                h.push_jump(
                    from_loc,
                    JumpLocation {
                        chapter_index: target_ch_idx,
                        passage_idx: 0,
                    },
                )
            });
        }
        // Fallback: load chapter text directly even if read-along doesn't include it.
        load_chapter_text(book_id.get_untracked(), target_ch_idx, true);
    };

    let jump_to_chapter_index = move |target_ch_idx: usize| {
        jump_to_chapter_index_with_history(target_ch_idx, true);
    };

    let step_chapter = move |delta: isize| {
        if is_text_only.get_untracked() {
            let ch_list = chapters.get_untracked();
            let total = chapter_content
                .get_untracked()
                .map(|c| c.total_chapters)
                .filter(|&t| t > 0)
                .unwrap_or(ch_list.len());
            if total == 0 {
                return;
            }
            let cur = text_chapter_idx.get_untracked();
            let next = (cur as isize + delta).clamp(0, total.saturating_sub(1) as isize) as usize;
            if next != cur {
                load_chapter_text(book_id.get_untracked(), next, true);
            }
            return;
        }
        let pts = chapter_jump_points.get_untracked();
        if pts.is_empty() {
            return;
        }
        let cur = active_idx.get_untracked();
        let cur_pos = pts
            .iter()
            .rposition(|(start, _)| *start <= cur)
            .unwrap_or(0);
        let next_pos = (cur_pos as isize + delta).clamp(0, (pts.len() - 1) as isize) as usize;
        seek_to_index(pts[next_pos].0);
    };

    let skip_seconds = move |delta_s: f64| {
        if let Some(el) = audio_ref.get_untracked() {
            let next = (el.current_time() + delta_s).max(0.0);
            let dur = el.duration();
            el.set_current_time(if dur.is_finite() { next.min(dur) } else { next });
        }
    };

    let set_sleep_timer = move |mode: SleepTimerMode| {
        sleep_mode.set(mode);
        let timer_gen = sleep_generation.get_untracked() + 1;
        sleep_generation.set(timer_gen);

        match mode {
            SleepTimerMode::Off => {
                sleep_remaining_s.set(0);
            }
            SleepTimerMode::EndOfChapter => {
                sleep_remaining_s.set(0);
                sleep_start_chapter.set(current_chapter_idx.get_untracked());
                state.push_toast("Sleep timer: pausing at end of chapter", ToastKind::Info);
            }
            SleepTimerMode::Minutes15 | SleepTimerMode::Minutes30 => {
                let secs = if mode == SleepTimerMode::Minutes15 {
                    15 * 60
                } else {
                    30 * 60
                };
                sleep_remaining_s.set(secs);
                state.push_toast(
                    format!("Sleep timer set for {} minutes", secs / 60),
                    ToastKind::Info,
                );
                spawn_local(async move {
                    let mut left = secs;
                    while left > 0 {
                        TimeoutFuture::new(1000).await;
                        if sleep_generation.try_get_untracked() != Some(timer_gen) {
                            return;
                        }
                        left -= 1;
                        let _ = sleep_remaining_s.try_set(left);
                    }
                    if sleep_generation.try_get_untracked() == Some(timer_gen) {
                        if let Some(Some(el)) = audio_ref.try_get_untracked() {
                            let _ = el.pause();
                            let _ = is_playing.try_set(false);
                            update_media_position_state(&el, false);
                        }
                        let _ = sleep_mode.try_set(SleepTimerMode::Off);
                        state.push_toast("Sleep timer expired — playback paused", ToastKind::Info);
                    }
                });
            }
        }
    };

    // Pause cleanly when chapter changes while EndOfChapter sleep timer is armed
    Effect::new(move |_| {
        let ch = current_chapter_idx.get();
        if sleep_mode.get_untracked() == SleepTimerMode::EndOfChapter
            && ch != sleep_start_chapter.get_untracked()
        {
            if let Some(el) = audio_ref.get_untracked() {
                let _ = el.pause();
                is_playing.set(false);
                update_media_position_state(&el, false);
            }
            sleep_mode.set(SleepTimerMode::Off);
            state.push_toast("End of chapter reached — playback paused", ToastKind::Info);
        }
    });

    let save_annotation_with_quote =
        move |idx: usize, kind: &str, color: &str, note: String, quote_override: Option<String>| {
            let id = book_id.get_untracked();
            let ch_list = chapters.get_untracked();
            let (ch_idx, start_off, end_off, passage_quote) = bundle
                .get_untracked()
                .and_then(|rd| {
                    let iv = rd.intervals.get(idx)?;
                    let c_idx = chapter_index_for_title(&ch_list, &iv.passage.chapter);
                    let q = iv.passage.text.clone();
                    let s = iv.passage.source_start.unwrap_or(idx);
                    let e = iv.passage.source_end.unwrap_or(s + q.chars().count());
                    Some((c_idx as i64, s as i64, e.max(s) as i64, q))
                })
                .unwrap_or((0, idx as i64, idx as i64, String::new()));

            let quote = quote_override
                .and_then(|q| normalize_selection_text(&q))
                .unwrap_or(passage_quote);

            let req = CreateAnnotationRequest {
                chapter_index: ch_idx,
                start_offset: start_off,
                end_offset: end_off,
                color: normalize_annotation_color(color).to_string(),
                kind: kind.to_string(),
                quote,
                note,
            };
            let label = annotation_kind_label(kind);
            let client = state.client();
            spawn_local(async move {
                match client.create_annotation(id, &req).await {
                    Ok(resp) => {
                        annotations.update(|list| list.push(resp.annotation));
                        composer_idx.set(None);
                        composer_note.set(String::new());
                        composer_quote.set(None);
                        state.push_toast(format!("{label} saved"), ToastKind::Ok);
                    }
                    Err(e) => {
                        state.push_toast(format!("Failed saving {label}: {e}"), ToastKind::Error)
                    }
                }
            });
        };

    let save_annotation = move |idx: usize, kind: &str, color: &str, note: String| {
        save_annotation_with_quote(idx, kind, color, note, None);
    };

    let delete_annotation = move |ann_id: i64| {
        let id = book_id.get_untracked();
        let client = state.client();
        spawn_local(async move {
            match client.delete_annotation(id, ann_id).await {
                Ok(_) => {
                    annotations.update(|list| list.retain(|a| a.id != ann_id));
                    state.push_toast("Annotation removed", ToastKind::Info);
                }
                Err(e) => state.push_toast(format!("Delete failed: {e}"), ToastKind::Error),
            }
        });
    };

    let toggle_bookmark_at = move |idx: usize| {
        let existing_id = annotations_by_passage
            .get_untracked()
            .get(&idx)
            .and_then(|list| list.iter().find(|a| a.kind == "bookmark").map(|a| a.id));
        if let Some(ann_id) = existing_id {
            delete_annotation(ann_id);
            announcer.announce_polite("Bookmark removed from active passage");
        } else {
            save_annotation(idx, "bookmark", "blue", String::new());
            announcer.announce_polite("Bookmark added to active passage");
        }
    };

    let open_search_drawer = move || {
        drawer_tab.set(DrawerTab::Search);
        drawer_open.set(true);
        spawn_local(async move {
            TimeoutFuture::new(0).await;
            focus_element_by_id("reader-search-input");
        });
    };

    let scroll_to_search_match_idx = move |target_match_idx: usize| {
        let (starts, total) = chapter_search_counts.get_untracked();
        if total == 0 {
            return;
        }
        let clamped = target_match_idx % total;
        active_search_match_idx.set(clamped);
        let Some(term) = active_search_term.get_untracked() else {
            return;
        };
        let Some(rd) = bundle.get_untracked() else {
            return;
        };
        let mut target_passage = 0usize;
        for (i, iv) in rd.intervals.iter().enumerate() {
            let start = starts.get(i).copied().unwrap_or(0);
            let count = count_literal_matches_ci(&iv.passage.text, &term);
            if count > 0 && clamped >= start && clamped < start + count {
                target_passage = i;
                break;
            }
        }
        active_idx.set(target_passage);
        if should_use_two_column_paged(prefs.get_untracked().layout, vertical_rl.get_untracked()) {
            current_page.set(page_index_for_interval(
                &page_slices.get_untracked(),
                target_passage,
            ));
            page_turn_toggle.update(|v| *v = !*v);
        }
        spawn_local(async move {
            TimeoutFuture::new(35).await;
            let Some(Some(el)) = article_ref.try_get_untracked() else {
                return;
            };
            if let Ok(Some(mark)) = el.query_selector(".reader-search-hit-active") {
                mark.scroll_into_view();
            } else {
                scroll_passage_into_view(el.as_ref(), target_passage);
            }
        });
    };

    let step_search_match = move |delta: isize| {
        let (_, total) = chapter_search_counts.get_untracked();
        if total == 0 {
            return;
        }
        let cur = active_search_match_idx.get_untracked() as isize;
        let next = (cur + delta).rem_euclid(total as isize) as usize;
        scroll_to_search_match_idx(next);
    };

    let apply_scrubber_fraction = move |frac: f64, scroll_now: bool| {
        let f = frac.clamp(0.0, 1.0);
        scrubber_preview_pct.set(Some(f * 100.0));
        let is_paged = should_use_two_column_paged(
            prefs.get_untracked().layout,
            vertical_rl.get_untracked(),
        );
        if is_paged {
            let total_p = total_pages.get_untracked().max(1);
            let target_page = scrubber_target_index(f, total_p);
            current_page.set(target_page);
            if let Some(rd) = bundle.get_untracked()
                && !rd.intervals.is_empty()
            {
                let slices = page_slices.get_untracked();
                let target_idx = slices
                    .get(target_page)
                    .map(|&(start, _)| start)
                    .unwrap_or(0)
                    .min(rd.intervals.len() - 1);
                active_idx.set(target_idx);
            }
        } else if let Some(rd) = bundle.get_untracked()
            && !rd.intervals.is_empty()
        {
            let target_idx = scrubber_target_index(f, rd.intervals.len());
            active_idx.set(target_idx);
            if scroll_now && let Some(el) = article_ref.get_untracked() {
                scroll_passage_into_view(el.as_ref(), target_idx);
            }
        }
    };

    let scrubber_fraction_from_x = move |client_x: f64| -> Option<f64> {
        let el = scrubber_ref.get_untracked()?;
        let (left, _, width, _) = element_rect_bounds(el.as_ref());
        if width <= 0.0 {
            return None;
        }
        Some(scrubber_fraction(client_x, left, width))
    };

    let jump_to_passage_with_scroll_opt = move |target_idx: usize, record_history: bool| {
        if record_history {
            let ch = current_chapter_idx.get_untracked();
            let from_loc = JumpLocation {
                chapter_index: ch,
                passage_idx: active_idx.get_untracked(),
            };
            jump_history.update(|h| {
                h.push_jump(
                    from_loc,
                    JumpLocation {
                        chapter_index: ch,
                        passage_idx: target_idx,
                    },
                )
            });
        }
        active_idx.set(target_idx);
        if should_use_two_column_paged(prefs.get_untracked().layout, vertical_rl.get_untracked()) {
            current_page.set(page_index_for_interval(
                &page_slices.get_untracked(),
                target_idx,
            ));
        }
        spawn_local(async move {
            TimeoutFuture::new(0).await;
            if let Some(Some(el)) = article_ref.try_get_untracked() {
                scroll_passage_into_view(el.as_ref(), target_idx);
            }
        });
    };

    let jump_to_passage_with_scroll = move |target_idx: usize| {
        jump_to_passage_with_scroll_opt(target_idx, true);
    };

    let navigate_jump_location = move |loc: JumpLocation| {
        if is_text_only.get_untracked() && loc.chapter_index != current_chapter_idx.get_untracked() {
            pending_restore_pos.set(Some(LocalBookPosition {
                chapter_index: loc.chapter_index,
                passage_idx: loc.passage_idx,
                page_index: page_index_for_interval(&page_slices.get_untracked(), loc.passage_idx),
            }));
            load_chapter_text(book_id.get_untracked(), loc.chapter_index, false);
        } else {
            jump_to_passage_with_scroll_opt(loc.passage_idx, false);
        }
    };

    let jump_history_back = move || {
        let mut target = None;
        jump_history.update(|h| target = h.go_back());
        if let Some(loc) = target {
            navigate_jump_location(loc);
            announcer.announce_polite(&format!(
                "Jumped back to Chapter {}, passage {}",
                loc.chapter_index + 1,
                loc.passage_idx + 1
            ));
        }
    };

    let jump_history_forward = move || {
        let mut target = None;
        jump_history.update(|h| target = h.go_forward());
        if let Some(loc) = target {
            navigate_jump_location(loc);
            announcer.announce_polite(&format!(
                "Jumped forward to Chapter {}, passage {}",
                loc.chapter_index + 1,
                loc.passage_idx + 1
            ));
        }
    };

    let run_book_discuss = move || {
        let q = discuss_input.get_untracked().trim().to_string();
        if q.is_empty() || discuss_busy.get_untracked() {
            return;
        }
        let id = book_id.get_untracked();
        let ch_idx = current_chapter_idx.get_untracked();
        let spoiler_safe = discuss_spoiler_safe.get_untracked();
        let selected_passage = discuss_passage
            .get_untracked()
            .filter(|s| !s.trim().is_empty());
        let mut history_payload: Vec<DiscussMessageDto> = discuss_history
            .get_untracked()
            .into_iter()
            .filter(|m| {
                let r = m.role.as_str();
                (r == "user" || r == "assistant") && !m.content.trim().is_empty()
            })
            .collect();
        if history_payload.len() > MAX_DISCUSS_HISTORY_CLIENT {
            let skip = history_payload.len() - MAX_DISCUSS_HISTORY_CLIENT;
            history_payload.drain(0..skip);
        }
        let payload = DiscussBookHttpRequestDto {
            question: q.clone(),
            chapter_index: ch_idx,
            max_chapter: if spoiler_safe { Some(ch_idx) } else { None },
            selected_passage,
            history: history_payload,
            model: None,
            spoiler_safe: Some(spoiler_safe),
        };
        let path = format!("/api/books/{id}/discuss");
        let url = untrack(|| state.api_url(&path));
        let token = state.token.get_untracked();
        let use_include_creds = !state.api_base_url.get_untracked().trim().is_empty();
        discuss_busy.set(true);
        discuss_error.set(None);
        discuss_history.update(|h| {
            h.push(DiscussMessageDto {
                role: "user".to_string(),
                content: q,
            });
        });
        discuss_input.set(String::new());
        spawn_local(async move {
            match post_book_discuss(url, token, use_include_creds, &payload).await {
                Ok(resp) => {
                    discuss_last_meta.set(Some((
                        resp.model,
                        resp.latency_ms,
                        resp.chapters_included,
                        resp.fallback_used,
                    )));
                    let _ = resp.max_chapter;
                    let _ = resp.spoiler_safe;
                    discuss_history.update(|h| {
                        h.push(DiscussMessageDto {
                            role: "assistant".to_string(),
                            content: resp.answer,
                        });
                    });
                }
                Err(e) => {
                    discuss_error.set(Some(format!("Discussion request failed: {e}")));
                }
            }
            discuss_busy.set(false);
        });
    };

    let run_multi_lookup = move || {
        let q = lookup_query.get_untracked().trim().to_string();
        if q.is_empty() || lookup_busy.get_untracked() {
            return;
        }
        let src = lookup_source.get_untracked();
        let lang = lookup_lang.get_untracked();
        let path = format!(
            "/api/lookup?q={}&source={}&lang={}",
            percent_encode_query(&q),
            percent_encode_query(&src),
            percent_encode_query(&lang),
        );
        let url = untrack(|| state.api_url(&path));
        let token = state.token.get_untracked();
        let use_include_creds = !state.api_base_url.get_untracked().trim().is_empty();
        lookup_busy.set(true);
        lookup_error.set(None);
        spawn_local(async move {
            match fetch_lookup(url, token, use_include_creds).await {
                Ok(resp) => lookup_result.set(Some(resp)),
                Err(e) => {
                    lookup_result.set(None);
                    lookup_error.set(Some(format!("Lookup failed: {e}")));
                }
            }
            lookup_busy.set(false);
        });
    };

    let on_export_markdown = move |_| {
        let id = book_id.get_untracked();
        let title = book
            .get_untracked()
            .map(|b| b.title)
            .unwrap_or_else(|| format!("book-{id}"));
        let filename = safe_export_slug(&title);
        let client = state.client();
        exporting_md.set(true);
        spawn_local(async move {
            match client.export_annotations_md(id).await {
                Ok(md) => {
                    if trigger_markdown_download(&filename, &md) {
                        state.push_toast(
                            format!("Exported Obsidian Markdown ({filename})"),
                            ToastKind::Ok,
                        );
                    } else if let Some(win) = web_sys::window() {
                        let promise = win.navigator().clipboard().write_text(&md);
                        let _ = wasm_bindgen_futures::JsFuture::from(promise).await;
                        state.push_toast("Markdown copied to clipboard", ToastKind::Ok);
                    }
                }
                Err(e) => state.push_toast(format!("Export failed: {e}"), ToastKind::Error),
            }
            exporting_md.set(false);
        });
    };

    let run_book_search = move || {
        let q = search_query.get_untracked().trim().to_string();
        if q.is_empty() {
            return;
        }
        let id = book_id.get_untracked();
        let client = state.client();
        search_busy.set(true);
        search_ran.set(true);
        spawn_local(async move {
            match client.search_book(id, &q).await {
                Ok(resp) => search_results.set(resp.results),
                Err(e) => {
                    search_results.set(Vec::new());
                    state.push_toast(format!("Search failed: {e}"), ToastKind::Error);
                }
            }
            search_busy.set(false);
        });
    };

    let run_fictionary = move || {
        let q = fict_query.get_untracked().trim().to_string();
        if q.is_empty() {
            return;
        }
        let id = book_id.get_untracked();
        let max_ch = current_chapter_idx.get_untracked();
        let client = state.client();
        fict_busy.set(true);
        fict_ran.set(true);
        fict_max_ch.set(max_ch);
        spawn_local(async move {
            match client.fictionary_lookup(id, &q, max_ch).await {
                Ok(resp) => {
                    fict_max_ch.set(resp.max_chapter);
                    fict_entries.set(resp.entries);
                }
                Err(e) => {
                    fict_entries.set(Vec::new());
                    state.push_toast(format!("Fictionary lookup failed: {e}"), ToastKind::Error);
                }
            }
            fict_busy.set(false);
        });
    };

    let on_time_update = move |_| {
        let Some(el) = audio_ref.get_untracked() else {
            return;
        };
        let ms = (el.current_time().max(0.0) * 1000.0).round() as u64;
        current_ms.set(ms);
        let (_, ends) = cumulative_starts.get_untracked();
        if let Some(idx) = active_interval_index(&ends, ms) {
            active_idx.set(idx);
            if prefs.get_untracked().layout == ReaderLayoutMode::Paged {
                let target_page = page_index_for_interval(&page_slices.get_untracked(), idx);
                if current_page.get_untracked() != target_page {
                    current_page.set(target_page);
                }
            }
        }
        update_media_position_state(&el, !el.paused());
        push_sync_position(ms as i64, false);
    };

    // ---- Blind-First Read-Aloud (Neural Qwen3-TTS/OmniVoice + Web Speech API fallback) & "Where am I?" ----
    let speak_paragraph_at: StoredValue<Option<std::rc::Rc<dyn Fn(usize)>>, LocalStorage> =
        StoredValue::new_local(None);
    let stop_read_aloud = move || {
        ra_gen.update(|g| *g += 1);
        ra_playing.set(false);
        ra_paused.set(false);
        ra_status.set("Stopped".to_string());
        stop_speaking();
        if let Some(el) = ra_audio_el.try_update_value(|s| s.take()).flatten() {
            let _ = el.pause();
        }
        if let Some(prev_url) = ra_audio_url.get_untracked() {
            let _ = Url::revoke_object_url(&prev_url);
            ra_audio_url.set(None);
        }
    };

    let build_where_am_i = move || -> String {
        let title = book
            .get_untracked()
            .map(|b| b.title)
            .unwrap_or_else(|| format!("Book {}", book_id.get_untracked()));
        let ch_list = chapters.get_untracked();
        let ch_idx = current_chapter_idx.get_untracked();
        let total_ch = ch_list.len().max(1);
        let ch_title = ch_list
            .iter()
            .find(|c| c.index == ch_idx)
            .map(|c| c.title.clone())
            .or_else(|| {
                bundle
                    .get_untracked()
                    .and_then(|rd| rd.intervals.get(active_idx.get_untracked()).map(|iv| iv.passage.chapter.clone()))
            })
            .unwrap_or_default();
        let tel = telemetry.get_untracked();
        if ch_title.is_empty() {
            format!(
                "{title}. Chapter {} of {total_ch}. {:.0} percent complete. Chapter time left: {}. Book time left: {}.",
                ch_idx + 1,
                tel.percent_complete,
                tel.chapter_eta,
                tel.book_eta
            )
        } else {
            format!(
                "{title}. Chapter {} of {total_ch}: {ch_title}. {:.0} percent complete. Chapter time left: {}. Book time left: {}.",
                ch_idx + 1,
                tel.percent_complete,
                tel.chapter_eta,
                tel.book_eta
            )
        }
    };

    let announce_where_am_i = move || {
        let msg = build_where_am_i();
        announcer.speak_and_announce(&msg);
        state.push_toast(msg, ToastKind::Info);
    };

    let ra_runner = std::rc::Rc::new(move |idx: usize| {
        let Some(rd) = bundle.get_untracked() else {
            let fallback = format!(
                "No read-along text loaded yet. {}",
                build_where_am_i()
            );
            ra_playing.set(false);
            ra_paused.set(false);
            ra_status.set("No paragraphs loaded".to_string());
            announcer.speak_and_announce(&fallback);
            return;
        };
        if rd.intervals.is_empty() || idx >= rd.intervals.len() {
            ra_playing.set(false);
            ra_paused.set(false);
            ra_status.set("End of chapter text reached".to_string());
            announcer.announce_polite("Reached end of available text.");
            return;
        }
        let iv = &rd.intervals[idx];
        let total_p = rd.intervals.len();
        // Flatten ruby annotations so Kanji/furigana is spoken cleanly once without duplication.
        let spoken_text = calibre_i18n::flatten_ruby_for_tts(&iv.passage.text);
        active_idx.set(idx);
        if prefs.get_untracked().layout == ReaderLayoutMode::Paged {
            current_page.set(page_index_for_interval(&page_slices.get_untracked(), idx));
        }
        let next_gen = ra_gen.get_untracked() + 1;
        ra_gen.set(next_gen);
        ra_playing.set(true);
        ra_paused.set(false);

        if let Some(el) = ra_audio_el.try_update_value(|s| s.take()).flatten() {
            let _ = el.pause();
        }
        stop_speaking();

        let rate = a11y_prefs.get_untracked().speech_rate;
        let next_cb = speak_paragraph_at.get_value();
        let next_cb_fb = next_cb.clone();
        let use_neural = neural_tts_enabled.get_untracked();

        if use_neural {
            ra_status.set(format!("Neural TTS synthesizing para {} of {total_p}…", idx + 1));
            let client = state.client();
            let active_voice = crate::state::load_storage("calibre_web_default_voice_id");
            let lang = state.ui_lang.get_untracked();
            let spoken_for_req = spoken_text.clone();
            spawn_local(async move {
                let req = TtsSpeakRequestDto {
                    text: spoken_for_req,
                    voice_id: active_voice,
                    engine: None,
                    language: Some(lang),
                };
                match client.tts_speak_wav(&req).await {
                    Ok(wav) if ra_gen.get_untracked() == next_gen => {
                        let arr = js_sys::Uint8Array::from(wav.as_slice());
                        let parts = js_sys::Array::of1(&arr.buffer());
                        let bag = BlobPropertyBag::new();
                        bag.set_type("audio/wav");
                        if let Ok(blob) = Blob::new_with_buffer_source_sequence_and_options(&parts, &bag)
                            && let Ok(obj_url) = Url::create_object_url_with_blob(&blob)
                            && let Ok(audio) = web_sys::HtmlAudioElement::new_with_src(&obj_url)
                        {
                            if let Some(prev) = ra_audio_url.get_untracked() {
                                let _ = Url::revoke_object_url(&prev);
                            }
                            ra_audio_url.set(Some(obj_url.clone()));
                            let _ = audio.set_playback_rate(rate as f64);
                            let on_end = Closure::once_into_js(move || {
                                let _ = Url::revoke_object_url(&obj_url);
                                if ra_gen.get_untracked() == next_gen
                                    && ra_playing.get_untracked()
                                    && !ra_paused.get_untracked()
                                {
                                    if let Some(cb) = next_cb {
                                        cb(idx + 1);
                                    }
                                }
                            });
                            audio.set_onended(Some(on_end.unchecked_ref()));
                            play_audio_safe(&audio);
                            ra_audio_el.set_value(Some(audio));
                            ra_status.set(format!("Neural Read-Aloud · para {} of {total_p}", idx + 1));
                            return;
                        }
                    }
                    _ => {}
                }
                if ra_gen.get_untracked() != next_gen {
                    return;
                }
                // Graceful fallback to offline browser Web Speech API
                ra_status.set(format!("Browser speech (offline fallback) · para {} of {total_p}", idx + 1));
                let started = speak_text_with_onend(&spoken_text, rate, move || {
                    if ra_gen.get_untracked() == next_gen
                        && ra_playing.get_untracked()
                        && !ra_paused.get_untracked()
                    {
                        if let Some(cb) = next_cb_fb {
                            cb(idx + 1);
                        }
                    }
                });
                if !started {
                    announcer.announce_polite(&format!("Paragraph {} of {total_p}: {spoken_text}", idx + 1));
                }
            });
            return;
        }

        ra_status.set(format!("Reading paragraph {} of {total_p}", idx + 1));
        let started = speak_text_with_onend(&spoken_text, rate, move || {
            if ra_gen.get_untracked() == next_gen && ra_playing.get_untracked() && !ra_paused.get_untracked() {
                if let Some(cb) = next_cb {
                    cb(idx + 1);
                }
            }
        });
        if !started {
            announcer.announce_polite(&format!("Paragraph {} of {total_p}: {spoken_text}", idx + 1));
            ra_status.set(format!("Paragraph {} of {total_p} (speech engine unavailable)", idx + 1));
        }
    });
    speak_paragraph_at.set_value(Some(ra_runner));

    let speak_selected_text = move |raw_text: String| {
        let Some(clean) = normalize_selection_text(&raw_text) else {
            return;
        };
        let spoken_text = calibre_i18n::flatten_ruby_for_tts(&clean);
        let next_gen = ra_gen.get_untracked() + 1;
        ra_gen.set(next_gen);
        ra_playing.set(true);
        ra_paused.set(false);

        if let Some(el) = ra_audio_el.try_update_value(|s| s.take()).flatten() {
            let _ = el.pause();
        }
        stop_speaking();

        let rate = a11y_prefs.get_untracked().speech_rate;
        let use_neural = neural_tts_enabled.get_untracked();

        if use_neural {
            ra_status.set("Neural TTS synthesizing selection…".to_string());
            let client = state.client();
            let active_voice = crate::state::load_storage("calibre_web_default_voice_id");
            let lang = state.ui_lang.get_untracked();
            let spoken_for_req = spoken_text.clone();
            spawn_local(async move {
                let req = TtsSpeakRequestDto {
                    text: spoken_for_req,
                    voice_id: active_voice,
                    engine: None,
                    language: Some(lang),
                };
                match client.tts_speak_wav(&req).await {
                    Ok(wav) if ra_gen.get_untracked() == next_gen => {
                        let arr = js_sys::Uint8Array::from(wav.as_slice());
                        let parts = js_sys::Array::of1(&arr.buffer());
                        let bag = BlobPropertyBag::new();
                        bag.set_type("audio/wav");
                        if let Ok(blob) =
                            Blob::new_with_buffer_source_sequence_and_options(&parts, &bag)
                            && let Ok(obj_url) = Url::create_object_url_with_blob(&blob)
                            && let Ok(audio) = web_sys::HtmlAudioElement::new_with_src(&obj_url)
                        {
                            if let Some(prev) = ra_audio_url.get_untracked() {
                                let _ = Url::revoke_object_url(&prev);
                            }
                            ra_audio_url.set(Some(obj_url.clone()));
                            let _ = audio.set_playback_rate(rate as f64);
                            let on_end = Closure::once_into_js(move || {
                                let _ = Url::revoke_object_url(&obj_url);
                                if ra_gen.get_untracked() == next_gen {
                                    ra_playing.set(false);
                                    ra_paused.set(false);
                                    ra_status.set("Finished reading selection".to_string());
                                }
                            });
                            audio.set_onended(Some(on_end.unchecked_ref()));
                            play_audio_safe(&audio);
                            ra_audio_el.set_value(Some(audio));
                            ra_status.set("Neural Read-Aloud · selection".to_string());
                            return;
                        }
                    }
                    _ => {}
                }
                if ra_gen.get_untracked() != next_gen {
                    return;
                }
                ra_status.set("Browser speech (offline fallback) · selection".to_string());
                let started = speak_text_with_onend(&spoken_text, rate, move || {
                    if ra_gen.get_untracked() == next_gen {
                        ra_playing.set(false);
                        ra_paused.set(false);
                        ra_status.set("Finished reading selection".to_string());
                    }
                });
                if !started {
                    announcer.announce_polite(&format!("Selected text: {spoken_text}"));
                    ra_playing.set(false);
                    ra_paused.set(false);
                    ra_status.set("Speech engine unavailable".to_string());
                }
            });
            return;
        }

        ra_status.set("Reading selection aloud".to_string());
        let started = speak_text_with_onend(&spoken_text, rate, move || {
            if ra_gen.get_untracked() == next_gen {
                ra_playing.set(false);
                ra_paused.set(false);
                ra_status.set("Finished reading selection".to_string());
            }
        });
        if !started {
            announcer.announce_polite(&format!("Selected text: {spoken_text}"));
            ra_playing.set(false);
            ra_paused.set(false);
            ra_status.set("Speech engine unavailable".to_string());
        }
    };

    let refresh_selection_popover = move || {
        let Some(article_el) = article_ref.get_untracked() else {
            selection_popover.set(None);
            sel_note_open.set(false);
            sel_note_text.set(String::new());
            return;
        };
        let pop_el = popover_ref.get_untracked();
        let next = inspect_reader_selection(
            article_el.as_ref(),
            pop_el.as_deref().map(|el| el.as_ref()),
            active_idx.get_untracked(),
        );
        if next.is_none() {
            sel_note_open.set(false);
            sel_note_text.set(String::new());
        }
        selection_popover.set(next);
    };

    let copy_quote_citation = move |quote: String| {
        let id = book_id.get_untracked();
        let (title, author) = book
            .get_untracked()
            .map(|b| {
                let a = b.primary_author();
                (b.title, a)
            })
            .unwrap_or_else(|| (format!("Book #{id}"), String::new()));
        let citation = format_quote_citation(&quote, &title, &author);
        spawn_local(async move {
            let Some(win) = web_sys::window() else {
                state.push_toast("Clipboard unavailable", ToastKind::Error);
                return;
            };
            let promise = win.navigator().clipboard().write_text(&citation);
            match wasm_bindgen_futures::JsFuture::from(promise).await {
                Ok(_) => state.push_toast("Quote copied to clipboard", ToastKind::Ok),
                Err(_) => state.push_toast("Failed to copy quote to clipboard", ToastKind::Error),
            }
        });
    };

    let start_or_toggle_read_aloud = move || {
        if ra_playing.get_untracked() {
            if ra_paused.get_untracked() {
                ra_paused.set(false);
                ra_status.set("Reading aloud".to_string());
                let played = ra_audio_el
                    .try_with_value(|opt| {
                        if let Some(el) = opt.as_ref() {
                            play_audio_safe(el);
                            true
                        } else {
                            false
                        }
                    })
                    .unwrap_or(false);
                if !played {
                    resume_speaking();
                }
                announcer.announce_polite("Resumed reading aloud");
            } else {
                ra_paused.set(true);
                ra_status.set("Paused".to_string());
                let paused = ra_audio_el
                    .try_with_value(|opt| {
                        if let Some(el) = opt.as_ref() {
                            let _ = el.pause();
                            true
                        } else {
                            false
                        }
                    })
                    .unwrap_or(false);
                if !paused {
                    pause_speaking();
                }
                announcer.announce_polite("Paused reading aloud");
            }
        } else if let Some(cb) = speak_paragraph_at.get_value() {
            cb(active_idx.get_untracked());
        }
    };

    let step_read_aloud_paragraph = move |delta: isize| {
        let total_p = bundle
            .get_untracked()
            .map(|rd| rd.intervals.len())
            .unwrap_or(0);
        if total_p == 0 {
            announce_where_am_i();
            return;
        }
        let target = (active_idx.get_untracked() as isize + delta)
            .clamp(0, total_p.saturating_sub(1) as isize) as usize;
        if let Some(cb) = speak_paragraph_at.get_value() {
            cb(target);
        }
    };

    // Helper for turning pages in Paged 2-column spread mode (updates progress telemetry & steps across chapters)
    let turn_page = move |action: PageTurnAction| {
        let total_p = total_pages.get_untracked().max(1);
        let cur = current_page.get_untracked();
        if action == PageTurnAction::Next && cur + 1 >= total_p {
            if let Some(next_ch) = next_chapter_summary.get_untracked() {
                page_turn_toggle.update(|v| *v = !*v);
                jump_to_chapter_index(next_ch.index);
                return;
            }
        } else if action == PageTurnAction::Prev && cur == 0 {
            if let Some(prev_ch) = prev_chapter_summary.get_untracked() {
                page_turn_toggle.update(|v| *v = !*v);
                if is_text_only.get_untracked() {
                    pending_restore_last_page.set(true);
                }
                jump_to_chapter_index(prev_ch.index);
                return;
            }
        }
        let next = page_turn_target(cur, total_p, action);
        if next != cur {
            page_turn_toggle.update(|v| *v = !*v);
        }
        current_page.set(next);
        if !is_playing.get_untracked()
            && let Some(rd) = bundle.get_untracked()
            && !rd.intervals.is_empty()
        {
            let slices = page_slices.get_untracked();
            let new_idx = if action == PageTurnAction::Last {
                rd.intervals.len() - 1
            } else {
                slices
                    .get(next)
                    .map(|&(start, _)| start)
                    .unwrap_or(0)
                    .min(rd.intervals.len() - 1)
            };
            active_idx.set(new_idx);
        }
        if let Some(win) = web_sys::window() {
            win.scroll_to_with_x_and_y(0.0, 0.0);
        }
    };

    // Keyboard shortcuts (F11 fullscreen, Esc exit, Paged nav, [/] font size, Alt+V/W)
    let listener = window_event_listener(leptos::ev::keydown, move |ev: KeyboardEvent| {
        if comic_format.get_untracked().is_some() {
            return;
        }
        if ev.alt_key() && !ev.ctrl_key() && !ev.meta_key() {
            match ev.key().to_ascii_lowercase().as_str() {
                "v" => {
                    ev.prevent_default();
                    start_or_toggle_read_aloud();
                    return;
                }
                "w" => {
                    ev.prevent_default();
                    announce_where_am_i();
                    return;
                }
                "[" => {
                    ev.prevent_default();
                    jump_history_back();
                    return;
                }
                "]" => {
                    ev.prevent_default();
                    jump_history_forward();
                    return;
                }
                _ => return,
            }
        }
        if (ev.ctrl_key() || ev.meta_key()) && !ev.alt_key() && ev.key().eq_ignore_ascii_case("f") {
            ev.prevent_default();
            open_search_drawer();
            return;
        }
        if ev.ctrl_key() || ev.meta_key() {
            return;
        }
        if ev.key() == "Escape" {
            if overflow_open.get_untracked() {
                ev.prevent_default();
                overflow_open.set(false);
                return;
            }
            if auto_scroll_active.get_untracked() {
                ev.prevent_default();
                stop_auto_scroll(true);
                return;
            }
            if lightbox.get_untracked().is_some() {
                ev.prevent_default();
                lightbox.set(None);
                return;
            }
            if active_footnote.get_untracked().is_some() {
                ev.prevent_default();
                active_footnote.set(None);
                return;
            }
            if mini_define.get_untracked().is_some() {
                ev.prevent_default();
                mini_define_gen.update(|g| *g = g.wrapping_add(1));
                mini_define.set(None);
                return;
            }
            if selection_popover.get_untracked().is_some() {
                ev.prevent_default();
                selection_popover.set(None);
                sel_note_open.set(false);
                sel_note_text.set(String::new());
                clear_window_selection();
                return;
            }
            if typo_open.get_untracked()
                || drawer_open.get_untracked()
                || composer_idx.get_untracked().is_some()
                || translate_open.get_untracked()
            {
                typo_open.set(false);
                drawer_open.set(false);
                composer_idx.set(None);
                composer_quote.set(None);
                translate_open.set(false);
                return;
            }
            if fullscreen.get_untracked() {
                ev.prevent_default();
                fullscreen.set(false);
                announcer.announce_polite("Exited distraction-free fullscreen reading mode.");
            }
            return;
        }
        if ev.key().eq_ignore_ascii_case("F11") {
            ev.prevent_default();
            toggle_fullscreen();
            return;
        }
        if let Some(target) = ev.target()
            && let Some(el) = target.dyn_ref::<web_sys::HtmlElement>()
        {
            let ce_attr = el.get_attribute("contenteditable");
            if el.is_content_editable()
                || is_editable_tag_or_attr(&el.tag_name(), ce_attr.as_deref())
            {
                return;
            }
        }
        if state.shortcuts_open.get_untracked() {
            return;
        }
        let is_paged = prefs.get_untracked().layout == ReaderLayoutMode::Paged;
        let has_audio = book
            .get_untracked()
            .and_then(|b| b.audio_format().map(|_| ()))
            .is_some();
        match ev.key().as_str() {
            " " => {
                if is_paged {
                    ev.prevent_default();
                    turn_page(if ev.shift_key() {
                        PageTurnAction::Prev
                    } else {
                        PageTurnAction::Next
                    });
                } else if has_audio
                    && let Some(el) = audio_ref.get_untracked()
                {
                    ev.prevent_default();
                    if el.paused() {
                        play_audio_safe(&el);
                        is_playing.set(true);
                        update_media_position_state(&el, true);
                    } else {
                        let _ = el.pause();
                        is_playing.set(false);
                        update_media_position_state(&el, false);
                    }
                }
            }
            "PageUp" => {
                if is_paged {
                    ev.prevent_default();
                    turn_page(PageTurnAction::Prev);
                }
            }
            "PageDown" => {
                if is_paged {
                    ev.prevent_default();
                    turn_page(PageTurnAction::Next);
                }
            }
            "Home" => {
                if is_paged {
                    ev.prevent_default();
                    turn_page(PageTurnAction::First);
                }
            }
            "End" => {
                if is_paged {
                    ev.prevent_default();
                    turn_page(PageTurnAction::Last);
                }
            }
            "ArrowLeft" => {
                if is_paged {
                    ev.prevent_default();
                    turn_page(PageTurnAction::Prev);
                } else if has_audio {
                    ev.prevent_default();
                    skip_seconds(-15.0);
                }
            }
            "ArrowRight" => {
                if is_paged {
                    ev.prevent_default();
                    turn_page(PageTurnAction::Next);
                } else if has_audio {
                    ev.prevent_default();
                    skip_seconds(30.0);
                }
            }
            "AudioVolumeUp" | "VolumeUp" => {
                ev.prevent_default();
                turn_page(PageTurnAction::Prev);
            }
            "AudioVolumeDown" | "VolumeDown" => {
                ev.prevent_default();
                turn_page(PageTurnAction::Next);
            }
            "[" => {
                ev.prevent_default();
                let next = step_font_size_px(prefs.get_untracked().font_size_px, -1);
                update_prefs(&|p| p.font_size_px = next);
                state.push_toast(format!("Font size: {next}px"), ToastKind::Info);
            }
            "]" => {
                ev.prevent_default();
                let next = step_font_size_px(prefs.get_untracked().font_size_px, 1);
                update_prefs(&|p| p.font_size_px = next);
                state.push_toast(format!("Font size: {next}px"), ToastKind::Info);
            }
            "j" => {
                if let Some(rd) = bundle.get_untracked()
                    && !rd.intervals.is_empty()
                {
                    let next = (active_idx.get_untracked() + 1).min(rd.intervals.len() - 1);
                    if is_text_only.get_untracked() {
                        active_idx.set(next);
                        if should_use_two_column_paged(prefs.get_untracked().layout, vertical_rl.get_untracked()) {
                            current_page.set(page_index_for_interval(
                                &page_slices.get_untracked(),
                                next,
                            ));
                        }
                        if let Some(el) = article_ref.get_untracked() {
                            scroll_passage_into_view(el.as_ref(), next);
                        }
                    } else {
                        seek_to_index(next);
                    }
                }
            }
            "k" => {
                if let Some(rd) = bundle.get_untracked()
                    && !rd.intervals.is_empty()
                {
                    let prev = active_idx.get_untracked().saturating_sub(1);
                    if is_text_only.get_untracked() {
                        active_idx.set(prev);
                        if should_use_two_column_paged(prefs.get_untracked().layout, vertical_rl.get_untracked()) {
                            current_page.set(page_index_for_interval(
                                &page_slices.get_untracked(),
                                prev,
                            ));
                        }
                        if let Some(el) = article_ref.get_untracked() {
                            scroll_passage_into_view(el.as_ref(), prev);
                        }
                    } else {
                        seek_to_index(prev);
                    }
                }
            }
            "f" => {
                if !is_text_only.get_untracked() {
                    ev.prevent_default();
                    edition.set("faithful".to_string());
                    state.push_toast("Edition: Faithful", ToastKind::Info);
                }
            }
            "s" => {
                if !is_text_only.get_untracked() {
                    ev.prevent_default();
                    edition.set("study".to_string());
                    state.push_toast("Edition: Study", ToastKind::Info);
                }
            }
            "/" => {
                ev.prevent_default();
                open_search_drawer();
            }
            "b" | "B" => {
                ev.prevent_default();
                toggle_bookmark_at(active_idx.get_untracked());
            }
            _ => {}
        }
    });
    let mousedown_listener = window_event_listener(leptos::ev::mousedown, move |ev| {
        if overflow_open.get_untracked() {
            let inside_overflow = overflow_ref
                .get_untracked()
                .zip(ev.target())
                .is_some_and(|(el, target)| js_element_contains(el.as_ref(), target.as_ref()));
            if !inside_overflow {
                overflow_open.set(false);
            }
        }
        if typo_open.get_untracked() {
            let inside_typo = typo_ref
                .get_untracked()
                .zip(ev.target())
                .is_some_and(|(el, target)| js_element_contains(el.as_ref(), target.as_ref()));
            let on_typo_btn = typo_btn_ref
                .get_untracked()
                .zip(ev.target())
                .is_some_and(|(el, target)| js_element_contains(el.as_ref(), target.as_ref()));
            if !inside_typo && !on_typo_btn {
                typo_open.set(false);
            }
        }
        if selection_popover.get_untracked().is_some() {
            let inside_popover = popover_ref
                .get_untracked()
                .zip(ev.target())
                .is_some_and(|(pop_el, target)| js_element_contains(pop_el.as_ref(), target.as_ref()));
            if !inside_popover {
                selection_popover.set(None);
                sel_note_open.set(false);
                sel_note_text.set(String::new());
            }
        }
        if mini_define.get_untracked().is_some() {
            let inside_mini = mini_define_ref
                .get_untracked()
                .zip(ev.target())
                .is_some_and(|(el, target)| js_element_contains(el.as_ref(), target.as_ref()));
            if !inside_mini {
                mini_define_gen.update(|g| *g = g.wrapping_add(1));
                mini_define.set(None);
            }
        }
        if active_footnote.get_untracked().is_some() {
            let inside_fn = fn_popover_ref
                .get_untracked()
                .zip(ev.target())
                .is_some_and(|(el, target)| js_element_contains(el.as_ref(), target.as_ref()));
            let on_trigger = ev
                .target()
                .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
                .and_then(|el| find_closest_footnote_trigger(&el))
                .is_some();
            if !inside_fn && !on_trigger {
                active_footnote.set(None);
            }
        }
    });
    let selectionchange_cb: StoredValue<
        Option<Closure<dyn FnMut()>>,
        LocalStorage,
    > = StoredValue::new_local(None);
    if let Some(doc) = web_sys::window().and_then(|w| w.document()) {
        let cb = Closure::wrap(Box::new(move || {
            if selection_popover.get_untracked().is_some()
                && !sel_note_open.get_untracked()
                && !has_non_empty_selection()
            {
                selection_popover.set(None);
            }
        }) as Box<dyn FnMut()>);
        let _ = doc.add_event_listener_with_callback("selectionchange", cb.as_ref().unchecked_ref());
        selectionchange_cb.set_value(Some(cb));
    }
    let hud_mouse_listener = window_event_listener(leptos::ev::mousemove, move |ev| {
        let client_y = Reflect::get(ev.as_ref(), &JsValue::from_str("clientY"))
            .ok()
            .and_then(|v| v.as_f64())
            .unwrap_or(9999.0);
        if layout_extra.get_untracked().focus_ruler && client_y.is_finite() && client_y < 5000.0 {
            focus_ruler_y_px.set(client_y.max(40.0));
        }
        if scrubber_dragging.get_untracked() {
            let client_x = Reflect::get(ev.as_ref(), &JsValue::from_str("clientX"))
                .ok()
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            if let Some(frac) = scrubber_fraction_from_x(client_x) {
                apply_scrubber_fraction(frac, true);
            }
        }
        if !fullscreen.get_untracked() {
            if hud_hover_top.get_untracked() {
                hud_hover_top.set(false);
            }
            return;
        }
        let reveal = client_y <= FULLSCREEN_HUD_REVEAL_Y_PX;
        if hud_hover_top.get_untracked() != reveal {
            hud_hover_top.set(reveal);
        }
    });
    let scrubber_up_listener = window_event_listener(leptos::ev::mouseup, move |_| {
        if scrubber_dragging.get_untracked() {
            scrubber_dragging.set(false);
            scrubber_preview_pct.set(None);
            if let Some(origin) = scrubber_drag_origin.get_untracked() {
                scrubber_drag_origin.set(None);
                let dest = JumpLocation {
                    chapter_index: current_chapter_idx.get_untracked(),
                    passage_idx: active_idx.get_untracked(),
                };
                jump_history.update(|h| h.push_jump(origin, dest));
            }
        }
    });
    let auto_scroll_wheel_listener = window_event_listener(leptos::ev::wheel, move |_| {
        stop_auto_scroll(true);
    });
    let auto_scroll_touch_listener = window_event_listener(leptos::ev::touchstart, move |_| {
        stop_auto_scroll(true);
    });
    on_cleanup(move || {
        listener.remove();
        mousedown_listener.remove();
        hud_mouse_listener.remove();
        scrubber_up_listener.remove();
        auto_scroll_wheel_listener.remove();
        auto_scroll_touch_listener.remove();
        clock_alive_cleanup.store(false, std::sync::atomic::Ordering::Relaxed);
        stats_alive_cleanup.store(false, std::sync::atomic::Ordering::Relaxed);
        let _ = mini_define_gen.try_update(|g| *g = g.wrapping_add(1));
        let _ = auto_scroll_gen.try_update(|g| *g += 1);
        apply_user_css_dom("");
        if let Some(cb) = selectionchange_cb.try_update_value(|s| s.take()).flatten()
            && let Some(doc) = web_sys::window().and_then(|w| w.document())
        {
            let _ = doc.remove_event_listener_with_callback(
                "selectionchange",
                cb.as_ref().unchecked_ref(),
            );
        }
        apply_fullscreen_dom(false);
        let _ = sleep_generation.try_update(|g| *g += 1);
        let _ = ra_gen.try_update(|g| *g += 1);
        if let Some(Some(el)) = audio_ref.try_get_untracked() {
            if !el.paused()
                && let Some(Some(b)) = book.try_get_untracked()
                && let Some(fmt) = b.audio_format()
            {
                let audio_url = state.client().format_url(b.id, &fmt.format);
                let ch_idx = current_chapter_idx.try_get_untracked().unwrap_or(0);
                let ch_title = current_chapter_title
                    .try_get_untracked()
                    .unwrap_or_else(|| format!("Chapter {}", ch_idx + 1));
                let dur = el.duration();
                state.handoff_mini_player(MiniPlayerTrack {
                    book_id: b.id,
                    book_title: b.title.clone(),
                    chapter_title: ch_title,
                    audio_url,
                    current_secs: el.current_time().max(0.0),
                    duration_secs: if dur.is_finite() { dur.max(0.0) } else { 0.0 },
                    playback_rate: el.playback_rate(),
                    playing: true,
                });
            }
            let _ = el.pause();
        }
        if let Some(el) = ra_audio_el.try_update_value(|s| s.take()).flatten() {
            let _ = el.pause();
        }
        if let Some(Some(prev_url)) = ra_audio_url.try_get_untracked() {
            let _ = Url::revoke_object_url(&prev_url);
            let _ = ra_audio_url.try_set(None);
        }
        stop_speaking();
    });

    let use_docked_toc_rail = move || {
        toc_rail_open.get() && state.is_wide_or_ultrawide() && !fullscreen.get()
    };
    let use_docked_study = move || {
        drawer_open.get()
            && state.is_wide_or_ultrawide()
            && study_pane_docked.get()
            && !fullscreen.get()
    };
    let use_docked_translate = move || {
        translate_open.get() && state.is_wide_or_ultrawide() && !fullscreen.get()
    };
    let is_docked_study_untracked = move || {
        drawer_open.get_untracked()
            && state.viewport_tier.get_untracked().is_wide_or_ultrawide()
            && study_pane_docked.get_untracked()
            && !fullscreen.get_untracked()
    };
    let close_drawer_if_modal = move || {
        if !is_docked_study_untracked() {
            drawer_open.set(false);
        }
    };
    let reader_workspace_class = move || {
        let mut cls = String::from("reader-workspace");
        if use_docked_toc_rail() {
            cls.push_str(" has-toc-rail");
        }
        if use_docked_study() {
            cls.push_str(" has-right-pane");
        }
        if use_docked_translate() {
            cls.push_str(" has-translation-docked");
        }
        cls
    };

    let reader_stage_class = move || {
        let p = prefs.get();
        let effective_layout = if should_use_two_column_paged(p.layout, vertical_rl.get()) {
            "paged"
        } else {
            "scroll"
        };
        let mut cls = format!(
            "reader-stage rtheme-{} layout-{effective_layout}",
            p.theme.as_str(),
        );
        if fullscreen.get() {
            cls.push_str(" is-fullscreen");
        }
        if audio_src().is_some() {
            cls.push_str(" has-audio-dock");
        }
        if !mobile_hud_visible.get() && (state.is_touch_layout() || state.eink_mode.get()) {
            cls.push_str(" reader-immersive-touch");
        }
        cls
    };

    let paper_style = move || {
        let p = prefs.get();
        let x = layout_extra.get();
        let cols = effective_spread_columns(
            p.layout,
            vertical_rl.get(),
            state.viewport_tier.get(),
            x.wide_3col_spread,
        );
        let base_w = if cols == 3 {
            x.column_width_px.clamp(MIN_COLUMN_WIDTH_PX, MAX_COLUMN_WIDTH_3COL_PX)
        } else {
            clamp_column_width_px(x.column_width_px)
        };
        let spread_w = if cols == 3 {
            (base_w as f64 * 2.15).round().clamp(1420.0, 1840.0) as u32
        } else {
            (base_w as f64 * 1.9).round().clamp(1080.0, 1420.0) as u32
        };
        let max_w = if cols >= 2 { spread_w } else { base_w };
        let para_space = clamp_paragraph_spacing_em(x.paragraph_spacing_em);
        format!(
            "font-family: {}; font-size: {}px; line-height: {:.1}; max-width: {}px; --r-col-width: {}px; --r-margin-x: {}px; --r-para-gap: {:.1}em; --reader-para-space: {:.1}em; --r-letter-spacing: {:.2}em;",
            p.font.css_family(),
            clamp_font_size_px(p.font_size_px),
            clamp_line_height(p.line_height),
            max_w,
            base_w,
            clamp_page_margin_px(x.page_margin_px),
            para_space,
            para_space,
            clamp_letter_spacing_em(x.letter_spacing_em),
        )
    };

    let render_translation_body = move || {
        view! {
            <div class="form-grid-2">
                <div class="field">
                    <label for="tr-target-lang">"Target Language"</label>
                    <select
                        id="tr-target-lang"
                        class="select"
                        prop:value=translate_target_lang
                        on:change=move |ev| translate_target_lang.set(event_target_value(&ev))
                    >
                        {calibre_i18n::WORLD_LANGUAGES.iter().map(|spec| view! {
                            <option value=spec.code>{format!("{} ({}) — {}", spec.english_name, spec.native_name, spec.code)}</option>
                        }).collect_view()}
                    </select>
                </div>
                <div class="field">
                    <label for="tr-model-select">"Gemini Model"</label>
                    <select
                        id="tr-model-select"
                        class="select"
                        prop:value=translate_model
                        on:change=move |ev| translate_model.set(event_target_value(&ev))
                    >
                        {RECOMMENDED_GEMINI_MODELS.iter().map(|m| {
                            let label = if *m == DEFAULT_GEMINI_TRANSLATION_MODEL {
                                format!("{m} (Default)")
                            } else {
                                format!("{m} (Option)")
                            };
                            view! { <option value=*m>{label}</option> }
                        }).collect_view()}
                    </select>
                </div>
            </div>
            <div class="row" style="gap:12px;flex-wrap:wrap;">
                <label class="row" style="gap:5px;cursor:pointer;font-size:0.84rem;">
                    <input type="checkbox" prop:checked=tr_furigana on:change=move |ev| tr_furigana.set(event_target_checked(&ev)) />
                    <span>"Include Furigana"</span>
                </label>
                <label class="row" style="gap:5px;cursor:pointer;font-size:0.84rem;">
                    <input type="checkbox" prop:checked=tr_vocalization on:change=move |ev| tr_vocalization.set(event_target_checked(&ev)) />
                    <span>"Vocalization (Niqqud/Harakat)"</span>
                </label>
                <label class="row" style="gap:5px;cursor:pointer;font-size:0.84rem;">
                    <input type="checkbox" prop:checked=tr_cantillation on:change=move |ev| tr_cantillation.set(event_target_checked(&ev)) />
                    <span>"Cantillation Marks"</span>
                </label>
                <label class="row" style="gap:5px;cursor:pointer;font-size:0.84rem;">
                    <input type="checkbox" prop:checked=tr_tones on:change=move |ev| tr_tones.set(event_target_checked(&ev)) />
                    <span>"Preserve Tones"</span>
                </label>
            </div>
            <Show when=move || translate_source_text.get().is_some()>
                <div class="translate-selection-preview">
                    <div class="row-between" style="gap:8px;margin-bottom:4px;">
                        <span class="badge badge-info">"Selected passage"</span>
                        <button
                            type="button"
                            class="btn btn-ghost btn-sm"
                            aria-label="Clear selected passage and use active passage"
                            on:click=move |_| translate_source_text.set(None)
                        >"Use active passage"</button>
                    </div>
                    <blockquote class="ann-quote">
                        {move || translate_source_text.get().unwrap_or_default()}
                    </blockquote>
                </div>
            </Show>
            <div>
                <button
                    type="button"
                    class="btn btn-primary btn-sm"
                    disabled=translate_busy
                    on:click=move |_| {
                        let text = if let Some(sel) = translate_source_text.get_untracked() {
                            sel
                        } else {
                            let Some(rd) = bundle.get_untracked() else {
                                translate_error.set(Some("No active book passage loaded to translate.".to_string()));
                                return;
                            };
                            let Some(iv) = rd.intervals.get(active_idx.get_untracked()) else {
                                translate_error.set(Some("Select a passage first.".to_string()));
                                return;
                            };
                            iv.passage.text.clone()
                        };
                        let client = state.client();
                        let bid = book_id.get_untracked();
                        let req = TranslateBookRequestDto {
                            text,
                            source_lang: None,
                            target_lang: translate_target_lang.get_untracked(),
                            model: Some(translate_model.get_untracked()),
                            include_furigana: tr_furigana.get_untracked(),
                            include_vocalization: tr_vocalization.get_untracked(),
                            preserve_cantillation: tr_cantillation.get_untracked(),
                            preserve_tones: tr_tones.get_untracked(),
                            context: None,
                        };
                        translate_busy.set(true);
                        translate_error.set(None);
                        spawn_local(async move {
                            match client.translate_book_passage(bid, &req).await {
                                Ok(res) => {
                                    let _ = translate_result.try_set(Some(res));
                                }
                                Err(e) => {
                                    let _ = translate_error.try_set(Some(format!("Translation failed: {e}")));
                                }
                            }
                            let _ = translate_busy.try_set(false);
                        });
                    }
                >
                    {move || {
                        if translate_busy.get() {
                            "Translating…"
                        } else if translate_source_text.get().is_some() {
                            "Translate Selected Passage"
                        } else {
                            "Translate Current Passage"
                        }
                    }}
                </button>
            </div>
            <Show when=move || translate_error.get().is_some()>
                <div class="banner banner-error" role="alert">{move || translate_error.get().unwrap_or_default()}</div>
            </Show>
            <Show when=move || translate_result.get().is_some()>
                {move || translate_result.get().map(|res| {
                    let target_dir = calibre_i18n::lookup_language(&translate_target_lang.get_untracked())
                        .map(|s| s.direction.as_str())
                        .unwrap_or("ltr");
                    let html_out = res.ruby_or_annotated_html.clone();
                    let notes = res.notes.clone();
                    view! {
                        <div class="card stack" style="padding:12px;background:var(--bg-elev);" dir=target_dir>
                            <div class="row-between">
                                <strong>"Translation"</strong>
                                <span class="badge badge-info">{res.model_used}</span>
                            </div>
                            {match html_out {
                                Some(h) if !h.trim().is_empty() => {
                                    let segs = calibre_i18n::parse_ruby_text(&h);
                                    let safe_html = sanitize_reader_html(
                                        &calibre_i18n::render_ruby_html(&segs, ruby_mode.get()),
                                    );
                                    view! { <div style="font-size:1.05rem;line-height:2.1;" inner_html=safe_html></div> }.into_any()
                                }
                                _ => view! { <div style="font-size:1.05rem;line-height:2.0;">{res.translated_text}</div> }.into_any()
                            }}
                            {res.phonetic_reading.filter(|s| !s.is_empty()).map(|p| view! {
                                <div class="subtle">{format!("Reading: {p}")}</div>
                            })}
                            {(!notes.is_empty()).then(|| view! {
                                <ul class="subtle" style="margin:4px 0 0;padding-left:18px;font-size:0.8rem;">
                                    {notes.into_iter().map(|n| view! { <li>{n}</li> }).collect_view()}
                                </ul>
                            })}
                        </div>
                    }
                })}
            </Show>
        }
    };

    let render_study_tabs = move || {
        view! {
            <div class="studio-tabs" role="tablist" aria-label="Reader drawer tabs" style="margin-bottom:0;">
                <button
                    type="button"
                    role="tab"
                    aria-selected=move || (drawer_tab.get() == DrawerTab::Toc).to_string()
                    class=move || if drawer_tab.get() == DrawerTab::Toc { "studio-tab active" } else { "studio-tab" }
                    on:click=move |_| drawer_tab.set(DrawerTab::Toc)
                >"Contents"</button>
                <button
                    type="button"
                    role="tab"
                    aria-selected=move || (drawer_tab.get() == DrawerTab::Search).to_string()
                    class=move || if drawer_tab.get() == DrawerTab::Search { "studio-tab active" } else { "studio-tab" }
                    on:click=move |_| drawer_tab.set(DrawerTab::Search)
                >"Search"</button>
                <button
                    type="button"
                    role="tab"
                    aria-selected=move || (drawer_tab.get() == DrawerTab::Fictionary).to_string()
                    class=move || if drawer_tab.get() == DrawerTab::Fictionary { "studio-tab active" } else { "studio-tab" }
                    on:click=move |_| drawer_tab.set(DrawerTab::Fictionary)
                >"Fictionary"</button>
                <button
                    type="button"
                    role="tab"
                    aria-selected=move || (drawer_tab.get() == DrawerTab::Lookup).to_string()
                    class=move || if drawer_tab.get() == DrawerTab::Lookup { "studio-tab active" } else { "studio-tab" }
                    on:click=move |_| drawer_tab.set(DrawerTab::Lookup)
                >"Lookup"</button>
                <button
                    type="button"
                    role="tab"
                    aria-selected=move || (drawer_tab.get() == DrawerTab::Discuss).to_string()
                    class=move || if drawer_tab.get() == DrawerTab::Discuss { "studio-tab active" } else { "studio-tab" }
                    on:click=move |_| drawer_tab.set(DrawerTab::Discuss)
                >"AI Discuss"</button>
                <button
                    type="button"
                    role="tab"
                    aria-selected=move || (drawer_tab.get() == DrawerTab::Notes).to_string()
                    class=move || if drawer_tab.get() == DrawerTab::Notes { "studio-tab active" } else { "studio-tab" }
                    on:click=move |_| drawer_tab.set(DrawerTab::Notes)
                >{move || format!("Notes ({})", annotations.get().len())}</button>
            </div>
        }
    };

    let render_study_body = move || {
        view! {
            // TAB: TOC
            <Show when=move || drawer_tab.get() == DrawerTab::Toc>
                <div class="stack">
                    <For
                        each=move || chapters.get()
                        key=|c| c.index
                        children=move |ch| {
                            let ci = ch.index;
                            let est = format_eta_label(ch.char_count / 5, prefs.get_untracked().wpm);
                            let cls = move || {
                                if current_chapter_idx.get() == ci {
                                    "chapter-item active"
                                } else {
                                    "chapter-item"
                                }
                            };
                            view! {
                                <button
                                    type="button"
                                    class=cls
                                    on:click=move |_| {
                                        jump_to_chapter_index(ci);
                                        close_drawer_if_modal();
                                    }
                                >
                                    <span class="chapter-item-title">{format!("{}. {}", ci + 1, ch.title)}</span>
                                    <span class="chapter-item-eta subtle mono">{est}</span>
                                </button>
                            }
                        }
                    />
                </div>
                <div class="reader-session-stats-footer">
                    {move || {
                        let sess_m = session_seconds.get() / 60;
                        let stats = state.reading_stats.get();
                        let today_m = stats.today_seconds / 60;
                        format!(
                            "Session {sess_m}m · Today {today_m}m · \u{1F525} {}d",
                            stats.streak_days
                        )
                    }}
                </div>
            </Show>

            // TAB: In-Book Search
            <Show when=move || drawer_tab.get() == DrawerTab::Search>
                <form class="row" on:submit=move |ev| {
                    ev.prevent_default();
                    run_book_search();
                }>
                    <label for="reader-search-input" class="sr-only">"Search inside this book"</label>
                    <input
                        id="reader-search-input"
                        class="input"
                        style="flex:1;"
                        type="search"
                        placeholder="Search inside this book…"
                        prop:value=move || search_query.get()
                        on:input=move |ev| search_query.set(event_target_value(&ev))
                    />
                    <button type="submit" class="btn btn-primary btn-sm" disabled=move || search_busy.get()>
                        {move || if search_busy.get() { "…" } else { "Find" }}
                    </button>
                </form>
                <Show when=move || search_ran.get()>
                    <div class="subtle">
                        {move || format!("{} matches found", search_results.get().len())}
                    </div>
                </Show>
                <div class="stack">
                    <For
                        each=move || search_results.get()
                        key=|h| (h.chapter_index, h.offset)
                        children=move |hit| {
                            let ci = hit.chapter_index;
                            view! {
                                <button
                                    type="button"
                                    class="search-hit-card"
                                    on:click=move |_| {
                                        let q = search_query.get_untracked().trim().to_string();
                                        if !q.is_empty() {
                                            active_search_term.set(Some(q));
                                            active_search_match_idx.set(0);
                                        }
                                        if current_chapter_idx.get_untracked() == ci {
                                            scroll_to_search_match_idx(0);
                                        } else {
                                            pending_search_scroll.set(true);
                                            jump_to_chapter_index(ci);
                                        }
                                        close_drawer_if_modal();
                                    }
                                >
                                    <div class="passage-meta">
                                        <span class="badge badge-neutral">{hit.chapter_title}</span>
                                        <span class="mono subtle">{format!("@{}" , hit.offset)}</span>
                                    </div>
                                    <div class="snippet-line">
                                        <span>{hit.snippet_before}</span>
                                        <mark class="search-mark">{hit.snippet_match}</mark>
                                        <span>{hit.snippet_after}</span>
                                    </div>
                                </button>
                            }
                        }
                    />
                </div>
            </Show>

            // TAB: Spoiler-Safe Fictionary
            <Show when=move || drawer_tab.get() == DrawerTab::Fictionary>
                <div class="banner banner-info">
                    <span>
                        {move || format!(
                            "🛡 Spoiler-Safe Lookup: strictly limited to Chapter {} & earlier.",
                            current_chapter_idx.get() + 1
                        )}
                    </span>
                </div>
                <form class="row" on:submit=move |ev| {
                    ev.prevent_default();
                    run_fictionary();
                }>
                    <label for="reader-fict-input" class="sr-only">"Look up a character, place, or term"</label>
                    <input
                        id="reader-fict-input"
                        class="input"
                        style="flex:1;"
                        type="search"
                        placeholder="Look up a character, place, or term…"
                        prop:value=move || fict_query.get()
                        on:input=move |ev| fict_query.set(event_target_value(&ev))
                    />
                    <button type="submit" class="btn btn-primary btn-sm" disabled=move || fict_busy.get()>
                        {move || if fict_busy.get() { "…" } else { "Lookup" }}
                    </button>
                </form>
                <Show when=move || fict_ran.get() && fict_entries.get().is_empty() && !fict_busy.get()>
                    <div class="subtle">
                        {move || format!(
                            "No appearances found up through Chapter {} (future chapters remain hidden).",
                            fict_max_ch.get() + 1
                        )}
                    </div>
                </Show>
                <div class="stack">
                    <For
                        each=move || fict_entries.get()
                        key=|e| format!("{}:{}", e.role, e.name)
                        children=move |entry| {
                            view! {
                                <div class="card stack" style="padding:12px;">
                                    <div class="row-between">
                                        <strong>{entry.name}</strong>
                                        <span class="badge badge-accent">{entry.role}</span>
                                    </div>
                                    <div class="subtle">
                                        {format!(
                                            "First seen Ch. {} · {} mention(s) so far",
                                            entry.first_seen_chapter + 1,
                                            entry.occurrence_count
                                        )}
                                        {entry.style.map(|s| format!(" · {s}")).unwrap_or_default()}
                                    </div>
                                    <div class="stack" style="gap:6px;">
                                        {entry.occurrences.into_iter().map(|occ| {
                                            let ci = occ.chapter_index;
                                            view! {
                                                <button
                                                    type="button"
                                                    class="search-hit-card"
                                                    on:click=move |_| {
                                                        jump_to_chapter_index(ci);
                                                        close_drawer_if_modal();
                                                    }
                                                >
                                                    <div class="subtle mono">{occ.chapter_title}</div>
                                                    <div class="snippet-line">
                                                        <span>{occ.snippet_before}</span>
                                                        <mark class="search-mark">{occ.snippet_match}</mark>
                                                        <span>{occ.snippet_after}</span>
                                                    </div>
                                                </button>
                                            }
                                        }).collect_view()}
                                    </div>
                                </div>
                            }
                        }
                    />
                </div>
            </Show>

            // TAB: Multi-Source Lookup
            <Show when=move || drawer_tab.get() == DrawerTab::Lookup>
                <div class="stack" style="gap:10px;">
                    <div class="chip-row" role="group" aria-label="Lookup source">
                        {["local", "wiktionary", "wikipedia"].iter().map(|src| {
                            let s_val = (*src).to_string();
                            let s_cmp = s_val.clone();
                            let label = match *src {
                                "wiktionary" => "Wiktionary",
                                "wikipedia" => "Wikipedia",
                                _ => "Local",
                            };
                            view! {
                                <button
                                    type="button"
                                    class=move || if lookup_source.get() == s_cmp { "chip active" } else { "chip" }
                                    on:click=move |_| lookup_source.set(s_val.clone())
                                >{label}</button>
                            }
                        }).collect_view()}
                    </div>
                    <form class="row" style="gap:6px;" on:submit=move |ev| {
                        ev.prevent_default();
                        run_multi_lookup();
                    }>
                        <label for="reader-lookup-input" class="sr-only">"Term to look up"</label>
                        <input
                            id="reader-lookup-input"
                            class="input"
                            style="flex:1;"
                            type="search"
                            placeholder="Define or look up a term…"
                            prop:value=move || lookup_query.get()
                            on:input=move |ev| lookup_query.set(event_target_value(&ev))
                        />
                        <select
                            class="select"
                            style="width:auto;"
                            aria-label="Lookup language"
                            prop:value=move || lookup_lang.get()
                            on:change=move |ev| lookup_lang.set(event_target_value(&ev))
                        >
                            {LOOKUP_LANGUAGES.iter().map(|&(code, name)| view! {
                                <option value=code>{name}</option>
                            }).collect_view()}
                        </select>
                        <button type="submit" class="btn btn-primary btn-sm" disabled=move || lookup_busy.get()>
                            {move || if lookup_busy.get() { "…" } else { "Go" }}
                        </button>
                    </form>
                    <Show when=move || lookup_error.get().is_some()>
                        <div class="banner banner-error" role="alert">
                            {move || lookup_error.get().unwrap_or_default()}
                        </div>
                    </Show>
                    <Show when=move || lookup_result.get().is_some()>
                        {move || lookup_result.get().map(|res| view! {
                            <div class="stack" style="gap:8px;">
                                <div class="banner banner-info">
                                    <span>{res.note}</span>
                                </div>
                                <div class="subtle mono" style="font-size:0.74rem;">
                                    {format!(
                                        "Query: {} · {} ({}){}",
                                        res.query,
                                        res.source,
                                        res.lang,
                                        if res.offline { " · offline-safe" } else { "" }
                                    )}
                                </div>
                                {res.definitions.into_iter().map(|entry| view! {
                                    <div class="card stack" style="padding:10px;gap:4px;">
                                        <div class="row-between">
                                            <strong>{entry.term}</strong>
                                            <span class="badge badge-neutral">{format!("{} · {}", entry.part_of_speech, entry.category)}</span>
                                        </div>
                                        <div style="font-size:0.9rem;">{entry.definition}</div>
                                        {entry.example.filter(|s| !s.trim().is_empty()).map(|ex| view! {
                                            <div class="subtle" style="font-style:italic;font-size:0.84rem;">{format!("\"{ex}\"")}</div>
                                        })}
                                        <div class="subtle mono" style="font-size:0.72rem;">{format!("Source: {}", entry.source)}</div>
                                    </div>
                                }).collect_view()}
                                {(!res.external_links.is_empty()).then(|| view! {
                                    <div class="stack" style="gap:6px;">
                                        <div class="subtle" style="font-size:0.78rem;font-weight:600;">"External Lookup Links"</div>
                                        {res.external_links.into_iter().filter(|l| is_safe_external_url(&l.url)).map(|link| view! {
                                            <a
                                                class="search-hit-card lookup-ext-link"
                                                href=link.url
                                                target="_blank"
                                                rel="noopener noreferrer"
                                            >
                                                <span class="badge badge-info">{link.source}</span>
                                                <span>{format!("{} ↗", link.label)}</span>
                                            </a>
                                        }).collect_view()}
                                    </div>
                                })}
                            </div>
                        })}
                    </Show>
                </div>
            </Show>

            // TAB: Spoiler-Safe AI Discuss
            <Show when=move || drawer_tab.get() == DrawerTab::Discuss>
                <div class="stack" style="gap:10px;">
                    <div class="row-between" style="flex-wrap:wrap;gap:6px;">
                        <label class="row" style="gap:6px;cursor:pointer;font-size:0.84rem;">
                            <input
                                type="checkbox"
                                prop:checked=move || discuss_spoiler_safe.get()
                                on:change=move |ev| discuss_spoiler_safe.set(event_target_checked(&ev))
                            />
                            <span>
                                {move || if discuss_spoiler_safe.get() {
                                    format!("🛡 Spoiler-Safe (≤ Ch. {})", current_chapter_idx.get() + 1)
                                } else {
                                    "Open Discussion (spoilers allowed)".to_string()
                                }}
                            </span>
                        </label>
                        <button
                            type="button"
                            class="btn btn-ghost btn-sm"
                            disabled=move || discuss_history.get().is_empty()
                            on:click=move |_| {
                                discuss_history.set(Vec::new());
                                discuss_last_meta.set(None);
                                discuss_error.set(None);
                            }
                        >"Clear"</button>
                    </div>
                    <Show when=move || discuss_passage.get().is_some()>
                        <div class="card stack" style="padding:8px 10px;gap:4px;">
                            <div class="row-between">
                                <span class="badge badge-info">"Selected passage"</span>
                                <button
                                    type="button"
                                    class="btn btn-ghost btn-sm"
                                    on:click=move |_| discuss_passage.set(None)
                                >"×"</button>
                            </div>
                            <blockquote class="ann-quote" style="margin:0;">
                                {move || discuss_passage.get().unwrap_or_default()}
                            </blockquote>
                        </div>
                    </Show>
                    <Show when=move || discuss_last_meta.get().is_some_and(|(_, _, _, fb)| fb)>
                        <div class="banner banner-info">
                            "Local AI is offline — showing a spoiler-safe fallback hint."
                        </div>
                    </Show>
                    <div class="discuss-thread stack" style="gap:8px;">
                        <For
                            each=move || {
                                discuss_history
                                    .get()
                                    .into_iter()
                                    .enumerate()
                                    .collect::<Vec<_>>()
                            }
                            key=|(i, _)| *i
                            children=move |(_, msg)| {
                                let is_user = msg.role == "user";
                                let cls = if is_user { "discuss-msg discuss-msg-user" } else { "discuss-msg discuss-msg-assistant" };
                                view! {
                                    <div class=cls>
                                        <div class="discuss-msg-role mono subtle">
                                            {if is_user { "You" } else { "Companion" }}
                                        </div>
                                        <div class="discuss-msg-body">{msg.content}</div>
                                    </div>
                                }
                            }
                        />
                    </div>
                    <Show when=move || discuss_last_meta.get().is_some()>
                        {move || discuss_last_meta.get().map(|(model, latency_ms, ch_inc, _)| view! {
                            <div class="subtle mono" style="font-size:0.72rem;">
                                {format!("{model} · {latency_ms}ms · {ch_inc} ch. context")}
                            </div>
                        })}
                    </Show>
                    <Show when=move || discuss_error.get().is_some()>
                        <div class="banner banner-error" role="alert">
                            {move || discuss_error.get().unwrap_or_default()}
                        </div>
                    </Show>
                    <form class="stack" style="gap:6px;" on:submit=move |ev| {
                        ev.prevent_default();
                        run_book_discuss();
                    }>
                        <label for="reader-discuss-input" class="sr-only">"Ask a question about this book"</label>
                        <textarea
                            id="reader-discuss-input"
                            class="textarea"
                            rows="2"
                            placeholder="Ask about themes, characters, or this passage…"
                            prop:value=move || discuss_input.get()
                            on:input=move |ev| discuss_input.set(event_target_value(&ev))
                        />
                        <button type="submit" class="btn btn-primary btn-sm" disabled=move || discuss_busy.get()>
                            {move || if discuss_busy.get() { "Thinking…" } else { "Ask AI Companion" }}
                        </button>
                    </form>
                </div>
            </Show>

            // TAB: Highlights, Bookmarks & Notes
            <Show when=move || drawer_tab.get() == DrawerTab::Notes>
                <div class="row-between">
                    <div class="chip-row">
                        {["all", "highlight", "bookmark", "note"].iter().map(|k| {
                            let key = (*k).to_string();
                            let key_cmp = key.clone();
                            let label = match *k {
                                "highlight" => "Highlights",
                                "bookmark" => "Bookmarks",
                                "note" => "Notes",
                                _ => "All",
                            };
                            view! {
                                <button
                                    type="button"
                                    class=move || if notes_filter.get() == key_cmp { "chip active" } else { "chip" }
                                    on:click=move |_| notes_filter.set(key.clone())
                                >{label}</button>
                            }
                        }).collect_view()}
                    </div>
                    <button
                        type="button"
                        class="btn btn-primary btn-sm"
                        disabled=move || exporting_md.get()
                        on:click=on_export_markdown
                    >{move || if exporting_md.get() { "Exporting…" } else { "Export Markdown / Obsidian" }}</button>
                </div>
                <div class="stack">
                    <For
                        each=move || {
                            let filt = notes_filter.get();
                            annotations
                                .get()
                                .into_iter()
                                .filter(|a| filt == "all" || a.kind == filt)
                                .collect::<Vec<_>>()
                        }
                        key=|a| a.id
                        children=move |ann| {
                            let col = normalize_annotation_color(&ann.color);
                            let ann_id = ann.id;
                            let ch_idx = ann.chapter_index.max(0) as usize;
                            let kind_lbl = annotation_kind_label(&ann.kind);
                            view! {
                                <div class=format!("annotation-card note-{col}")>
                                    <div class="row-between">
                                        <button
                                            type="button"
                                            class="btn btn-ghost btn-sm"
                                            style="padding:0;"
                                            on:click=move |_| {
                                                jump_to_chapter_index(ch_idx);
                                                close_drawer_if_modal();
                                            }
                                        >
                                            <span class=format!("hl-dot hl-dot-{col}")></span>
                                            <strong>{format!("{kind_lbl} · Ch. {}", ch_idx + 1)}</strong>
                                        </button>
                                        <button
                                            type="button"
                                            class="btn btn-ghost btn-sm"
                                            on:click=move |_| delete_annotation(ann_id)
                                        >"Delete"</button>
                                    </div>
                                    {(!ann.quote.trim().is_empty()).then(|| view! {
                                        <blockquote class="ann-quote">{ann.quote}</blockquote>
                                    })}
                                    {(!ann.note.trim().is_empty()).then(|| view! {
                                        <div class="ann-note">{ann.note}</div>
                                    })}
                                </div>
                            }
                        }
                    />
                </div>
            </Show>
        }
    };

    view! {
        <Show
            when=move || comic_format.get().is_some()
            fallback=move || view! {
        <div class=reader_stage_class>
            // ---- ComfortLight Warmth Overlay (pointer-events: none) ----
            <Show when=move || { layout_extra.get().warmth_pct > 0 }>
                <div
                    class="reader-warmth-overlay"
                    aria-hidden="true"
                    style=move || {
                        let alpha = warmth_overlay_alpha(layout_extra.get().warmth_pct);
                        format!("background: rgba(255, 168, 64, {alpha:.4});")
                    }
                ></div>
            </Show>

            // ---- Reading Focus Ruler / Line Dimmer (optional, pointer-events: none) ----
            <Show when=move || layout_extra.get().focus_ruler>
                <div
                    class="focus-ruler-overlay"
                    aria-hidden="true"
                    style=move || format!("--ruler-y: {:.1}px; --ruler-half: {:.1}px;", focus_ruler_y_px.get(), FOCUS_RULER_BAND_HALF_PX)
                >
                    <div class="focus-ruler-top"></div>
                    <div class="focus-ruler-band"></div>
                    <div class="focus-ruler-bottom"></div>
                </div>
            </Show>

            // ---- Hover-Reveal Floating HUD (Distraction-Free Fullscreen Mode) ----
            <Show when=move || fullscreen.get()>
                <div
                    class=move || {
                        if typo_open.get() || drawer_open.get() || hud_hover_top.get() || hud_tap_open.get() {
                            "fullscreen-hud-top hud-pinned"
                        } else {
                            "fullscreen-hud-top"
                        }
                    }
                    role="toolbar"
                    aria-label="Fullscreen reading controls"
                >
                    <div class="fullscreen-hud-pill">
                        <span class="fullscreen-hud-title">
                            {move || book.get().map(|b| b.title).unwrap_or_else(|| format!("Book #{}", book_id.get()))}
                        </span>
                        <span class="subtle fullscreen-hud-ch">
                            {move || format!("Ch. {}", current_chapter_idx.get() + 1)}
                        </span>
                        <div class="fullscreen-hud-actions">
                            <button
                                type="button"
                                class="btn btn-sm"
                                aria-label="Open table of contents"
                                on:click=move |_| {
                                    drawer_tab.set(DrawerTab::Toc);
                                    drawer_open.set(true);
                                }
                            >"☰ Contents"</button>
                            <button
                                type="button"
                                class=move || if typo_open.get() { "btn btn-sm btn-primary" } else { "btn btn-sm" }
                                aria-expanded=move || typo_open.get().to_string()
                                aria-label="Display and typography settings"
                                on:click=move |_| typo_open.update(|o| *o = !*o)
                            >"Aa Display"</button>
                            <button
                                type="button"
                                class="btn btn-sm btn-primary"
                                aria-pressed="true"
                                aria-label="Exit distraction-free fullscreen reading mode (Escape or F11)"
                                title="Exit fullscreen (Esc / F11)"
                                on:click=move |_| toggle_fullscreen()
                            >"✕ Exit (Esc)"</button>
                        </div>
                    </div>
                </div>
            </Show>

            // ---- Single-Row Calm Reader Chrome (M36.1) ----
            <div class="reader-top-header mb-1">
                <div class="reader-header-calm">
                    <div class="reader-title-cluster">
                        <A href="/library" attr:class="btn btn-sm reader-back-link">
                            "← Library"
                        </A>
                        <div class="reader-title-inline">
                            <h1 class="reader-book-title">
                                {move || book.get().map(|b| b.title).unwrap_or_else(|| format!("Book #{}", book_id.get()))}
                            </h1>
                            <span
                                class="reader-chapter-pill"
                                title=move || current_chapter_title.get()
                            >
                                {move || {
                                    let idx = current_chapter_idx.get() + 1;
                                    let t = current_chapter_title.get();
                                    let clean = t.trim();
                                    if clean.is_empty() {
                                        format!("Ch. {idx}")
                                    } else {
                                        format!("Ch. {idx} · {clean}")
                                    }
                                }}
                            </span>
                        </div>
                    </div>
                    <div class="reader-toolbar-group">
                        <button
                            type="button"
                            class="btn btn-sm btn-ghost"
                            disabled=move || !jump_history.get().can_go_back()
                            title="Jump back (Alt+[)"
                            aria-label="Jump back in reading history (Alt+[)"
                            on:click=move |_| jump_history_back()
                        >"←"</button>
                        <button
                            type="button"
                            class="btn btn-sm btn-ghost"
                            disabled=move || !jump_history.get().can_go_forward()
                            title="Jump forward (Alt+])"
                            aria-label="Jump forward in reading history (Alt+])"
                            on:click=move |_| jump_history_forward()
                        >"→"</button>
                        <button
                            node_ref=typo_btn_ref
                            type="button"
                            class=move || if typo_open.get() { "btn btn-sm btn-primary" } else { "btn btn-sm" }
                            aria-expanded=move || typo_open.get().to_string()
                            aria-label="Display and typography settings"
                            title="Display & Typography"
                            on:click=move |_| {
                                overflow_open.set(false);
                                typo_open.update(|o| *o = !*o);
                            }
                        >"Aa"</button>
                        <Show when=move || state.is_wide_or_ultrawide() && !fullscreen.get()>
                            <button
                                type="button"
                                class=move || {
                                    if toc_rail_open.get() {
                                        "btn btn-sm btn-primary reader-nowrap"
                                    } else {
                                        "btn btn-sm reader-nowrap"
                                    }
                                }
                                aria-pressed=move || toc_rail_open.get().to_string()
                                aria-label="Toggle docked table of contents rail"
                                title="Toggle TOC Rail"
                                on:click=move |_| {
                                    toc_rail_user_toggled.set(true);
                                    toc_rail_open.update(|o| *o = !*o);
                                }
                            >"◧ TOC"</button>
                        </Show>
                        <button
                            type="button"
                            class="btn btn-sm"
                            aria-label="Open table of contents"
                            title="Contents"
                            on:click=move |_| {
                                overflow_open.set(false);
                                drawer_tab.set(DrawerTab::Toc);
                                drawer_open.set(true);
                            }
                        >"☰"</button>
                        <button
                            type="button"
                            class="btn btn-sm"
                            aria-label="Search inside this book (Ctrl+F or /)"
                            title="Search (Ctrl+F)"
                            on:click=move |_| {
                                overflow_open.set(false);
                                open_search_drawer();
                            }
                        >"⌕"</button>
                        <button
                            type="button"
                            class=move || {
                                if listen_bar_open.get() || ra_playing.get() {
                                    "btn btn-sm btn-primary reader-nowrap"
                                } else {
                                    "btn btn-sm reader-nowrap"
                                }
                            }
                            aria-expanded=move || {
                                (listen_bar_open.get() || ra_playing.get() || audio_src().is_some()).to_string()
                            }
                            aria-label="Toggle read-aloud and listen controls"
                            title="Listen & Read Aloud (Alt+V)"
                            on:click=move |_| {
                                overflow_open.set(false);
                                listen_bar_open.update(|o| *o = !*o);
                            }
                        >
                            {move || if ra_playing.get() && !ra_paused.get() {
                                "⏸ Listen"
                            } else {
                                "▶ Listen"
                            }}
                        </button>
                        <button
                            type="button"
                            class=move || if fullscreen.get() { "btn btn-sm btn-primary" } else { "btn btn-sm" }
                            aria-pressed=move || fullscreen.get().to_string()
                            aria-label="Toggle distraction-free fullscreen reading mode (F11)"
                            title="Fullscreen (F11)"
                            on:click=move |_| {
                                overflow_open.set(false);
                                toggle_fullscreen();
                            }
                        >
                            {move || if fullscreen.get() { "✕" } else { "⛶" }}
                        </button>
                        <button
                            type="button"
                            class="btn btn-sm"
                            title="Keyboard shortcuts (? or Alt+H)"
                            aria-label="Open keyboard shortcuts dialog"
                            on:click=move |_| {
                                overflow_open.set(false);
                                state.toggle_shortcuts_modal();
                            }
                        >"?"</button>
                        <ThemeToggle />
                        <div class="reader-overflow-wrap" node_ref=overflow_ref>
                            <button
                                type="button"
                                class=move || if overflow_open.get() { "btn btn-sm btn-primary" } else { "btn btn-sm" }
                                aria-haspopup="menu"
                                aria-expanded=move || overflow_open.get().to_string()
                                aria-label="More reader actions"
                                title="More actions"
                                on:click=move |_| overflow_open.update(|o| *o = !*o)
                            >"⋯"</button>
                            <Show when=move || overflow_open.get()>
                                <div class="reader-overflow-menu" role="menu" aria-label="More reader actions">
                                    <button
                                        type="button"
                                        class="reader-overflow-item"
                                        role="menuitem"
                                        on:click=move |_| {
                                            overflow_open.set(false);
                                            trigger_window_print();
                                        }
                                    >"⎙ Print Chapter"</button>
                                    <button
                                        type="button"
                                        class="reader-overflow-item"
                                        role="menuitem"
                                        on:click=move |_| {
                                            overflow_open.set(false);
                                            toggle_bookmark_at(active_idx.get_untracked());
                                        }
                                    >"🔖 Toggle Bookmark"</button>
                                    <button
                                        type="button"
                                        class="reader-overflow-item"
                                        role="menuitem"
                                        on:click=move |_| {
                                            overflow_open.set(false);
                                            drawer_tab.set(DrawerTab::Notes);
                                            drawer_open.set(true);
                                        }
                                    >{move || format!("✎ Notes ({})", annotations.get().len())}</button>
                                    <button
                                        type="button"
                                        class="reader-overflow-item"
                                        role="menuitem"
                                        on:click=move |_| {
                                            overflow_open.set(false);
                                            drawer_tab.set(DrawerTab::Fictionary);
                                            drawer_open.set(true);
                                            spawn_local(async move {
                                                TimeoutFuture::new(0).await;
                                                focus_element_by_id("reader-fict-input");
                                            });
                                        }
                                    >"◈ Fictionary"</button>
                                    <button
                                        type="button"
                                        class="reader-overflow-item"
                                        role="menuitem"
                                        on:click=move |_| {
                                            overflow_open.set(false);
                                            translate_open.update(|v| *v = !*v);
                                        }
                                    >{move || format!("🌐 {}", state.tr("reader.translate"))}</button>
                                    <A
                                        href=move || format!("/studio/{}", book_id.get())
                                        attr:class="reader-overflow-item"
                                        on:click=move |_| overflow_open.set(false)
                                    >"◉ Studio"</A>
                                    <div class="reader-overflow-sep" aria-hidden="true"></div>
                                    <button
                                        type="button"
                                        class="reader-overflow-item"
                                        role="menuitem"
                                        on:click=move |_| {
                                            overflow_open.set(false);
                                            announce_where_am_i();
                                        }
                                    >"◎ Where Am I (Alt+W)"</button>
                                    <button
                                        type="button"
                                        class="reader-overflow-item"
                                        role="menuitem"
                                        on:click=move |_| {
                                            overflow_open.set(false);
                                            state.toggle_sidebar();
                                        }
                                    >
                                        {move || if state.sidebar_collapsed.get() {
                                            "» Show Sidebar"
                                        } else {
                                            "« Zen Sidebar"
                                        }}
                                    </button>
                                    <Show when=move || state.is_desktop_runtime.get()>
                                        <button
                                            type="button"
                                            class="reader-overflow-item"
                                            role="menuitem"
                                            on:click=move |_| {
                                                overflow_open.set(false);
                                                let bid = book_id.get_untracked();
                                                let title = book.get_untracked().map(|b| b.title);
                                                spawn_local(async move {
                                                    let args = serde_json::json!({
                                                        "bookId": bid,
                                                        "title": title,
                                                    });
                                                    if let Err(err) = tauri_bridge::invoke::<_, serde_json::Value>(
                                                        tauri_bridge::CMD_OPEN_BOOK_IN_NEW_WINDOW,
                                                        &args,
                                                    )
                                                    .await
                                                    {
                                                        state.push_toast(
                                                            format!("Could not open book window: {err}"),
                                                            ToastKind::Error,
                                                        );
                                                    }
                                                });
                                            }
                                        >"⧉ Open in New Window"</button>
                                    </Show>
                                </div>
                            </Show>
                        </div>
                    </div>
                </div>

                // Expandable Read-Aloud transport bar (only visible when Listen is toggled, playing, or audio exists)
                <Show when=move || { listen_bar_open.get() || ra_playing.get() || audio_src().is_some() }>
                    <section
                        class=move || if ra_playing.get() && !ra_paused.get() { "read-aloud-bar speaking reader-listen-bar" } else { "read-aloud-bar reader-listen-bar" }
                        aria-label="Read-Aloud and Whispersync transport controls"
                    >
                        <div class="heading-with-tip reader-ra-meta">
                            <span class="reader-ra-label">{move || state.tr("reader.read_aloud")}</span>
                            <HelpTip term="Read-Aloud" />
                            <span class="subtle reader-ra-status">{move || ra_status.get()}</span>
                            <Show when=move || !is_text_only.get()>
                                <span class="subtle reader-ra-status">{move || format!("· {}", sync_status.get())}</span>
                            </Show>
                        </div>
                        <div class="read-aloud-actions">
                            <button
                                type="button"
                                class=move || if neural_tts_enabled.get() { "chip active" } else { "chip" }
                                aria-pressed=move || neural_tts_enabled.get().to_string()
                                on:click=move |_| neural_tts_enabled.update(|v| *v = !*v)
                            >
                                {move || if neural_tts_enabled.get() { "🎙 Neural" } else { "🔊 Browser" }}
                            </button>
                            <button
                                type="button"
                                class="btn btn-sm"
                                aria-label="Previous paragraph for read-aloud"
                                on:click=move |_| step_read_aloud_paragraph(-1)
                            >"⏮"</button>
                            <button
                                type="button"
                                class="btn btn-sm btn-primary reader-nowrap"
                                aria-label="Play or pause reading chapter aloud. Shortcut Alt plus V"
                                on:click=move |_| start_or_toggle_read_aloud()
                            >
                                {move || if ra_playing.get() && !ra_paused.get() {
                                    "⏸ Pause"
                                } else if ra_paused.get() {
                                    "▶ Resume"
                                } else {
                                    "▶ Read Aloud"
                                }}
                            </button>
                            <button
                                type="button"
                                class="btn btn-sm"
                                aria-label="Next paragraph for read-aloud"
                                on:click=move |_| step_read_aloud_paragraph(1)
                            >"⏭"</button>
                            <button
                                type="button"
                                class="btn btn-sm"
                                disabled=move || !ra_playing.get()
                                aria-label="Stop reading aloud"
                                on:click=move |_| stop_read_aloud()
                            >"■"</button>
                            <Show when=move || !is_text_only.get()>
                                <div class="chip-row" role="group" aria-label="Edition toggle">
                                    <button
                                        type="button"
                                        class=move || if edition.get() == "faithful" { "chip active" } else { "chip" }
                                        on:click=move |_| edition.set("faithful".to_string())
                                    >"Faithful"</button>
                                    <button
                                        type="button"
                                        class=move || if edition.get() == "study" { "chip active" } else { "chip" }
                                        on:click=move |_| edition.set("study".to_string())
                                    >"Study"</button>
                                </div>
                            </Show>
                            <Show when=move || audio_src().is_some()>
                                <button
                                    type="button"
                                    class="btn btn-sm reader-nowrap"
                                    on:click=move |_| {
                                        push_sync_position(current_ms.get_untracked() as i64, true);
                                        state.push_toast("Position pushed to server", ToastKind::Ok);
                                    }
                                >"Sync"</button>
                            </Show>
                        </div>
                    </section>
                </Show>
            </div>

            // ---- Gemini Parallel Translation Drawer (default gemini-4-neon, option gemini-4-helium) ----
            <Show when=move || translate_open.get() && !use_docked_translate()>
                <section class="card stack mb-1 translation-pane" role="region" aria-label="Gemini Parallel Translation">
                    <div class="panel-header" style="margin-bottom:0;flex-wrap:wrap;gap:8px;">
                        <h3 class="heading-with-tip" style="margin:0;font-size:0.98rem;">
                            "Parallel Translation (Gemini)"
                            <HelpTip term="Gemini Translation" />
                        </h3>
                        <button type="button" class="btn btn-ghost btn-sm" aria-label="Close translation drawer" on:click=move |_| translate_open.set(false)>"×"</button>
                    </div>
                    {render_translation_body()}
                </section>
            </Show>

            // ---- Typography & Layout Popover (anchored floating panel) ----
            <Show when=move || typo_open.get()>
                <section node_ref=typo_ref class="typo-popover" aria-labelledby="reader-typo-heading">
                    <div class="row-between mb-1">
                        <h2 id="reader-typo-heading" class="panel-title" style="font-size:0.95rem;margin:0;">"Typography & Book Spread"</h2>
                        <button
                            type="button"
                            class="btn btn-ghost btn-sm"
                            aria-label="Close typography settings"
                            on:click=move |_| typo_open.set(false)
                        >"×"</button>
                    </div>
                    <div class="typo-grid">
                        <div class="field typo-presets-field">
                            <label>"Reading Presets"</label>
                            <div class="chip-row" role="group" aria-label="One-click reading presets">
                                {ReaderPreset::ALL.iter().map(|preset| {
                                    let p = *preset;
                                    view! {
                                        <button
                                            type="button"
                                            class="chip"
                                            on:click=move |_| apply_reader_preset(p)
                                        >{p.label()}</button>
                                    }
                                }).collect_view()}
                            </div>
                        </div>

                        <div class="field typo-override-field">
                            <div class="row-between" style="gap:10px;flex-wrap:wrap;">
                                <label class="typo-override-toggle" for="reader-eink-mode">
                                    <input
                                        id="reader-eink-mode"
                                        type="checkbox"
                                        prop:checked=move || state.eink_mode.get()
                                        on:change=move |ev| {
                                            let checked = event_target_checked(&ev);
                                            state.set_eink_mode(checked);
                                            if checked {
                                                update_prefs(&|p| p.layout = ReaderLayoutMode::Paged);
                                                announcer.announce_polite("E-Ink Mode enabled. Switched to Paged layout.");
                                            } else {
                                                announcer.announce_polite("E-Ink Mode disabled.");
                                            }
                                        }
                                    />
                                    <span>"E-Ink Mode"</span>
                                </label>
                                <label class="typo-override-toggle" for="reader-left-handed-taps">
                                    <input
                                        id="reader-left-handed-taps"
                                        type="checkbox"
                                        prop:checked=move || layout_extra.get().left_handed_taps
                                        on:change=move |ev| {
                                            let checked = event_target_checked(&ev);
                                            update_layout_extra(&|x| x.left_handed_taps = checked);
                                        }
                                    />
                                    <span>"Left-Handed Taps"</span>
                                </label>
                            </div>
                        </div>

                        <div class="field typo-override-field">
                            <div class="row-between" style="gap:10px;flex-wrap:wrap;">
                                <label class="typo-override-toggle" for="reader-per-book-override">
                                    <input
                                        id="reader-per-book-override"
                                        type="checkbox"
                                        prop:checked=move || per_book_override.get()
                                        on:change=move |ev| {
                                            let checked = event_target_checked(&ev);
                                            let bid = book_id.get_untracked();
                                            if checked {
                                                per_book_override.set(true);
                                                save_book_override(
                                                    bid,
                                                    &prefs.get_untracked(),
                                                    &layout_extra.get_untracked(),
                                                );
                                                state.push_toast(
                                                    "Saved typography override for this book",
                                                    ToastKind::Info,
                                                );
                                            } else {
                                                remove_storage(&book_prefs_storage_key(bid));
                                                let global_p = load_reader_prefs();
                                                let global_x = load_global_layout_extra(&global_p);
                                                per_book_override.set(false);
                                                prefs.set(global_p);
                                                layout_extra.set(global_x);
                                                state.push_toast(
                                                    "Restored global typography settings",
                                                    ToastKind::Info,
                                                );
                                            }
                                        }
                                    />
                                    <span>"Per-Book Typography Override"</span>
                                </label>
                                <Show when=move || per_book_override.get()>
                                    <button
                                        type="button"
                                        class="btn btn-sm btn-ghost"
                                        on:click=move |_| {
                                            let bid = book_id.get_untracked();
                                            remove_storage(&book_prefs_storage_key(bid));
                                            let global_p = load_reader_prefs();
                                            let global_x = load_global_layout_extra(&global_p);
                                            per_book_override.set(false);
                                            prefs.set(global_p);
                                            layout_extra.set(global_x);
                                            state.push_toast(
                                                "Reset book typography to global settings",
                                                ToastKind::Info,
                                            );
                                        }
                                    >"Reset to Global"</button>
                                </Show>
                            </div>
                        </div>

                        <div class="field">
                            <label for="reader-warmth-pct">
                                {move || format!("ComfortLight Warmth: {}%", layout_extra.get().warmth_pct)}
                            </label>
                            <input
                                id="reader-warmth-pct"
                                type="range"
                                min="0"
                                max="50"
                                step="1"
                                prop:value=move || layout_extra.get().warmth_pct.to_string()
                                on:input=move |ev| {
                                    if let Ok(v) = event_target_value(&ev).parse::<u8>() {
                                        update_layout_extra(&|x| x.warmth_pct = clamp_warmth_pct(v));
                                    }
                                }
                            />
                        </div>

                        <div class="field">
                            <label>"Font Family"</label>
                            <div class="chip-row" role="group" aria-label="Font family">
                                {ReaderFont::ALL.iter().map(|f| {
                                    let font = *f;
                                    let preview_style = format!("font-family: {};", font.css_family());
                                    view! {
                                        <button
                                            type="button"
                                            class=move || if prefs.get().font == font { "chip font-chip active" } else { "chip font-chip" }
                                            aria-pressed=move || (prefs.get().font == font).to_string()
                                            style=preview_style
                                            on:click=move |_| update_prefs(&|p| p.font = font)
                                        >
                                            <span class="font-chip-glyph" aria-hidden="true">"Aa"</span>
                                            <span>{reader_font_display_label(font)}</span>
                                        </button>
                                    }
                                }).collect_view()}
                            </div>
                        </div>

                        <div class="field">
                            <label>"Reading Theme"</label>
                            <div class="chip-row" role="group" aria-label="Reading theme">
                                {ReaderTheme::ALL.iter().map(|t| {
                                    let th = *t;
                                    view! {
                                        <button
                                            type="button"
                                            class=move || {
                                                let base = format!("theme-swatch swatch-{}", th.as_str());
                                                if prefs.get().theme == th {
                                                    format!("{base} active")
                                                } else {
                                                    base
                                                }
                                            }
                                            aria-pressed=move || (prefs.get().theme == th).to_string()
                                            on:click=move |_| update_prefs(&|p| p.theme = th)
                                        >{th.label()}</button>
                                    }
                                }).collect_view()}
                            </div>
                        </div>

                        <div class="field">
                            <label for="reader-font-size">
                                {move || format!("Font Size: {}px ([ / ])", prefs.get().font_size_px)}
                            </label>
                            <input
                                id="reader-font-size"
                                type="range"
                                min="12"
                                max="32"
                                step="1"
                                prop:value=move || prefs.get().font_size_px.to_string()
                                on:input=move |ev| {
                                    if let Ok(v) = event_target_value(&ev).parse::<u8>() {
                                        update_prefs(&|p| p.font_size_px = clamp_font_size_px(v));
                                    }
                                }
                            />
                        </div>

                        <div class="field">
                            <label for="reader-line-height">
                                {move || format!("Line Height: {:.1}", prefs.get().line_height)}
                            </label>
                            <input
                                id="reader-line-height"
                                type="range"
                                min="1.2"
                                max="2.2"
                                step="0.1"
                                prop:value=move || format!("{:.1}", prefs.get().line_height)
                                on:input=move |ev| {
                                    if let Ok(v) = event_target_value(&ev).parse::<f32>() {
                                        update_prefs(&|p| p.line_height = clamp_line_height(v));
                                    }
                                }
                            />
                        </div>

                        <div class="field">
                            <label for="reader-col-width">
                                {move || format!("Column Width: {}px", layout_extra.get().column_width_px)}
                            </label>
                            <input
                                id="reader-col-width"
                                type="range"
                                min="520"
                                max=move || {
                                    if layout_extra.get().wide_3col_spread {
                                        "1680"
                                    } else {
                                        "1280"
                                    }
                                }
                                step="20"
                                prop:value=move || layout_extra.get().column_width_px.to_string()
                                on:input=move |ev| {
                                    if let Ok(v) = event_target_value(&ev).parse::<u32>() {
                                        update_layout_extra(&|x| x.column_width_px = v);
                                    }
                                }
                            />
                            <div class="chip-row mt-1" role="group" aria-label="Column width presets">
                                {ReaderMeasure::ALL.iter().map(|m| {
                                    let measure = *m;
                                    view! {
                                        <button
                                            type="button"
                                            class=move || if prefs.get().measure == measure { "chip active" } else { "chip" }
                                            on:click=move |_| {
                                                update_prefs(&|p| p.measure = measure);
                                                update_layout_extra(&|x| x.column_width_px = measure.max_width_px());
                                            }
                                        >{measure.label()}</button>
                                    }
                                }).collect_view()}
                            </div>
                        </div>

                        <div class="field">
                            <label for="reader-page-margin">
                                {move || format!("Page Margin: {}px", layout_extra.get().page_margin_px)}
                            </label>
                            <input
                                id="reader-page-margin"
                                type="range"
                                min="16"
                                max="96"
                                step="4"
                                prop:value=move || layout_extra.get().page_margin_px.to_string()
                                on:input=move |ev| {
                                    if let Ok(v) = event_target_value(&ev).parse::<u8>() {
                                        update_layout_extra(&|x| x.page_margin_px = v);
                                    }
                                }
                            />
                        </div>

                        <div class="field">
                            <label for="reader-para-spacing">
                                {move || format!("Paragraph Spacing: {:.1}em", layout_extra.get().paragraph_spacing_em)}
                            </label>
                            <input
                                id="reader-para-spacing"
                                type="range"
                                min="0.4"
                                max="2.0"
                                step="0.1"
                                prop:value=move || format!("{:.1}", layout_extra.get().paragraph_spacing_em)
                                on:input=move |ev| {
                                    if let Ok(v) = event_target_value(&ev).parse::<f32>() {
                                        update_layout_extra(&|x| x.paragraph_spacing_em = clamp_paragraph_spacing_em(v));
                                    }
                                }
                            />
                        </div>

                        <div class="field">
                            <label for="reader-letter-spacing">
                                {move || format!("Letter Spacing: {:+.2}em", layout_extra.get().letter_spacing_em)}
                            </label>
                            <input
                                id="reader-letter-spacing"
                                type="range"
                                min="-0.02"
                                max="0.12"
                                step="0.01"
                                prop:value=move || format!("{:.2}", layout_extra.get().letter_spacing_em)
                                on:input=move |ev| {
                                    if let Ok(v) = event_target_value(&ev).parse::<f32>() {
                                        update_layout_extra(&|x| x.letter_spacing_em = clamp_letter_spacing_em(v));
                                    }
                                }
                            />
                        </div>

                        <div class="field">
                            <label>"Text Alignment"</label>
                            <div class="chip-row" role="group" aria-label="Text alignment">
                                <button
                                    type="button"
                                    class=move || if layout_extra.get().text_align == ReaderTextAlign::Left { "chip active" } else { "chip" }
                                    aria-pressed=move || (layout_extra.get().text_align == ReaderTextAlign::Left).to_string()
                                    on:click=move |_| update_layout_extra(&|x| x.text_align = ReaderTextAlign::Left)
                                >"Left"</button>
                                <button
                                    type="button"
                                    class=move || if layout_extra.get().text_align == ReaderTextAlign::Justified { "chip active" } else { "chip" }
                                    aria-pressed=move || (layout_extra.get().text_align == ReaderTextAlign::Justified).to_string()
                                    on:click=move |_| update_layout_extra(&|x| x.text_align = ReaderTextAlign::Justified)
                                >"Justified"</button>
                            </div>
                        </div>

                        <div class="field">
                            <label>"Editorial Aids"</label>
                            <div class="chip-row" role="group" aria-label="Editorial reading aids">
                                <button
                                    type="button"
                                    class=move || if layout_extra.get().drop_caps { "chip active" } else { "chip" }
                                    aria-pressed=move || layout_extra.get().drop_caps.to_string()
                                    on:click=move |_| update_layout_extra(&|x| x.drop_caps = !x.drop_caps)
                                >"Drop Caps"</button>
                                <button
                                    type="button"
                                    class=move || if layout_extra.get().focus_ruler { "chip active" } else { "chip" }
                                    aria-pressed=move || layout_extra.get().focus_ruler.to_string()
                                    on:click=move |_| update_layout_extra(&|x| x.focus_ruler = !x.focus_ruler)
                                >"Focus Ruler"</button>
                                <button
                                    type="button"
                                    class=move || if layout_extra.get().reference_mode { "chip active" } else { "chip" }
                                    aria-pressed=move || layout_extra.get().reference_mode.to_string()
                                    title="Show marginal chapter.block citation numbers"
                                    on:click=move |_| update_layout_extra(&|x| x.reference_mode = !x.reference_mode)
                                >"Ref Mode (§)"</button>
                                <button
                                    type="button"
                                    class="chip"
                                    on:click=move |_| trigger_window_print()
                                >"⎙ Print Chapter"</button>
                            </div>
                        </div>

                        <div class="field">
                            <label>"Highlight Style"</label>
                            <div class="chip-row" role="group" aria-label="Highlight style">
                                {HighlightStyle::ALL.iter().map(|st| {
                                    let style_val = *st;
                                    view! {
                                        <button
                                            type="button"
                                            class=move || if layout_extra.get().highlight_style == style_val { "chip active" } else { "chip" }
                                            aria-pressed=move || (layout_extra.get().highlight_style == style_val).to_string()
                                            on:click=move |_| update_layout_extra(&|x| x.highlight_style = style_val)
                                        >{style_val.label()}</button>
                                    }
                                }).collect_view()}
                            </div>
                        </div>

                        <div class="field">
                            <label for="reader-wpm-input" class="row" style="gap:6px;align-items:center;">
                                <span>"Reading Speed (WPM)"</span>
                                <HelpTip term="WPM" />
                            </label>
                            <div class="reader-wpm-ctl">
                                <input
                                    id="reader-wpm-input"
                                    type="number"
                                    min="80"
                                    max="900"
                                    step="10"
                                    class="input mono reader-wpm-input"
                                    prop:value=move || prefs.get().wpm.to_string()
                                    on:change=move |ev| {
                                        if let Ok(v) = event_target_value(&ev).parse::<u16>() {
                                            update_prefs(&|p| p.wpm = clamp_wpm(v));
                                        }
                                    }
                                />
                                <span class="subtle" style="font-size:0.78rem;">"words/min (ETA)"</span>
                            </div>
                        </div>

                        <div class="field">
                            <label for="reader-autoscroll-speed">
                                {move || format!("Auto-Scroll Speed: {} px/s", layout_extra.get().auto_scroll_speed_px)}
                            </label>
                            <div class="row" style="gap:8px;align-items:center;">
                                <button
                                    type="button"
                                    class=move || if auto_scroll_active.get() { "btn btn-sm btn-primary" } else { "btn btn-sm" }
                                    aria-pressed=move || auto_scroll_active.get().to_string()
                                    on:click=move |_| {
                                        if auto_scroll_active.get_untracked() {
                                            stop_auto_scroll(true);
                                        } else {
                                            start_auto_scroll();
                                        }
                                    }
                                >
                                    {move || if auto_scroll_active.get() { "⏸ Pause" } else { "▶ Auto-Scroll" }}
                                </button>
                                <input
                                    id="reader-autoscroll-speed"
                                    type="range"
                                    style="flex:1;"
                                    min="10"
                                    max="200"
                                    step="2"
                                    prop:value=move || layout_extra.get().auto_scroll_speed_px.to_string()
                                    on:input=move |ev| {
                                        if let Ok(v) = event_target_value(&ev).parse::<u16>() {
                                            update_layout_extra(&|x| x.auto_scroll_speed_px = clamp_auto_scroll_speed(v));
                                        }
                                    }
                                />
                            </div>
                        </div>

                        <div class="field">
                            <label>"Layout Mode"</label>
                            <div class="chip-row" role="group" aria-label="Layout mode">
                                <button
                                    type="button"
                                    class=move || if prefs.get().layout == ReaderLayoutMode::Scroll { "chip active" } else { "chip" }
                                    aria-pressed=move || (prefs.get().layout == ReaderLayoutMode::Scroll).to_string()
                                    on:click=move |_| {
                                        let target_idx = active_idx.get_untracked();
                                        update_prefs(&|p| p.layout = ReaderLayoutMode::Scroll);
                                        spawn_local(async move {
                                            TimeoutFuture::new(0).await;
                                            if let Some(Some(el)) = article_ref.try_get_untracked() {
                                                scroll_passage_into_view(el.as_ref(), target_idx);
                                            }
                                        });
                                    }
                                >"Continuous Scroll"</button>
                                <button
                                    type="button"
                                    class=move || {
                                        if prefs.get().layout == ReaderLayoutMode::Paged && !layout_extra.get().wide_3col_spread {
                                            "chip active"
                                        } else {
                                            "chip"
                                        }
                                    }
                                    aria-pressed=move || {
                                        (prefs.get().layout == ReaderLayoutMode::Paged && !layout_extra.get().wide_3col_spread).to_string()
                                    }
                                    on:click=move |_| {
                                        let visible_idx = article_ref
                                            .get_untracked()
                                            .map(|el| detect_visible_passage_idx(el.as_ref(), active_idx.get_untracked()))
                                            .unwrap_or_else(|| active_idx.get_untracked());
                                        active_idx.set(visible_idx);
                                        update_layout_extra(&|x| x.wide_3col_spread = false);
                                        update_prefs(&|p| p.layout = ReaderLayoutMode::Paged);
                                        let cols = effective_spread_columns(
                                            ReaderLayoutMode::Paged,
                                            vertical_rl.get_untracked(),
                                            state.viewport_tier.get_untracked(),
                                            false,
                                        );
                                        let target_pg = bundle
                                            .get_untracked()
                                            .map(|b| {
                                                let slices = compute_page_slices(
                                                    &b.intervals,
                                                    cols,
                                                    prefs.get_untracked().font_size_px,
                                                );
                                                page_index_for_interval(&slices, visible_idx)
                                            })
                                            .unwrap_or(0);
                                        current_page.set(target_pg);
                                    }
                                >"2-Page Spread"</button>
                                <button
                                    type="button"
                                    class=move || {
                                        if prefs.get().layout == ReaderLayoutMode::Paged && layout_extra.get().wide_3col_spread {
                                            "chip active"
                                        } else {
                                            "chip"
                                        }
                                    }
                                    disabled=move || !state.is_ultrawide()
                                    title=move || {
                                        if state.is_ultrawide() {
                                            "Display 3 balanced reading columns on ultrawide screens"
                                        } else {
                                            "Available on ultrawide viewports (2160px or wider)"
                                        }
                                    }
                                    aria-pressed=move || {
                                        (prefs.get().layout == ReaderLayoutMode::Paged && layout_extra.get().wide_3col_spread).to_string()
                                    }
                                    on:click=move |_| {
                                        let visible_idx = article_ref
                                            .get_untracked()
                                            .map(|el| detect_visible_passage_idx(el.as_ref(), active_idx.get_untracked()))
                                            .unwrap_or_else(|| active_idx.get_untracked());
                                        active_idx.set(visible_idx);
                                        update_layout_extra(&|x| x.wide_3col_spread = true);
                                        update_prefs(&|p| p.layout = ReaderLayoutMode::Paged);
                                        let cols = effective_spread_columns(
                                            ReaderLayoutMode::Paged,
                                            vertical_rl.get_untracked(),
                                            state.viewport_tier.get_untracked(),
                                            true,
                                        );
                                        let target_pg = bundle
                                            .get_untracked()
                                            .map(|b| {
                                                let slices = compute_page_slices(
                                                    &b.intervals,
                                                    cols,
                                                    prefs.get_untracked().font_size_px,
                                                );
                                                page_index_for_interval(&slices, visible_idx)
                                            })
                                            .unwrap_or(0);
                                        current_page.set(target_pg);
                                    }
                                >"3-Page (Ultrawide)"</button>
                            </div>
                        </div>

                        <div class="field typo-script-field">
                            <label>"Script & Reading Direction"</label>
                            <div class="typo-script-controls">
                                <span class="sr-label-inline">
                                    <label for="reader-cantillation-select" class="subtle" style="font-size:0.8rem;">
                                        {move || state.tr("reader.cantillation")}
                                    </label>
                                    <HelpTip term="Cantillation" />
                                    <select
                                        id="reader-cantillation-select"
                                        class="select"
                                        style="width:auto;min-height:32px;padding:2px 8px;font-size:0.8rem;"
                                        on:change=move |ev| {
                                            let mode = match event_target_value(&ev).as_str() {
                                                "vowels_only" => calibre_i18n::DiacriticDisplayMode::VowelsOnly,
                                                "plain" => calibre_i18n::DiacriticDisplayMode::ConsonantalPlain,
                                                _ => calibre_i18n::DiacriticDisplayMode::Full,
                                            };
                                            diacritic_mode.set(mode);
                                        }
                                    >
                                        <option value="full">{move || state.tr("reader.cantillation_full")}</option>
                                        <option value="vowels_only">{move || state.tr("reader.cantillation_vowels_only")}</option>
                                        <option value="plain">{move || state.tr("reader.cantillation_plain")}</option>
                                    </select>
                                </span>

                                <span class="sr-label-inline">
                                    <label for="reader-furigana-select" class="subtle" style="font-size:0.8rem;">
                                        {move || state.tr("reader.furigana")}
                                    </label>
                                    <HelpTip term="Furigana" />
                                    <select
                                        id="reader-furigana-select"
                                        class="select"
                                        style="width:auto;min-height:32px;padding:2px 8px;font-size:0.8rem;"
                                        on:change=move |ev| {
                                            let mode = match event_target_value(&ev).as_str() {
                                                "inline" => calibre_i18n::RubyDisplayMode::InlineParentheses,
                                                "hidden" => calibre_i18n::RubyDisplayMode::Hidden,
                                                _ => calibre_i18n::RubyDisplayMode::ShowAbove,
                                            };
                                            ruby_mode.set(mode);
                                        }
                                    >
                                        <option value="above">{move || state.tr("reader.furigana_above")}</option>
                                        <option value="inline">{move || state.tr("reader.furigana_inline")}</option>
                                        <option value="hidden">{move || state.tr("reader.furigana_hidden")}</option>
                                    </select>
                                </span>

                                <button
                                    type="button"
                                    class=move || if vertical_rl.get() { "chip active" } else { "chip" }
                                    aria-pressed=move || vertical_rl.get().to_string()
                                    on:click=move |_| vertical_rl.update(|v| *v = !*v)
                                >
                                    {move || format!("⇵ {}", state.tr("reader.vertical_mode"))}
                                </button>
                            </div>
                        </div>
                    </div>

                    <details class="typo-disclosure mt-1">
                        <summary class="typo-disclosure-summary">"Header & Footer Templates (6 slots)"</summary>
                        <div class="typo-disclosure-body stack" style="gap:8px;">
                            <div class="subtle" style="font-size:0.76rem;">
                                "Tokens: " <code>"{title}"</code> " " <code>"{author}"</code> " " <code>"{chapter}"</code> " " <code>"{page}"</code> " " <code>"{pages}"</code> " " <code>"{percent}"</code> " " <code>"{time_left}"</code> " " <code>"{clock}"</code>
                            </div>
                            <div class="typo-hf-grid">
                                <input
                                    type="text"
                                    class="input input-sm"
                                    aria-label="Header top-left template"
                                    placeholder="Top left"
                                    prop:value=move || hf_templates.get().top_left
                                    on:input=move |ev| {
                                        let v = event_target_value(&ev);
                                        save_hf_templates(&|t| t.top_left = v.clone());
                                    }
                                />
                                <input
                                    type="text"
                                    class="input input-sm"
                                    aria-label="Header top-center template"
                                    placeholder="Top center"
                                    prop:value=move || hf_templates.get().top_center
                                    on:input=move |ev| {
                                        let v = event_target_value(&ev);
                                        save_hf_templates(&|t| t.top_center = v.clone());
                                    }
                                />
                                <input
                                    type="text"
                                    class="input input-sm"
                                    aria-label="Header top-right template"
                                    placeholder="Top right"
                                    prop:value=move || hf_templates.get().top_right
                                    on:input=move |ev| {
                                        let v = event_target_value(&ev);
                                        save_hf_templates(&|t| t.top_right = v.clone());
                                    }
                                />
                                <input
                                    type="text"
                                    class="input input-sm"
                                    aria-label="Footer bottom-left template"
                                    placeholder="Bottom left"
                                    prop:value=move || hf_templates.get().bottom_left
                                    on:input=move |ev| {
                                        let v = event_target_value(&ev);
                                        save_hf_templates(&|t| t.bottom_left = v.clone());
                                    }
                                />
                                <input
                                    type="text"
                                    class="input input-sm"
                                    aria-label="Footer bottom-center template"
                                    placeholder="Bottom center"
                                    prop:value=move || hf_templates.get().bottom_center
                                    on:input=move |ev| {
                                        let v = event_target_value(&ev);
                                        save_hf_templates(&|t| t.bottom_center = v.clone());
                                    }
                                />
                                <input
                                    type="text"
                                    class="input input-sm"
                                    aria-label="Footer bottom-right template"
                                    placeholder="Bottom right"
                                    prop:value=move || hf_templates.get().bottom_right
                                    on:input=move |ev| {
                                        let v = event_target_value(&ev);
                                        save_hf_templates(&|t| t.bottom_right = v.clone());
                                    }
                                />
                            </div>
                            <div class="row" style="justify-content:flex-end;">
                                <button
                                    type="button"
                                    class="btn btn-sm btn-ghost"
                                    on:click=move |_| {
                                        save_hf_templates(&|t| *t = ReaderHeaderFooterTemplates::default());
                                        state.push_toast("Reset header & footer templates", ToastKind::Info);
                                    }
                                >"Reset Templates"</button>
                            </div>
                        </div>
                    </details>

                    <details class="typo-disclosure mt-1">
                        <summary class="typo-disclosure-summary">"Custom User CSS (scoped to .reader-paper)"</summary>
                        <div class="typo-disclosure-body stack" style="gap:8px;">
                            <textarea
                                id="reader-user-css-input"
                                class="textarea mono"
                                rows="4"
                                placeholder="p { text-indent: 1.5em; }"
                                aria-label="Custom reader CSS scoped to .reader-paper"
                                prop:value=move || user_css_raw.get()
                                on:input=move |ev| user_css_raw.set(event_target_value(&ev))
                            />
                            <Show when=move || user_css_error.get().is_some()>
                                <div class="banner banner-error" role="alert">
                                    {move || user_css_error.get().unwrap_or_default()}
                                </div>
                            </Show>
                            <div class="row-between">
                                <span class="subtle" style="font-size:0.75rem;">
                                    "Safely scoped to .reader-paper. Blocks @import, javascript:, and expression()."
                                </span>
                                <button
                                    type="button"
                                    class="btn btn-sm btn-ghost"
                                    on:click=move |_| {
                                        user_css_raw.set(String::new());
                                        user_css_error.set(None);
                                        apply_user_css_dom("");
                                        save_storage(KEY_READER_USER_CSS, "");
                                        state.push_toast("Custom reader CSS reset", ToastKind::Info);
                                    }
                                >"Reset CSS"</button>
                            </div>
                        </div>
                    </details>
                </section>
            </Show>

            <ErrorBanner message=error_msg.into() />

            // ---- Main Reading Layout (Responsive 3-Pane Ultrawide Workspace) ----
            <div class=reader_workspace_class>
                <Show when=use_docked_toc_rail>
                    <aside class="reader-toc-rail" aria-label="Docked table of contents">
                        <div class="row-between mb-1">
                            <h2 class="panel-title" style="font-size:0.95rem;margin:0;">"Chapters"</h2>
                            <div class="row" style="gap:4px;">
                                <button
                                    type="button"
                                    class="btn btn-ghost btn-sm"
                                    on:click=on_export_markdown
                                    disabled=move || exporting_md.get()
                                    title="Export highlights & notes as Obsidian-ready Markdown"
                                    aria-label="Export highlights and notes as Markdown"
                                >{move || if exporting_md.get() { "…" } else { "⤓ .md" }}</button>
                                <button
                                    type="button"
                                    class="btn btn-ghost btn-sm"
                                    aria-label="Hide table of contents rail"
                                    title="Hide TOC Rail"
                                    on:click=move |_| {
                                        toc_rail_user_toggled.set(true);
                                        toc_rail_open.set(false);
                                    }
                                >"✕"</button>
                            </div>
                        </div>
                        <Show
                            when=move || !chapters.get().is_empty()
                            fallback=move || view! { <div class="subtle">"No chapter list available."</div> }
                        >
                            <For
                                each=move || chapters.get()
                                key=|c| c.index
                                children=move |ch| {
                                    let ch_idx = ch.index;
                                    let title = ch.title.clone();
                                    let est = format_eta_label(ch.char_count / 5, prefs.get_untracked().wpm);
                                    let cls = move || {
                                        if current_chapter_idx.get() == ch_idx {
                                            "chapter-item active"
                                        } else {
                                            "chapter-item"
                                        }
                                    };
                                    view! {
                                        <button type="button" class=cls on:click=move |_| jump_to_chapter_index(ch_idx)>
                                            <span class="chapter-item-title">{title}</span>
                                            <span class="chapter-item-eta subtle mono">{est}</span>
                                        </button>
                                    }
                                }
                            />
                        </Show>
                        <div class="reader-session-stats-footer reader-toc-session-footer">
                            {move || {
                                let sess_m = session_seconds.get() / 60;
                                let stats = state.reading_stats.get();
                                let today_m = stats.today_seconds / 60;
                                format!(
                                    "Session {sess_m}m · Today {today_m}m · \u{1F525} {}d",
                                    stats.streak_days
                                )
                            }}
                        </div>
                    </aside>
                </Show>

                <article
                    node_ref=article_ref
                    class=move || {
                        let extra = layout_extra.get();
                        let cols = effective_spread_columns(
                            prefs.get().layout,
                            vertical_rl.get(),
                            state.viewport_tier.get(),
                            extra.wide_3col_spread,
                        );
                        let mut c = String::from("reader-paper");
                        if cols == 3 {
                            c.push_str(" paged-mode paged-spread-3col");
                        } else if cols == 2 {
                            c.push_str(" paged-mode paged-spread");
                        }
                        if cols >= 2 {
                            if page_turn_toggle.get() {
                                c.push_str(" page-fade-a");
                            } else {
                                c.push_str(" page-fade-b");
                            }
                        }
                        if vertical_rl.get() {
                            c.push_str(" reader-vertical");
                        }
                        if extra.text_align == ReaderTextAlign::Justified {
                            c.push_str(" reader-align-justify");
                        }
                        if extra.drop_caps {
                            c.push_str(" reader-drop-caps");
                        }
                        if extra.reference_mode {
                            c.push_str(" reference-mode");
                        }
                        c.push(' ');
                        c.push_str(extra.highlight_style.css_class());
                        c
                    }
                    style=paper_style
                    on:click=move |ev| {
                        let Some(target_el) = ev.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()) else {
                            return;
                        };
                        // Intercept inline footnote refs ([1], ^1, doc-noteref, superscript links).
                        if let Some((ref_key, trigger_el)) = find_closest_footnote_trigger(&target_el) {
                            ev.prevent_default();
                            ev.stop_propagation();
                            let origin_idx = js_node_passage_idx(
                                article_ref
                                    .get_untracked()
                                    .as_deref()
                                    .map(|e| e.as_ref())
                                    .unwrap_or(&trigger_el),
                                trigger_el.as_ref(),
                            )
                            .unwrap_or_else(|| active_idx.get_untracked());
                            let notes = footnote_entries.get_untracked();
                            let matched = find_footnote_entry(&notes, &ref_key);
                            let (label, text, note_idx) = match matched {
                                Some(entry) => (entry.label.clone(), entry.text.clone(), Some(entry.passage_idx)),
                                None => (
                                    ref_key.clone(),
                                    format!("No matching note block for [{ref_key}] was found in this chapter."),
                                    None,
                                ),
                            };
                            let (rl, rt, rw, rh) = element_rect_bounds(&trigger_el);
                            let vw = web_sys::window()
                                .and_then(|w| w.inner_width().ok())
                                .and_then(|v| v.as_f64())
                                .unwrap_or(1024.0);
                            let vh = web_sys::window()
                                .and_then(|w| w.inner_height().ok())
                                .and_then(|v| v.as_f64())
                                .unwrap_or(768.0);
                            let anchor = clamp_selection_popover_in_bounds(
                                rl,
                                rt,
                                rw,
                                rh,
                                vw,
                                vh,
                                360.0,
                                150.0,
                                POPOVER_MARGIN_PX,
                                vw - POPOVER_MARGIN_PX,
                            );
                            active_footnote.set(Some(FootnotePopoverState {
                                label,
                                text,
                                origin_passage_idx: origin_idx,
                                note_passage_idx: note_idx,
                                left_px: anchor.left_px,
                                top_px: anchor.top_px,
                                placed_below: anchor.placed_below,
                            }));
                            announcer.announce_polite(&format!("Opened footnote {ref_key} preview"));
                            return;
                        }
                        // Open figure lightbox when clicking an inline <img> inside the article.
                        if target_el.tag_name().eq_ignore_ascii_case("img")
                            && let Some(src) = target_el.get_attribute("src").filter(|s| !s.trim().is_empty())
                        {
                            ev.prevent_default();
                            ev.stop_propagation();
                            let caption = target_el.get_attribute("alt").unwrap_or_default();
                            lightbox.set(Some(LightboxState {
                                src,
                                caption,
                                zoom: 1.0,
                            }));
                            announcer.announce_polite("Opened figure lightbox. Press Escape to close.");
                            return;
                        }
                        // Tap-zone navigation (left/right page turns, center HUD toggle).
                        if !is_tap_zone_ignored_target(&target_el) && !has_non_empty_selection() {
                            let client_x = ev.client_x() as f64;
                            let x_frac = if let Some(article_el) = article_ref.get_untracked() {
                                let (rl, _, rw, _) = element_rect_bounds(article_el.as_ref());
                                if rw > 0.0 {
                                    (client_x - rl) / rw
                                } else {
                                    f64::NAN
                                }
                            } else {
                                f64::NAN
                            };
                            let lang_rtl = book
                                .get_untracked()
                                .and_then(|b| b.languages.first().cloned())
                                .and_then(|lang| calibre_i18n::lookup_language(&lang))
                                .is_some_and(|s| s.direction.as_str() == "rtl");
                            let is_rtl = lang_rtl
                                || article_ref
                                    .get_untracked()
                                    .is_some_and(|el| element_computed_is_rtl(el.as_ref()));
                            let left_handed = layout_extra.get_untracked().left_handed_taps;
                            let touch_or_eink =
                                state.is_touch_layout() || state.eink_mode.get_untracked();
                            match classify_reader_tap_zone(x_frac, is_rtl, left_handed) {
                                TapZoneAction::PrevPage => {
                                    if touch_or_eink
                                        || prefs.get_untracked().layout == ReaderLayoutMode::Paged
                                    {
                                        turn_page(PageTurnAction::Prev);
                                    }
                                }
                                TapZoneAction::NextPage => {
                                    if touch_or_eink
                                        || prefs.get_untracked().layout == ReaderLayoutMode::Paged
                                    {
                                        turn_page(PageTurnAction::Next);
                                    }
                                }
                                TapZoneAction::ToggleHud => {
                                    if touch_or_eink {
                                        let _ = mobile_hud_visible.try_update(|v| *v = !*v);
                                    }
                                    if fullscreen.get_untracked() {
                                        hud_tap_open.update(|v| *v = !*v);
                                    }
                                }
                            }
                        }
                    }
                    on:touchstart=move |ev| {
                        if let Some(pos) = touch_client_xy(ev.as_ref(), "touches") {
                            swipe_start.set(Some(pos));
                        }
                    }
                    on:touchend=move |ev| {
                        let Some((sx, sy)) = swipe_start.get_untracked() else {
                            return;
                        };
                        swipe_start.set(None);
                        if !should_use_two_column_paged(prefs.get_untracked().layout, vertical_rl.get_untracked()) {
                            return;
                        }
                        if has_non_empty_selection() {
                            return;
                        }
                        if let Some((ex, ey)) = touch_client_xy(ev.as_ref(), "changedTouches")
                            && let Some(dir) = classify_swipe_delta(ex - sx, ey - sy)
                        {
                            turn_page(if dir < 0 { PageTurnAction::Prev } else { PageTurnAction::Next });
                        }
                    }
                    on:mouseup=move |_| refresh_selection_popover()
                    on:dblclick=move |ev| {
                        let Some(target_el) = ev.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()) else {
                            return;
                        };
                        if is_interactive_target(&target_el) {
                            return;
                        }
                        if js_node_is_editable(target_el.as_ref()) {
                            return;
                        }
                        let Some(win) = web_sys::window() else {
                            return;
                        };
                        let raw_sel = Reflect::get(win.as_ref(), &JsValue::from_str("getSelection"))
                            .ok()
                            .and_then(|v| v.dyn_into::<Function>().ok())
                            .and_then(|f| f.call0(win.as_ref()).ok())
                            .filter(|s| !s.is_null() && !s.is_undefined())
                            .and_then(|sel| {
                                Reflect::get(&sel, &JsValue::from_str("toString"))
                                    .ok()
                                    .and_then(|v| v.dyn_into::<Function>().ok())
                                    .and_then(|f| f.call0(&sel).ok())
                                    .and_then(|v| v.as_string())
                            })
                            .unwrap_or_default();
                        let Some(word) = extract_single_lookup_word(&raw_sel) else {
                            return;
                        };
                        let vw = win
                            .inner_width()
                            .ok()
                            .and_then(|v| v.as_f64())
                            .unwrap_or(1024.0);
                        let vh = win
                            .inner_height()
                            .ok()
                            .and_then(|v| v.as_f64())
                            .unwrap_or(768.0);
                        let cx = ev.client_x() as f64;
                        let cy = ev.client_y() as f64;
                        let anchor = clamp_selection_popover_in_bounds(
                            cx - 10.0,
                            cy - 10.0,
                            20.0,
                            20.0,
                            vw,
                            vh,
                            MINI_DEFINE_WIDTH_PX,
                            MINI_DEFINE_HEIGHT_PX,
                            POPOVER_MARGIN_PX,
                            vw - POPOVER_MARGIN_PX,
                        );
                        selection_popover.set(None);
                        sel_note_open.set(false);
                        sel_note_text.set(String::new());
                        let next_gen = mini_define_gen.get_untracked().wrapping_add(1);
                        mini_define_gen.set(next_gen);
                        mini_define.set(Some(MiniDefineState {
                            word: word.clone(),
                            left_px: anchor.left_px,
                            top_px: anchor.top_px,
                            placed_below: anchor.placed_below,
                            loading: true,
                            result: None,
                            error: None,
                        }));
                        let path = format!(
                            "/api/lookup?q={}&source=local",
                            percent_encode_query(&word)
                        );
                        let url = untrack(|| state.api_url(&path));
                        let token = state.token.get_untracked();
                        let use_include_creds =
                            !state.api_base_url.get_untracked().trim().is_empty();
                        spawn_local(async move {
                            let res = fetch_lookup(url, token, use_include_creds).await;
                            if mini_define_gen.try_get_untracked() != Some(next_gen) {
                                return;
                            }
                            let _ = mini_define.try_update(|opt| {
                                if let Some(st) = opt.as_mut() {
                                    st.loading = false;
                                    match res {
                                        Ok(dto) => {
                                            st.result = Some(dto);
                                            st.error = None;
                                        }
                                        Err(err) => {
                                            st.result = None;
                                            st.error = Some(err);
                                        }
                                    }
                                }
                            });
                        });
                    }
                    on:keyup=move |ev| {
                        if ev.key() != "Escape" {
                            refresh_selection_popover();
                        }
                    }
                >
                    <Show
                        when=move || !loading.get() && !content_loading.get()
                        fallback=move || view! { <p class="muted">"Loading book content…"</p> }
                    >
                        {move || {
                            let t = hf_templates.get();
                            let b_opt = book.get();
                            let title = b_opt.as_ref().map(|b| b.title.as_str()).unwrap_or("");
                            let author = b_opt.as_ref().map(|b| b.primary_author()).unwrap_or_default();
                            let ch_idx = current_chapter_idx.get();
                            let ch_title = chapters
                                .get()
                                .into_iter()
                                .find(|c| c.index == ch_idx)
                                .map(|c| c.title)
                                .unwrap_or_else(|| format!("Chapter {}", ch_idx + 1));
                            let tel = telemetry.get();
                            let pg = current_page.get() + 1;
                            let pgs = total_pages.get().max(1);
                            let clk = hf_clock.get();
                            let ctx = HfTemplateContext {
                                title,
                                author: &author,
                                chapter: &ch_title,
                                page: pg,
                                pages: pgs,
                                percent: tel.percent_complete,
                                time_left: &tel.chapter_eta,
                                clock: &clk,
                            };
                            let l = expand_hf_template(&t.top_left, &ctx);
                            let c = expand_hf_template(&t.top_center, &ctx);
                            let r = expand_hf_template(&t.top_right, &ctx);
                            (!l.is_empty() || !c.is_empty() || !r.is_empty()).then(|| view! {
                                <div class="reader-running-hf reader-running-header" aria-hidden="true">
                                    <span class="hf-left">{l}</span>
                                    <span class="hf-center">{c}</span>
                                    <span class="hf-right">{r}</span>
                                </div>
                            })
                        }}
                        <Show
                            when=move || bundle.get().is_some()
                            fallback=move || view! {
                                <div class="reader-empty-theme">
                                    <EmptyState
                                        title="Text preview unavailable"
                                        description="No readable chapter text or Whispersync narration was found for this book yet. You can narrate it in Audiobook Studio."
                                    >
                                        <A href=move || format!("/studio/{}", book_id.get()) attr:class="btn btn-primary btn-sm">
                                            "Open in Audiobook Studio"
                                        </A>
                                    </EmptyState>
                                </div>
                            }
                        >
                            <div class=move || {
                                if should_use_two_column_paged(prefs.get().layout, vertical_rl.get()) {
                                    "paged-columns"
                                } else {
                                    "scroll-flow"
                                }
                            }>
                                {move || {
                                    let (starts, _) = cumulative_starts.get();
                                    let layout = prefs.get().layout;
                                    let use_paged = should_use_two_column_paged(layout, vertical_rl.get());
                                    let slices = page_slices.get();
                                    let page = current_page.get();
                                    let text_only = is_text_only.get();
                                    let blocks_vec: Vec<ChapterBlockDto> = if text_only {
                                        chapter_content
                                            .get()
                                            .map(|c| c.blocks)
                                            .unwrap_or_default()
                                    } else {
                                        Vec::new()
                                    };
                                    let all_items: Vec<(usize, u64, ReadAlongIntervalDto)> = bundle
                                        .get()
                                        .map(|b| {
                                            b.intervals
                                                .into_iter()
                                                .enumerate()
                                                .map(|(i, iv)| (i, starts.get(i).copied().unwrap_or(0), iv))
                                                .collect()
                                        })
                                        .unwrap_or_default();

                                    let visible_items = if use_paged {
                                        if let Some(&(start, end)) = slices.get(page) {
                                            let safe_end = end.min(all_items.len());
                                            if start < safe_end {
                                                all_items[start..safe_end].to_vec()
                                            } else {
                                                Vec::new()
                                            }
                                        } else {
                                            Vec::new()
                                        }
                                    } else {
                                        all_items
                                    };

                                    visible_items
                                        .into_iter()
                                        .map(|(idx, start_ms, iv)| {
                                            let block_meta = blocks_vec.get(idx).cloned();
                                            let rich_html = block_meta
                                                .as_ref()
                                                .and_then(|b| b.html.clone())
                                                .filter(|h| !h.trim().is_empty());
                                            let block_kind = normalize_block_kind(&iv.passage.kind);
                                            let is_commentary = block_kind == "note"
                                                || iv.passage.kind.eq_ignore_ascii_case("commentary");
                                            let raw_text_for_hl = iv.passage.text.clone();
                                            let passage_anns = Memo::new(move |_| {
                                                annotations_by_passage
                                                    .get()
                                                    .get(&idx)
                                                    .cloned()
                                                    .unwrap_or_default()
                                            });
                                            let cls = move || {
                                                let mut c = format!("passage reader-block-{block_kind}");
                                                if is_commentary {
                                                    c.push_str(" commentary");
                                                }
                                                let is_spoken = (!is_text_only.get() && is_playing.get())
                                                    || (ra_playing.get() && !ra_paused.get());
                                                if active_idx.get() == idx && is_spoken {
                                                    c.push_str(" active-spoken");
                                                }
                                                let anns = passage_anns.get();
                                                if let Some(col) = is_full_passage_highlight(&raw_text_for_hl, &anns) {
                                                    c.push_str(&format!(" hl-{col}"));
                                                }
                                                c
                                            };
                                            let jump_label = if text_only {
                                                format!("§{}", idx + 1)
                                            } else {
                                                format_duration_ms(start_ms)
                                            };
                                            let raw_text = iv.passage.text.clone();
                                            let render_body = move || {
                                                let dm = diacritic_mode.get();
                                                let rm = ruby_mode.get();
                                                let raw_base_html = if text_only
                                                    && dm == calibre_i18n::DiacriticDisplayMode::Full
                                                    && rm == calibre_i18n::RubyDisplayMode::ShowAbove
                                                    && let Some(ref html) = rich_html
                                                {
                                                    html.clone()
                                                } else {
                                                    let filtered = calibre_i18n::filter_diacritics(&raw_text, dm);
                                                    let segs = calibre_i18n::parse_ruby_text(&filtered);
                                                    calibre_i18n::render_ruby_html(&segs, rm)
                                                };
                                                let base_html = sanitize_reader_html(&raw_base_html);
                                                let anns = passage_anns.get();
                                                let hl_html = if is_full_passage_highlight(&raw_text, &anns).is_some() {
                                                    base_html
                                                } else {
                                                    apply_inline_highlights_html(&base_html, &anns)
                                                };
                                                let decorated_html = if block_kind == "note" || is_commentary {
                                                    hl_html
                                                } else {
                                                    decorate_inline_footnote_refs_html(&hl_html, &footnote_entries.get())
                                                };
                                                if let Some(term) = active_search_term.get().filter(|s| !s.trim().is_empty()) {
                                                    let (starts, total) = chapter_search_counts.get();
                                                    let global_active = active_search_match_idx.get();
                                                    let local_active = if total > 0 {
                                                        let p_start = starts.get(idx).copied().unwrap_or(0);
                                                        if global_active >= p_start {
                                                            global_active - p_start
                                                        } else {
                                                            usize::MAX
                                                        }
                                                    } else {
                                                        usize::MAX
                                                    };
                                                    apply_search_highlights_html(&decorated_html, &term, local_active).0
                                                } else {
                                                    decorated_html
                                                }
                                            };
                                            let block_content = match block_kind {
                                                "scenebreak" => view! {
                                                    <div class="reader-scenebreak" role="separator" aria-label="Scene break">
                                                        <span>"∗  ∗  ∗"</span>
                                                    </div>
                                                }.into_any(),
                                                "heading" => view! {
                                                    <h2
                                                        class="passage-body reader-block-heading-el"
                                                        on:click=move |_| {
                                                            if !has_non_empty_selection() {
                                                                seek_to_index(idx);
                                                            }
                                                        }
                                                        inner_html=render_body
                                                    ></h2>
                                                }.into_any(),
                                                "equation" => {
                                                    let mathml = block_meta.as_ref().and_then(|b| b.mathml.clone());
                                                    let tex = block_meta.as_ref().and_then(|b| b.tex.clone());
                                                    if let Some(m) = mathml
                                                        .filter(|s| !s.trim().is_empty())
                                                        .map(|s| sanitize_mathml_html(&s))
                                                        .filter(|s| !s.trim().is_empty())
                                                    {
                                                        view! {
                                                            <div class="passage-body reader-equation-el" inner_html=m></div>
                                                        }.into_any()
                                                    } else if let Some(t) = tex.filter(|s| !s.trim().is_empty()) {
                                                        view! {
                                                            <pre class="passage-body reader-equation-el mono">{t}</pre>
                                                        }.into_any()
                                                    } else {
                                                        view! {
                                                            <pre class="passage-body reader-equation-el mono" inner_html=render_body></pre>
                                                        }.into_any()
                                                    }
                                                }
                                                "table" => view! {
                                                    <div class="passage-body reader-table-wrap">
                                                        <pre class="reader-table-pre" inner_html=render_body></pre>
                                                    </div>
                                                }.into_any(),
                                                "figure" => {
                                                    let href = block_meta
                                                        .as_ref()
                                                        .and_then(|b| b.href.as_deref())
                                                        .and_then(|s| sanitize_url(s, true));
                                                    let alt_text = iv.passage.text.clone();
                                                    view! {
                                                        <figure class="passage-body reader-figure-el">
                                                            {href.map(|src| {
                                                                let src_open = src.clone();
                                                                let cap_open = alt_text.clone();
                                                                view! {
                                                                    <button
                                                                        type="button"
                                                                        class="reader-figure-btn"
                                                                        aria-label="Inspect figure in zoomable lightbox"
                                                                        title="Click to zoom figure"
                                                                        on:click=move |ev| {
                                                                            ev.stop_propagation();
                                                                            lightbox.set(Some(LightboxState {
                                                                                src: src_open.clone(),
                                                                                caption: cap_open.clone(),
                                                                                zoom: 1.0,
                                                                            }));
                                                                            announcer.announce_polite("Opened figure lightbox. Press Escape to close.");
                                                                        }
                                                                    >
                                                                        <img src=src alt=alt_text loading="lazy" class="reader-figure-img" />
                                                                    </button>
                                                                }
                                                            })}
                                                            {(!iv.passage.text.trim().is_empty()).then(|| view! {
                                                                <figcaption class="reader-caption-el" inner_html=render_body></figcaption>
                                                            })}
                                                        </figure>
                                                    }.into_any()
                                                }
                                                "caption" => view! {
                                                    <figcaption class="passage-body reader-caption-el" inner_html=render_body></figcaption>
                                                }.into_any(),
                                                "proof" => view! {
                                                    <div
                                                        class="passage-body reader-proof-el"
                                                        on:click=move |_| {
                                                            if !has_non_empty_selection() {
                                                                seek_to_index(idx);
                                                            }
                                                        }
                                                        inner_html=render_body
                                                    ></div>
                                                }.into_any(),
                                                "note" => view! {
                                                    <aside
                                                        class="passage-body reader-note-el"
                                                        on:click=move |_| {
                                                            if !has_non_empty_selection() {
                                                                seek_to_index(idx);
                                                            }
                                                        }
                                                        inner_html=render_body
                                                    ></aside>
                                                }.into_any(),
                                                "reference" => view! {
                                                    <div
                                                        class="passage-body reader-reference-el"
                                                        on:click=move |_| {
                                                            if !has_non_empty_selection() {
                                                                seek_to_index(idx);
                                                            }
                                                        }
                                                        inner_html=render_body
                                                    ></div>
                                                }.into_any(),
                                                _ => view! {
                                                    <p
                                                        class="passage-body"
                                                        on:click=move |_| {
                                                            if !has_non_empty_selection() {
                                                                seek_to_index(idx);
                                                            }
                                                        }
                                                        inner_html=render_body
                                                    ></p>
                                                }.into_any(),
                                            };

                                            view! {
                                                <div
                                                    class=cls
                                                    attr:data-passage-idx=idx.to_string()
                                                >
                                                    <Show when=move || layout_extra.get().reference_mode>
                                                        <button
                                                            type="button"
                                                            class="passage-ref-badge ref-mode-badge mono"
                                                            title="Click to copy passage citation"
                                                            aria-label=move || format!("Copy citation {}", format_ref_badge(current_chapter_idx.get(), idx))
                                                            on:click=move |ev| {
                                                                ev.stop_propagation();
                                                                let ch_i = current_chapter_idx.get_untracked();
                                                                let t = book.get_untracked().map(|b| b.title).unwrap_or_default();
                                                                let cite = format_ref_citation(&t, ch_i, idx);
                                                                let cite_toast = cite.clone();
                                                                spawn_local(async move {
                                                                    if let Some(win) = web_sys::window() {
                                                                        let promise = win.navigator().clipboard().write_text(&cite);
                                                                        let _ = wasm_bindgen_futures::JsFuture::from(promise).await;
                                                                    }
                                                                    state.push_toast(format!("Copied: {cite_toast}"), ToastKind::Ok);
                                                                });
                                                            }
                                                        >
                                                            {move || format_ref_badge(current_chapter_idx.get(), idx)}
                                                        </button>
                                                    </Show>
                                                    <Show when=move || {
                                                        passage_anns
                                                            .get()
                                                            .iter()
                                                            .any(|a| a.kind == "bookmark" || !a.note.trim().is_empty())
                                                    }>
                                                        <button
                                                            type="button"
                                                            class=move || {
                                                                if passage_anns.get().iter().any(|a| a.kind == "bookmark") {
                                                                    "passage-gutter-mark is-bookmark"
                                                                } else {
                                                                    "passage-gutter-mark is-note"
                                                                }
                                                            }
                                                            title="Open saved bookmark or note"
                                                            aria-label="Open saved bookmark or note in Study Companion"
                                                            on:click=move |ev| {
                                                                ev.stop_propagation();
                                                                drawer_tab.set(DrawerTab::Notes);
                                                                drawer_open.set(true);
                                                            }
                                                        ></button>
                                                    </Show>
                                                    {(!text_only).then(|| {
                                                        let title_lbl = format!("Jump audio to {jump_label}");
                                                        let aria_lbl = format!("Activate passage {}, {jump_label}", idx + 1);
                                                        let lbl = jump_label.clone();
                                                        view! {
                                                            <button
                                                                type="button"
                                                                class="passage-timestamp-btn mono"
                                                                title=title_lbl
                                                                aria-label=aria_lbl
                                                                on:click=move |ev| {
                                                                    ev.stop_propagation();
                                                                    seek_to_index(idx);
                                                                }
                                                            >{lbl}</button>
                                                        }
                                                    })}
                                                    {block_content}

                                                    <Show when=move || !passage_anns.get().is_empty()>
                                                        <div class="margin-notes-inline" on:click=move |ev| ev.stop_propagation()>
                                                            {move || passage_anns.get().into_iter().filter(|a| !a.note.trim().is_empty()).map(|a| {
                                                                let col = normalize_annotation_color(&a.color);
                                                                let ann_id = a.id;
                                                                view! {
                                                                    <div class=format!("inline-note-chip note-{col}")>
                                                                        <span>{a.note}</span>
                                                                        <button
                                                                            type="button"
                                                                            class="btn-link-del"
                                                                            title="Delete note"
                                                                            aria-label="Delete note"
                                                                            on:click=move |_| delete_annotation(ann_id)
                                                                        >"×"</button>
                                                                    </div>
                                                                }
                                                            }).collect_view()}
                                                        </div>
                                                    </Show>

                                                    <Show when=move || composer_idx.get() == Some(idx)>
                                                        <div class="note-composer mt-1" on:click=move |ev| ev.stop_propagation()>
                                                            <div class="row mb-1">
                                                                <span class="subtle">"Color:"</span>
                                                                {ANNOTATION_COLORS.iter().map(|col| {
                                                                    let color_str = (*col).to_string();
                                                                    let color_cmp = color_str.clone();
                                                                    let dot_cls = move || {
                                                                        if composer_color.get() == color_cmp {
                                                                            format!("hl-dot hl-dot-{col} selected")
                                                                        } else {
                                                                            format!("hl-dot hl-dot-{col}")
                                                                        }
                                                                    };
                                                                    view! {
                                                                        <button
                                                                            type="button"
                                                                            class=dot_cls
                                                                            aria-label=format!("Choose {col} highlight color")
                                                                            on:click=move |_| composer_color.set(color_str.clone())
                                                                        ></button>
                                                                    }
                                                                }).collect_view()}
                                                            </div>
                                                            <Show when=move || composer_quote.get().is_some()>
                                                                <blockquote class="composer-quote-preview">
                                                                    {move || composer_quote.get().unwrap_or_default()}
                                                                </blockquote>
                                                            </Show>
                                                            <label for=format!("reader-note-input-{idx}") class="sr-only">"Margin note text"</label>
                                                            <textarea
                                                                id=format!("reader-note-input-{idx}")
                                                                class="textarea"
                                                                placeholder="Write a margin note for this passage…"
                                                                prop:value=move || composer_note.get()
                                                                on:input=move |ev| composer_note.set(event_target_value(&ev))
                                                            />
                                                            <div class="row mt-1">
                                                                <button
                                                                    type="button"
                                                                    class="btn btn-primary btn-sm"
                                                                    on:click=move |_| save_annotation_with_quote(
                                                                        idx,
                                                                        "note",
                                                                        &composer_color.get_untracked(),
                                                                        composer_note.get_untracked(),
                                                                        composer_quote.get_untracked(),
                                                                    )
                                                                >"Save Highlight & Note"</button>
                                                                <button
                                                                    type="button"
                                                                    class="btn btn-sm"
                                                                    on:click=move |_| {
                                                                        composer_idx.set(None);
                                                                        composer_quote.set(None);
                                                                    }
                                                                >"Cancel"</button>
                                                            </div>
                                                        </div>
                                                    </Show>
                                                </div>
                                            }
                                        })
                                        .collect_view()
                                }}
                            </div>

                            // Tactile Paged margin click-to-turn overlay zones (never cover prose)
                            <Show when=move || should_use_two_column_paged(prefs.get().layout, vertical_rl.get())>
                                <button
                                    type="button"
                                    class="reader-turn-zone reader-turn-zone-prev"
                                    aria-label="Previous page"
                                    title="Previous page"
                                    disabled=move || { current_page.get() == 0 && prev_chapter_summary.get().is_none() }
                                    on:click=move |ev| {
                                        ev.stop_propagation();
                                        turn_page(PageTurnAction::Prev);
                                    }
                                >
                                    <span class="reader-turn-chevron" aria-hidden="true">"‹"</span>
                                </button>
                                <button
                                    type="button"
                                    class="reader-turn-zone reader-turn-zone-next"
                                    aria-label="Next page"
                                    title="Next page"
                                    disabled=move || { current_page.get() + 1 >= total_pages.get() && next_chapter_summary.get().is_none() }
                                    on:click=move |ev| {
                                        ev.stop_propagation();
                                        turn_page(PageTurnAction::Next);
                                    }
                                >
                                    <span class="reader-turn-chevron" aria-hidden="true">"›"</span>
                                </button>
                            </Show>

                            // Paged mode inline controls
                            <Show when=move || prefs.get().layout == ReaderLayoutMode::Paged>
                                <div class="paged-footer mt-2" aria-label="Page navigation">
                                    <button
                                        type="button"
                                        class="btn btn-sm"
                                        disabled=move || { current_page.get() == 0 && prev_chapter_summary.get().is_none() }
                                        on:click=move |_| turn_page(PageTurnAction::Prev)
                                    >
                                        {move || if current_page.get() == 0 && prev_chapter_summary.get().is_some() {
                                            "← Prev Chapter"
                                        } else {
                                            "← Prev Page"
                                        }}
                                    </button>
                                    <span class="mono subtle">
                                        {move || format!("Page {} / {}", current_page.get() + 1, total_pages.get())}
                                    </span>
                                    <button
                                        type="button"
                                        class="btn btn-sm"
                                        disabled=move || { current_page.get() + 1 >= total_pages.get() && next_chapter_summary.get().is_none() }
                                        on:click=move |_| turn_page(PageTurnAction::Next)
                                    >
                                        {move || if current_page.get() + 1 >= total_pages.get() && next_chapter_summary.get().is_some() {
                                            "Next Chapter →"
                                        } else {
                                            "Next Page →"
                                        }}
                                    </button>
                                </div>
                            </Show>

                            // Seamless End-of-Chapter Card (M36.1)
                            <Show when=move || { !chapters.get().is_empty() && (prefs.get().layout != ReaderLayoutMode::Paged || current_page.get() + 1 >= total_pages.get()) }>
                                {move || {
                                    let cur_title = current_chapter_title.get();
                                    let wpm = prefs.get().wpm;
                                    match next_chapter_summary.get() {
                                        Some(next_ch) => {
                                            let next_idx = next_ch.index;
                                            let next_title = next_ch.title.clone();
                                            let eta = format_eta_label(next_ch.char_count / 5, wpm);
                                            view! {
                                                <section class="reader-eoc-card" aria-label="End of chapter navigation">
                                                    <div class="reader-eoc-meta">
                                                        <span class="reader-eoc-kicker">{format!("End of {cur_title}")}</span>
                                                        <h3 class="reader-eoc-title">{format!("Next: {next_title}")}</h3>
                                                        <span class="subtle mono reader-eoc-eta">{format!("Est. {eta} read")}</span>
                                                    </div>
                                                    <button
                                                        type="button"
                                                        class="btn btn-primary btn-sm reader-nowrap"
                                                        on:click=move |_| jump_to_chapter_index(next_idx)
                                                    >"Continue to Next Chapter →"</button>
                                                </section>
                                            }.into_any()
                                        }
                                        None => {
                                            let ch_count = chapters.get().len();
                                            view! {
                                                <section class="reader-eoc-card reader-eoc-finished" aria-label="Book finished">
                                                    <div class="reader-eoc-meta">
                                                        <span class="reader-eoc-kicker">"Finished"</span>
                                                        <h3 class="reader-eoc-title">"You've finished this book!"</h3>
                                                        <span class="subtle reader-eoc-eta">{format!("{ch_count} chapters read")}</span>
                                                    </div>
                                                    <A href="/library" attr:class="btn btn-primary btn-sm reader-nowrap">
                                                        "← Back to Library"
                                                    </A>
                                                </section>
                                            }.into_any()
                                        }
                                    }
                                }}
                            </Show>
                        </Show>
                        {move || {
                            let t = hf_templates.get();
                            let b_opt = book.get();
                            let title = b_opt.as_ref().map(|b| b.title.as_str()).unwrap_or("");
                            let author = b_opt.as_ref().map(|b| b.primary_author()).unwrap_or_default();
                            let ch_idx = current_chapter_idx.get();
                            let ch_title = chapters
                                .get()
                                .into_iter()
                                .find(|c| c.index == ch_idx)
                                .map(|c| c.title)
                                .unwrap_or_else(|| format!("Chapter {}", ch_idx + 1));
                            let tel = telemetry.get();
                            let pg = current_page.get() + 1;
                            let pgs = total_pages.get().max(1);
                            let clk = hf_clock.get();
                            let ctx = HfTemplateContext {
                                title,
                                author: &author,
                                chapter: &ch_title,
                                page: pg,
                                pages: pgs,
                                percent: tel.percent_complete,
                                time_left: &tel.chapter_eta,
                                clock: &clk,
                            };
                            let l = expand_hf_template(&t.bottom_left, &ctx);
                            let c = expand_hf_template(&t.bottom_center, &ctx);
                            let r = expand_hf_template(&t.bottom_right, &ctx);
                            (!l.is_empty() || !c.is_empty() || !r.is_empty()).then(|| view! {
                                <div class="reader-running-hf reader-running-footer" aria-hidden="true">
                                    <span class="hf-left">{l}</span>
                                    <span class="hf-center">{c}</span>
                                    <span class="hf-right">{r}</span>
                                </div>
                            })
                        }}
                    </Show>
                </article>

                <Show when=use_docked_translate>
                    <aside class="reader-translation-docked card stack" role="region" aria-label="Gemini Parallel Translation">
                        <div class="panel-header" style="margin-bottom:0;flex-wrap:wrap;gap:8px;">
                            <h3 class="heading-with-tip" style="margin:0;font-size:0.95rem;">
                                "Parallel Translation"
                                <HelpTip term="Gemini Translation" />
                            </h3>
                            <button type="button" class="btn btn-ghost btn-sm" aria-label="Close translation pane" on:click=move |_| translate_open.set(false)>"×"</button>
                        </div>
                        {render_translation_body()}
                    </aside>
                </Show>

                <Show when=use_docked_study>
                    <aside class="reader-study-docked" aria-label="Study companion pane">
                        <h2 id="reader-drawer-heading" class="sr-only">"Reader navigation, search, fictionary, and notes"</h2>
                        <div class="drawer-header reader-study-docked-header">
                            {render_study_tabs()}
                            <div class="reader-study-pane-actions">
                                <button
                                    type="button"
                                    class="btn btn-ghost btn-sm reader-nowrap"
                                    aria-label="Pop out study companion into modal drawer"
                                    title="Pop out drawer"
                                    on:click=move |_| set_study_docked(false)
                                >"◨ Pop-out"</button>
                                <button
                                    type="button"
                                    class="btn btn-ghost btn-sm"
                                    aria-label="Close study companion pane"
                                    on:click=move |_| drawer_open.set(false)
                                >"✕"</button>
                            </div>
                        </div>
                        <div class="drawer-body">
                            {render_study_body()}
                        </div>
                    </aside>
                </Show>
            </div>

            // ---- Floating In-Book Search Match Stepper (M36.2) ----
            <Show when=move || active_search_term.get().is_some()>
                <div class="reader-search-stepper" role="region" aria-label="In-book search match navigation">
                    <span class="mono reader-search-count">
                        {move || {
                            let (_, total) = chapter_search_counts.get();
                            if total == 0 {
                                "0 / 0".to_string()
                            } else {
                                let cur = (active_search_match_idx.get() % total) + 1;
                                format!("{cur} / {total}")
                            }
                        }}
                    </span>
                    <button
                        type="button"
                        class="btn btn-ghost btn-sm"
                        aria-label="Previous search match"
                        title="Previous match"
                        disabled=move || chapter_search_counts.get().1 == 0
                        on:click=move |_| step_search_match(-1)
                    >"↑"</button>
                    <button
                        type="button"
                        class="btn btn-ghost btn-sm"
                        aria-label="Next search match"
                        title="Next match"
                        disabled=move || chapter_search_counts.get().1 == 0
                        on:click=move |_| step_search_match(1)
                    >"↓"</button>
                    <button
                        type="button"
                        class="btn btn-ghost btn-sm"
                        aria-label="Clear search highlights"
                        title="Clear search highlights"
                        on:click=move |_| {
                            active_search_term.set(None);
                            active_search_match_idx.set(0);
                            pending_search_scroll.set(false);
                        }
                    >"✕"</button>
                </div>
            </Show>

            // ---- Floating Auto-Scroll Pause Pill ----
            <Show when=move || auto_scroll_active.get()>
                <div class="autoscroll-pill" role="region" aria-label="Auto-scroll active">
                    <span class="mono">{move || format!("Auto-Scroll {} px/s", layout_extra.get().auto_scroll_speed_px)}</span>
                    <button
                        type="button"
                        class="btn btn-sm btn-primary"
                        on:click=move |_| stop_auto_scroll(true)
                    >"⏸ Pause (Esc)"</button>
                </div>
            </Show>

            // ---- Reader Footer: Interactive Scrubber Progress Bar & Time-Remaining Estimator ----
            <footer class="reader-footer" aria-label="Reading progress and time remaining">
                <div
                    node_ref=scrubber_ref
                    class=move || {
                        if scrubber_dragging.get() {
                            "progress-track reader-telemetry-track is-scrubbing"
                        } else {
                            "progress-track reader-telemetry-track"
                        }
                    }
                    role="slider"
                    tabindex="0"
                    aria-label="Reading progress scrubber — click, drag, or use arrow keys to jump"
                    aria-valuemin="0"
                    aria-valuemax="100"
                    aria-valuenow=move || format!("{:.0}", scrubber_preview_pct.get().unwrap_or_else(|| telemetry.get().percent_complete))
                    aria-valuetext=move || {
                        let pct = scrubber_preview_pct.get().unwrap_or_else(|| telemetry.get().percent_complete);
                        if should_use_two_column_paged(prefs.get().layout, vertical_rl.get()) {
                            format!("{:.0}% — page {} of {}", pct, current_page.get() + 1, total_pages.get().max(1))
                        } else {
                            format!("{:.0}% — passage {}", pct, active_idx.get() + 1)
                        }
                    }
                    on:mousedown=move |ev| {
                        ev.prevent_default();
                        scrubber_drag_origin.set(Some(JumpLocation {
                            chapter_index: current_chapter_idx.get_untracked(),
                            passage_idx: active_idx.get_untracked(),
                        }));
                        scrubber_dragging.set(true);
                        if let Some(frac) = scrubber_fraction_from_x(ev.client_x() as f64) {
                            apply_scrubber_fraction(frac, true);
                        }
                    }
                    on:mousemove=move |ev| {
                        if !scrubber_dragging.get_untracked()
                            && let Some(frac) = scrubber_fraction_from_x(ev.client_x() as f64)
                        {
                            scrubber_preview_pct.set(Some(frac * 100.0));
                        }
                    }
                    on:mouseleave=move |_| {
                        if !scrubber_dragging.get_untracked() {
                            scrubber_preview_pct.set(None);
                        }
                    }
                    on:keydown=move |ev| {
                        let is_paged = should_use_two_column_paged(
                            prefs.get_untracked().layout,
                            vertical_rl.get_untracked(),
                        );
                        match ev.key().as_str() {
                            "ArrowLeft" | "ArrowDown" => {
                                ev.prevent_default();
                                if is_paged {
                                    turn_page(PageTurnAction::Prev);
                                } else {
                                    let prev = active_idx.get_untracked().saturating_sub(1);
                                    jump_to_passage_with_scroll(prev);
                                }
                            }
                            "ArrowRight" | "ArrowUp" => {
                                ev.prevent_default();
                                if is_paged {
                                    turn_page(PageTurnAction::Next);
                                } else if let Some(rd) = bundle.get_untracked()
                                    && !rd.intervals.is_empty()
                                {
                                    let next = (active_idx.get_untracked() + 1).min(rd.intervals.len() - 1);
                                    jump_to_passage_with_scroll(next);
                                }
                            }
                            "Home" => {
                                ev.prevent_default();
                                apply_scrubber_fraction(0.0, true);
                            }
                            "End" => {
                                ev.prevent_default();
                                apply_scrubber_fraction(1.0, true);
                            }
                            _ => {}
                        }
                    }
                >
                    <div
                        class="progress-fill"
                        style=move || {
                            let pct = scrubber_preview_pct.get().unwrap_or_else(|| telemetry.get().percent_complete);
                            format!("width: {:.1}%;", pct.clamp(0.0, 100.0))
                        }
                    ></div>
                    {move || {
                        compute_chapter_tick_positions(&chapters.get())
                            .into_iter()
                            .skip(1)
                            .map(|(ci, title, pct)| {
                                view! {
                                    <span
                                        class="scrubber-tick"
                                        aria-hidden="true"
                                        title=format!("Ch. {}: {title}", ci + 1)
                                        style=format!("left: {pct:.2}%;")
                                    ></span>
                                }
                            })
                            .collect_view()
                    }}
                    {move || {
                        compute_bookmark_pin_positions(&annotations.get(), &chapters.get())
                            .into_iter()
                            .map(|(_id, ci, pct)| {
                                view! {
                                    <span
                                        class="scrubber-bookmark-pin"
                                        aria-hidden="true"
                                        title=format!("Bookmark · Ch. {}", ci + 1)
                                        style=format!("left: {pct:.2}%;")
                                    ></span>
                                }
                            })
                            .collect_view()
                    }}
                    <span
                        class="scrubber-thumb"
                        aria-hidden="true"
                        style=move || {
                            let pct = scrubber_preview_pct.get().unwrap_or_else(|| telemetry.get().percent_complete);
                            format!("left: {:.1}%;", pct.clamp(0.0, 100.0))
                        }
                    ></span>
                    <Show when=move || scrubber_preview_pct.get().is_some()>
                        <span
                            class="scrubber-readout mono"
                            aria-hidden="true"
                            style=move || {
                                let pct = scrubber_preview_pct.get().unwrap_or(0.0).clamp(0.0, 100.0);
                                format!("left: {:.1}%;", pct)
                            }
                        >
                            {move || {
                                let pct = scrubber_preview_pct.get().unwrap_or(0.0);
                                scrubber_tooltip_label(pct, &chapters.get())
                            }}
                        </span>
                    </Show>
                </div>
                <div class="reader-footer-meta">
                    <div class="reader-footer-stats">
                        <span class="mono reader-footer-pct">
                            {move || format!("Ch. {}", current_chapter_idx.get() + 1)}
                        </span>
                        <span aria-hidden="true" class="subtle">"·"</span>
                        <span class="mono reader-footer-pct">
                            {move || format!("{:.0}%", telemetry.get().percent_complete)}
                        </span>
                        <span aria-hidden="true" class="subtle">"·"</span>
                        <span>
                            {move || format!("{} left in chapter", telemetry.get().chapter_eta)}
                        </span>
                        <span aria-hidden="true" class="subtle">"·"</span>
                        <span>
                            {move || format!("{} left in book", telemetry.get().book_eta)}
                        </span>
                    </div>
                    <div class="reader-footer-controls">
                        <Show when=move || prefs.get().layout == ReaderLayoutMode::Paged>
                            <span class="mono subtle">
                                {move || format!("Page {} / {}", current_page.get() + 1, total_pages.get())}
                            </span>
                        </Show>
                    </div>
                </div>
            </footer>

            // ---- Slide-Over Drawer: TOC / In-Book Search / Spoiler-Safe Fictionary / Notes ----
            <Show when=move || drawer_open.get() && !use_docked_study()>
                <div class="drawer-backdrop" on:click=move |_| drawer_open.set(false)>
                    <aside
                        class="drawer reader-drawer"
                        role="dialog"
                        aria-modal="true"
                        aria-labelledby="reader-drawer-heading"
                        on:click=move |ev| ev.stop_propagation()
                    >
                        <h2 id="reader-drawer-heading" class="sr-only">"Reader navigation, search, fictionary, and notes"</h2>
                        <div class="drawer-header">
                            {render_study_tabs()}
                            <div class="reader-study-pane-actions">
                                <Show when=move || state.is_wide_or_ultrawide() && !fullscreen.get()>
                                    <button
                                        type="button"
                                        class="btn btn-ghost btn-sm reader-nowrap"
                                        aria-label="Dock study companion as side pane"
                                        title="Dock side pane"
                                        on:click=move |_| set_study_docked(true)
                                    >"◧ Dock"</button>
                                </Show>
                                <button
                                    type="button"
                                    class="btn btn-ghost btn-sm"
                                    aria-label="Close reader drawer"
                                    on:click=move |_| drawer_open.set(false)
                                >"✕"</button>
                            </div>
                        </div>

                        <div class="drawer-body">
                            {render_study_body()}
                        </div>
                    </aside>
                </div>
            </Show>

            // ---- Persistent Footnote Return Pill ----
            <Show when=move || footnote_return_idx.get().is_some()>
                <div class="footnote-return-pill" role="region" aria-label="Return from footnote">
                    <button
                        type="button"
                        class="btn btn-primary btn-sm"
                        on:click=move |_| {
                            if let Some(origin) = footnote_return_idx.get_untracked() {
                                footnote_return_idx.set(None);
                                jump_to_passage_with_scroll(origin);
                                announcer.announce_polite(&format!("Jumped back to passage {}", origin + 1));
                            }
                        }
                    >
                        {move || format!("↩ Jump back to §{}", footnote_return_idx.get().unwrap_or(0) + 1)}
                    </button>
                    <button
                        type="button"
                        class="btn btn-ghost btn-sm"
                        aria-label="Dismiss jump back button"
                        on:click=move |_| footnote_return_idx.set(None)
                    >"×"</button>
                </div>
            </Show>

            // ---- Inline Footnote / Endnote Preview Popover ----
            <Show when=move || active_footnote.get().is_some()>
                {move || active_footnote.get().map(|fn_state| {
                    let origin_idx = fn_state.origin_passage_idx;
                    let note_idx = fn_state.note_passage_idx;
                    let popover_cls = if fn_state.placed_below {
                        "footnote-popover is-below"
                    } else {
                        "footnote-popover"
                    };
                    let style_str = format!(
                        "left: {:.1}px; top: {:.1}px;",
                        fn_state.left_px,
                        fn_state.top_px
                    );
                    view! {
                        <div
                            node_ref=fn_popover_ref
                            class=popover_cls
                            style=style_str
                            role="dialog"
                            aria-modal="false"
                            aria-label=format!("Footnote {} preview", fn_state.label)
                            on:mousedown=move |ev| ev.stop_propagation()
                        >
                            <div class="footnote-popover-header">
                                <strong class="footnote-popover-title">
                                    {format!("Footnote [{}]", fn_state.label)}
                                </strong>
                                <button
                                    type="button"
                                    class="btn btn-ghost btn-sm"
                                    aria-label="Close footnote preview"
                                    on:click=move |_| active_footnote.set(None)
                                >"×"</button>
                            </div>
                            <div class="footnote-popover-body">
                                {fn_state.text}
                            </div>
                            <div class="footnote-popover-actions">
                                <button
                                    type="button"
                                    class="btn btn-sm btn-primary"
                                    on:click=move |_| {
                                        active_footnote.set(None);
                                        footnote_return_idx.set(None);
                                        jump_to_passage_with_scroll(origin_idx);
                                        announcer.announce_polite(&format!("Jumped back to passage {}", origin_idx + 1));
                                    }
                                >"↩ Jump back"</button>
                                {note_idx.map(|ni| view! {
                                    <button
                                        type="button"
                                        class="btn btn-sm"
                                        on:click=move |_| {
                                            footnote_return_idx.set(Some(origin_idx));
                                            active_footnote.set(None);
                                            jump_to_passage_with_scroll(ni);
                                            announcer.announce_polite(&format!("Jumped to note at passage {}", ni + 1));
                                        }
                                    >"Go to note ↓"</button>
                                })}
                            </div>
                        </div>
                    }
                })}
            </Show>

            // ---- Image / Figure Lightbox Zoom Modal ----
            <Show when=move || lightbox.get().is_some()>
                {move || lightbox.get().map(|lb| {
                    let zoom_pct = (lb.zoom * 100.0).round() as u32;
                    let img_style = if (lb.zoom - 1.0).abs() < 0.001 {
                        "max-width: 100%; max-height: 70vh; width: auto; height: auto;".to_string()
                    } else {
                        format!("width: {:.0}%; max-width: none; height: auto;", lb.zoom * 100.0)
                    };
                    view! {
                        <div
                            class="reader-lightbox-backdrop"
                            role="dialog"
                            aria-modal="true"
                            aria-label="Figure lightbox zoom viewer"
                            on:click=move |_| lightbox.set(None)
                        >
                            <div class="reader-lightbox-dialog" on:click=move |ev| ev.stop_propagation()>
                                <div class="reader-lightbox-toolbar">
                                    <span class="subtle reader-lightbox-label">"Figure Viewer"</span>
                                    <div class="reader-lightbox-controls">
                                        <button
                                            type="button"
                                            class="btn btn-sm"
                                            aria-label="Zoom out figure"
                                            disabled=move || lightbox.get().is_some_and(|s| s.zoom <= MIN_LIGHTBOX_ZOOM + 0.001)
                                            on:click=move |_| lightbox.update(|opt| {
                                                if let Some(s) = opt {
                                                    s.zoom = clamp_lightbox_zoom(s.zoom - LIGHTBOX_ZOOM_STEP);
                                                }
                                            })
                                        >"−"</button>
                                        <span class="mono reader-lightbox-zoom">{format!("{zoom_pct}%")}</span>
                                        <button
                                            type="button"
                                            class="btn btn-sm"
                                            aria-label="Zoom in figure"
                                            disabled=move || { lightbox.get().is_some_and(|s| s.zoom >= MAX_LIGHTBOX_ZOOM - 0.001) }
                                            on:click=move |_| lightbox.update(|opt| {
                                                if let Some(s) = opt {
                                                    s.zoom = clamp_lightbox_zoom(s.zoom + LIGHTBOX_ZOOM_STEP);
                                                }
                                            })
                                        >"+"</button>
                                        <button
                                            type="button"
                                            class="btn btn-sm"
                                            aria-label="Reset figure zoom to 100%"
                                            on:click=move |_| lightbox.update(|opt| {
                                                if let Some(s) = opt {
                                                    s.zoom = 1.0;
                                                }
                                            })
                                        >"Reset"</button>
                                        <button
                                            type="button"
                                            class="btn btn-ghost btn-sm"
                                            aria-label="Close figure lightbox (Escape)"
                                            on:click=move |_| lightbox.set(None)
                                        >"×"</button>
                                    </div>
                                </div>
                                <div class="reader-lightbox-stage">
                                    <img src=lb.src alt=lb.caption.clone() class="reader-lightbox-img" style=img_style />
                                </div>
                                {(!lb.caption.trim().is_empty()).then(|| view! {
                                    <div class="reader-lightbox-caption">{lb.caption}</div>
                                })}
                            </div>
                        </div>
                    }
                })}
            </Show>

            // ---- Instant Double-Click Word Define Mini-Popover ----
            <Show when=move || mini_define.get().is_some()>
                {move || mini_define.get().map(|md| {
                    let word_for_lookup = md.word.clone();
                    let word_for_fict = md.word.clone();
                    let word_for_discuss = md.word.clone();
                    let cls = if md.placed_below {
                        "reader-mini-define is-below"
                    } else {
                        "reader-mini-define"
                    };
                    let style = format!("left: {:.1}px; top: {:.1}px;", md.left_px, md.top_px);
                    view! {
                        <div
                            node_ref=mini_define_ref
                            class=cls
                            style=style
                            role="dialog"
                            aria-label=format!("Definition of {}", md.word)
                            on:mousedown=move |ev| ev.stop_propagation()
                        >
                            <div class="reader-mini-define-head">
                                <strong class="reader-mini-define-word">{md.word.clone()}</strong>
                                <button
                                    type="button"
                                    class="btn btn-ghost btn-sm reader-mini-define-close"
                                    aria-label="Close quick definition"
                                    on:click=move |_| {
                                        mini_define_gen.update(|g| *g = g.wrapping_add(1));
                                        mini_define.set(None);
                                    }
                                >"✕"</button>
                            </div>
                            <div class="reader-mini-define-body">
                                {if md.loading {
                                    view! { <div class="subtle">"Looking up…"</div> }.into_any()
                                } else if let Some(res) = md.result.clone() {
                                    if let Some(entry) = res.definitions.first().cloned() {
                                        view! {
                                            <div class="stack" style="gap:4px;">
                                                <div class="subtle" style="font-size:0.75rem;">
                                                    {format!("{} · {}", entry.part_of_speech, entry.source)}
                                                </div>
                                                <div class="reader-mini-define-text">{entry.definition}</div>
                                                {entry.example.filter(|e| !e.trim().is_empty()).map(|ex| view! {
                                                    <div class="subtle" style="font-style:italic;font-size:0.78rem;">{ex}</div>
                                                })}
                                            </div>
                                        }.into_any()
                                    } else {
                                        let note = if res.note.trim().is_empty() {
                                            "No local definition found. Try Full Lookup or Fictionary.".to_string()
                                        } else {
                                            res.note
                                        };
                                        view! { <div class="subtle">{note}</div> }.into_any()
                                    }
                                } else {
                                    let msg = md
                                        .error
                                        .clone()
                                        .map(|e| {
                                            if is_network_error(&e) {
                                                "Offline — local definition unavailable.".to_string()
                                            } else {
                                                format!("Definition unavailable ({e}).")
                                            }
                                        })
                                        .unwrap_or_else(|| "Definition unavailable.".to_string());
                                    view! { <div class="subtle">{msg}</div> }.into_any()
                                }}
                            </div>
                            <div class="reader-mini-define-actions">
                                <button
                                    type="button"
                                    class="btn btn-sm"
                                    on:click=move |_| {
                                        lookup_query.set(word_for_lookup.clone());
                                        lookup_source.set("local".to_string());
                                        drawer_tab.set(DrawerTab::Lookup);
                                        drawer_open.set(true);
                                        mini_define_gen.update(|g| *g = g.wrapping_add(1));
                                        mini_define.set(None);
                                        run_multi_lookup();
                                    }
                                >"Full Lookup"</button>
                                <button
                                    type="button"
                                    class="btn btn-sm"
                                    on:click=move |_| {
                                        fict_query.set(clamp_fictionary_query(&word_for_fict));
                                        drawer_tab.set(DrawerTab::Fictionary);
                                        drawer_open.set(true);
                                        mini_define_gen.update(|g| *g = g.wrapping_add(1));
                                        mini_define.set(None);
                                        run_fictionary();
                                    }
                                >"Fictionary"</button>
                                <button
                                    type="button"
                                    class="btn btn-sm"
                                    on:click=move |_| {
                                        discuss_passage.set(Some(word_for_discuss.clone()));
                                        discuss_error.set(None);
                                        drawer_tab.set(DrawerTab::Discuss);
                                        drawer_open.set(true);
                                        mini_define_gen.update(|g| *g = g.wrapping_add(1));
                                        mini_define.set(None);
                                    }
                                >"AI Discuss"</button>
                            </div>
                        </div>
                    }
                })}
            </Show>

            // ---- Text-Selection Floating Action Bar ----
            <Show when=move || selection_popover.get().is_some()>
                <div
                    node_ref=popover_ref
                    class=move || {
                        let below = selection_popover
                            .get()
                            .is_some_and(|s| s.anchor.placed_below);
                        let expanded = sel_note_open.get();
                        match (below, expanded) {
                            (true, true) => "selection-popover is-below is-expanded",
                            (true, false) => "selection-popover is-below",
                            (false, true) => "selection-popover is-expanded",
                            (false, false) => "selection-popover",
                        }
                    }
                    style=move || {
                        let Some(sel) = selection_popover.get() else {
                            return String::new();
                        };
                        format!(
                            "left: {:.1}px; top: {:.1}px; max-width: {:.1}px; --sel-caret-left: {:.1}px;",
                            sel.anchor.left_px,
                            sel.anchor.top_px,
                            sel.anchor.max_width_px,
                            sel.anchor.caret_left_px,
                        )
                    }
                    role="toolbar"
                    aria-label="Text selection actions"
                    tabindex="-1"
                    on:mousedown=move |ev| ev.stop_propagation()
                >
                    <div class="sel-popover-colors" role="group" aria-label="Highlight colors">
                        {SELECTION_HIGHLIGHT_COLORS.iter().map(|&(css_key, label, storage_col)| {
                            let label_str = label.to_string();
                            let storage_str = storage_col.to_string();
                            let storage_cls = storage_col.to_string();
                            let storage_pressed = storage_col.to_string();
                            let base_cls = format!("sel-color-dot sel-dot-{css_key}");
                            let aria = format!("Highlight selection {label}");
                            let title = format!("Highlight ({label})");
                            view! {
                                <button
                                    type="button"
                                    class=move || {
                                        if sel_note_open.get() && sel_note_color.get() == storage_cls {
                                            format!("{base_cls} is-selected")
                                        } else {
                                            base_cls.clone()
                                        }
                                    }
                                    aria-label=aria
                                    aria-pressed=move || {
                                        (sel_note_open.get() && sel_note_color.get() == storage_pressed).to_string()
                                    }
                                    title=title
                                    on:mousedown=move |ev| ev.prevent_default()
                                    on:click=move |_| {
                                        if sel_note_open.get_untracked() {
                                            sel_note_color.set(storage_str.clone());
                                            return;
                                        }
                                        let Some(sel) = selection_popover.get_untracked() else {
                                            return;
                                        };
                                        save_annotation_with_quote(
                                            sel.passage_idx,
                                            "highlight",
                                            &storage_str,
                                            String::new(),
                                            Some(sel.text),
                                        );
                                        selection_popover.set(None);
                                        sel_note_open.set(false);
                                        sel_note_text.set(String::new());
                                        clear_window_selection();
                                        announcer.announce_polite(&format!("Saved {label_str} highlight"));
                                    }
                                ></button>
                            }
                        }).collect_view()}
                    </div>
                    <span class="sel-popover-divider" aria-hidden="true"></span>
                    <button
                        type="button"
                        class=move || {
                            if sel_note_open.get() {
                                "sel-popover-btn active"
                            } else {
                                "sel-popover-btn"
                            }
                        }
                        aria-expanded=move || sel_note_open.get().to_string()
                        aria-label="Add inline note for selected text"
                        title="Add Note"
                        on:mousedown=move |ev| ev.prevent_default()
                        on:click=move |_| {
                            let next = !sel_note_open.get_untracked();
                            sel_note_open.set(next);
                            if next {
                                spawn_local(async move {
                                    TimeoutFuture::new(0).await;
                                    focus_element_by_id("sel-inline-note-input");
                                    if let Some(Some(art)) = article_ref.try_get_untracked() {
                                        let pop = popover_ref.try_get_untracked().flatten();
                                        let cur_idx = active_idx.try_get_untracked().unwrap_or(0);
                                        if let Some(updated) = inspect_reader_selection(
                                            art.as_ref(),
                                            pop.as_deref().map(|e| e.as_ref()),
                                            cur_idx,
                                        ) {
                                            let _ = selection_popover.try_set(Some(updated));
                                        }
                                    }
                                });
                            }
                        }
                    >"✎ Add Note"</button>
                    <button
                        type="button"
                        class="sel-popover-btn"
                        aria-label="Look up selected term in Spoiler-Safe Fictionary"
                        title="Fictionary lookup"
                        on:mousedown=move |ev| ev.prevent_default()
                        on:click=move |_| {
                            let Some(sel) = selection_popover.get_untracked() else {
                                return;
                            };
                            let clamped = clamp_fictionary_query(&sel.text);
                            fict_query.set(clamped);
                            drawer_tab.set(DrawerTab::Fictionary);
                            drawer_open.set(true);
                            selection_popover.set(None);
                            clear_window_selection();
                            run_fictionary();
                            spawn_local(async move {
                                TimeoutFuture::new(0).await;
                                focus_element_by_id("reader-fict-input");
                            });
                        }
                    >"◈ Fictionary"</button>
                    <button
                        type="button"
                        class="sel-popover-btn"
                        aria-label="Look up selected text in dictionary and encyclopedia"
                        title="Lookup"
                        on:mousedown=move |ev| ev.prevent_default()
                        on:click=move |_| {
                            let Some(sel) = selection_popover.get_untracked() else {
                                return;
                            };
                            let clamped = clamp_fictionary_query(&sel.text);
                            lookup_query.set(clamped);
                            drawer_tab.set(DrawerTab::Lookup);
                            drawer_open.set(true);
                            selection_popover.set(None);
                            clear_window_selection();
                            run_multi_lookup();
                            spawn_local(async move {
                                TimeoutFuture::new(0).await;
                                focus_element_by_id("reader-lookup-input");
                            });
                        }
                    >"📖 Lookup"</button>
                    <button
                        type="button"
                        class="sel-popover-btn"
                        aria-label="Discuss selected passage with spoiler-safe AI"
                        title="AI Discuss"
                        on:mousedown=move |ev| ev.prevent_default()
                        on:click=move |_| {
                            let Some(sel) = selection_popover.get_untracked() else {
                                return;
                            };
                            discuss_passage.set(Some(sel.text));
                            discuss_error.set(None);
                            drawer_tab.set(DrawerTab::Discuss);
                            drawer_open.set(true);
                            selection_popover.set(None);
                            clear_window_selection();
                            spawn_local(async move {
                                TimeoutFuture::new(0).await;
                                focus_element_by_id("reader-discuss-input");
                            });
                        }
                    >"💬 Discuss"</button>
                    <button
                        type="button"
                        class="sel-popover-btn"
                        aria-label="Translate selected passage"
                        title="Translate"
                        on:mousedown=move |ev| ev.prevent_default()
                        on:click=move |_| {
                            let Some(sel) = selection_popover.get_untracked() else {
                                return;
                            };
                            translate_source_text.set(Some(sel.text));
                            translate_error.set(None);
                            translate_result.set(None);
                            translate_open.set(true);
                            selection_popover.set(None);
                            clear_window_selection();
                        }
                    >"🌐 Translate"</button>
                    <button
                        type="button"
                        class="sel-popover-btn"
                        aria-label="Copy quote with citation"
                        title="Copy Quote"
                        on:mousedown=move |ev| ev.prevent_default()
                        on:click=move |_| {
                            let Some(sel) = selection_popover.get_untracked() else {
                                return;
                            };
                            copy_quote_citation(sel.text);
                            selection_popover.set(None);
                            clear_window_selection();
                        }
                    >"⧉ Copy Quote"</button>
                    <button
                        type="button"
                        class="sel-popover-btn"
                        aria-label="Read selected passage aloud"
                        title="Read Aloud"
                        on:mousedown=move |ev| ev.prevent_default()
                        on:click=move |_| {
                            let Some(sel) = selection_popover.get_untracked() else {
                                return;
                            };
                            speak_selected_text(sel.text);
                            selection_popover.set(None);
                            clear_window_selection();
                        }
                    >"🔊 Read Aloud"</button>
                    <Show when=move || sel_note_open.get()>
                        <form
                            class="sel-inline-note-form"
                            on:submit=move |ev| {
                                ev.prevent_default();
                                let Some(sel) = selection_popover.get_untracked() else {
                                    return;
                                };
                                let note = sel_note_text.get_untracked().trim().to_string();
                                let color = sel_note_color.get_untracked();
                                let kind = if note.is_empty() { "highlight" } else { "note" };
                                save_annotation_with_quote(
                                    sel.passage_idx,
                                    kind,
                                    &color,
                                    note,
                                    Some(sel.text),
                                );
                                sel_note_open.set(false);
                                sel_note_text.set(String::new());
                                selection_popover.set(None);
                                clear_window_selection();
                                announcer.announce_polite("Saved inline highlight and note");
                            }
                        >
                            <input
                                id="sel-inline-note-input"
                                type="text"
                                class="sel-inline-note-input"
                                placeholder="Add a quick note…"
                                aria-label="Inline highlight note"
                                prop:value=move || sel_note_text.get()
                                on:input=move |ev| sel_note_text.set(event_target_value(&ev))
                            />
                            <button type="submit" class="btn btn-sm btn-primary">"Save"</button>
                            <button
                                type="button"
                                class="btn btn-sm btn-ghost"
                                on:click=move |_| {
                                    sel_note_open.set(false);
                                    sel_note_text.set(String::new());
                                }
                            >"Cancel"</button>
                        </form>
                    </Show>
                </div>
            </Show>

            // ---- Pro Audiobook / Whispersync Control Dock (ONLY mounted when audio exists) ----
            <Show
                when=move || audio_src().is_some()
                fallback=move || view! {
                    <Show when=move || ra_playing.get() || ra_paused.get()>
                        <div class="ra-mini-bar" role="region" aria-label="Read-Aloud playback bar">
                            <span class="subtle ra-mini-status">{move || ra_status.get()}</span>
                            <div class="ra-mini-actions">
                                <button
                                    type="button"
                                    class="btn btn-sm"
                                    aria-label="Previous paragraph"
                                    on:click=move |_| step_read_aloud_paragraph(-1)
                                >"⏮"</button>
                                <button
                                    type="button"
                                    class="btn btn-primary btn-sm"
                                    on:click=move |_| start_or_toggle_read_aloud()
                                >{move || if ra_paused.get() { "▶ Resume" } else { "⏸ Pause" }}</button>
                                <button
                                    type="button"
                                    class="btn btn-sm"
                                    aria-label="Next paragraph"
                                    on:click=move |_| step_read_aloud_paragraph(1)
                                >"⏭"</button>
                                <button
                                    type="button"
                                    class="btn btn-sm"
                                    aria-label="Stop reading aloud"
                                    on:click=move |_| stop_read_aloud()
                                >"■ Stop"</button>
                            </div>
                        </div>
                    </Show>
                }
            >
            <div class="audio-dock pro-audio-dock" aria-label="Whispersync audio player">
                <div class="dock-transport">
                    <button
                        type="button"
                        class="btn btn-sm"
                        title="Previous Chapter"
                        on:click=move |_| step_chapter(-1)
                    >"⏮ Ch"</button>
                    <button
                        type="button"
                        class="btn btn-sm"
                        title="Skip back 15 seconds"
                        on:click=move |_| skip_seconds(-15.0)
                    >"-15s"</button>
                    <button
                        type="button"
                        class="btn btn-primary btn-sm"
                        aria-label="Play or Pause"
                        on:click=move |_| {
                            if let Some(el) = audio_ref.get_untracked() {
                                if el.paused() {
                                    play_audio_safe(&el);
                                    is_playing.set(true);
                                    update_media_position_state(&el, true);
                                } else {
                                    let _ = el.pause();
                                    is_playing.set(false);
                                    update_media_position_state(&el, false);
                                }
                            }
                        }
                    >{move || if is_playing.get() { "⏸ Pause" } else { "▶ Play" }}</button>
                    <button
                        type="button"
                        class="btn btn-sm"
                        title="Skip forward 30 seconds"
                        on:click=move |_| skip_seconds(30.0)
                    >"+30s"</button>
                    <button
                        type="button"
                        class="btn btn-sm"
                        title="Next Chapter"
                        on:click=move |_| step_chapter(1)
                    >"Ch ⏭"</button>
                </div>

                <div class="dock-time">
                    <div class="mono" style="font-weight:700;">{move || format_duration_ms(current_ms.get())}</div>
                    <div class="subtle">{move || format!("Ch. {}", current_chapter_idx.get() + 1)}</div>
                </div>

                <audio
                    node_ref=audio_ref
                    controls=true
                    preload="metadata"
                    src=move || audio_src().unwrap_or_default()
                    on:timeupdate=on_time_update
                    on:play=move |_| {
                        is_playing.set(true);
                        if let Some(el) = audio_ref.get_untracked() {
                            el.set_playback_rate(prefs.get_untracked().playback_rate);
                            update_media_position_state(&el, true);
                        }
                    }
                    on:pause=move |_| {
                        is_playing.set(false);
                        if let Some(el) = audio_ref.get_untracked() {
                            update_media_position_state(&el, false);
                            push_sync_position((el.current_time() * 1000.0) as i64, true);
                        }
                    }
                />

                <div class="dock-extras">
                    <div class="dock-mini-field" title="Playback speed">
                        <label for="reader-speed-select" class="subtle">"Speed"</label>
                        <select
                            id="reader-speed-select"
                            class="select dock-select"
                            prop:value=move || format!("{:.2}", prefs.get().playback_rate)
                            on:change=move |ev| {
                                if let Ok(rate) = event_target_value(&ev).parse::<f64>() {
                                    update_prefs(&|p| p.playback_rate = rate);
                                    if let Some(el) = audio_ref.get_untracked() {
                                        el.set_playback_rate(rate);
                                    }
                                }
                            }
                        >
                            {PLAYBACK_SPEEDS.iter().map(|&r| {
                                let val = format!("{r:.2}");
                                let lbl = format_speed(r);
                                view! { <option value=val>{lbl}</option> }
                            }).collect_view()}
                        </select>
                    </div>

                    <div class="dock-mini-field" title="Sleep timer">
                        <span class="sr-label-inline">
                            <label for="reader-sleep-select" class="subtle">"Sleep"</label>
                            <HelpTip term="Sleep Timer" />
                        </span>
                        <select
                            id="reader-sleep-select"
                            class="select dock-select"
                            prop:value=move || sleep_mode.get().as_str().to_string()
                            on:change=move |ev| {
                                set_sleep_timer(SleepTimerMode::from_str_key(&event_target_value(&ev)));
                            }
                        >
                            <option value="off">"Off"</option>
                            <option value="15m">"15m"</option>
                            <option value="30m">"30m"</option>
                            <option value="chapter">"End of Chapter"</option>
                        </select>
                    </div>

                    <Show when=move || sleep_mode.get() != SleepTimerMode::Off>
                        <span class="badge badge-warn mono">
                            {move || match sleep_mode.get() {
                                SleepTimerMode::EndOfChapter => "Ch. End".to_string(),
                                SleepTimerMode::Off => String::new(),
                                _ => format_sleep_countdown(sleep_remaining_s.get()),
                            }}
                        </span>
                    </Show>
                </div>
            </div>
            </Show>
        </div>
            }
        >
            {move || {
                let bid = book_id.get();
                let fmt = comic_format.get().unwrap_or_else(|| "CBZ".to_string());
                let title = book
                    .get()
                    .map(|b| b.title)
                    .unwrap_or_else(|| format!("Comic #{bid}"));
                view! {
                    <ComicReader book_id=bid book_title=title format=fmt />
                }
            }}
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_time_estimation_formats_and_clamps_wpm() {
        assert_eq!(estimate_reading_minutes(0, 240), 0);
        assert_eq!(estimate_reading_minutes(100, 240), 1);
        assert_eq!(estimate_reading_minutes(2400, 240), 10);
        assert_eq!(estimate_reading_minutes(800, 10), 10); // clamped to MIN_WPM=80
        assert_eq!(estimate_reading_minutes(1800, 9999), 2); // clamped to MAX_WPM=900

        assert_eq!(format_eta_label(0, 240), "0m");
        assert_eq!(format_eta_label(40, 240), "< 1m");
        assert_eq!(format_eta_label(180, 240), "1m");
        assert_eq!(format_eta_label(2880, 240), "12m");
        assert_eq!(format_eta_label(19_200, 240), "1h 20m");
        assert_eq!(format_eta_label(14_640, 240), "1h 01m");
    }

    #[test]
    fn wpm_margin_column_width_and_font_clamping() {
        assert_eq!(clamp_wpm(0), MIN_WPM);
        assert_eq!(clamp_wpm(250), 250);
        assert_eq!(clamp_wpm(2000), MAX_WPM);

        assert_eq!(clamp_font_size_px(4), MIN_FONT_SIZE_PX);
        assert_eq!(clamp_font_size_px(20), 20);
        assert_eq!(clamp_font_size_px(99), MAX_FONT_SIZE_PX);
        assert_eq!(step_font_size_px(12, -1), 12);
        assert_eq!(step_font_size_px(18, -2), 16);
        assert_eq!(step_font_size_px(18, 3), 21);
        assert_eq!(step_font_size_px(32, 1), 32);

        assert!((clamp_line_height(0.5) - MIN_LINE_HEIGHT).abs() < 0.001);
        assert!((clamp_line_height(1.74) - 1.7).abs() < 0.001);
        assert!((clamp_line_height(5.0) - MAX_LINE_HEIGHT).abs() < 0.001);
        assert!((clamp_line_height(f32::NAN) - 1.75).abs() < 0.001);

        assert_eq!(clamp_column_width_px(100), MIN_COLUMN_WIDTH_PX);
        assert_eq!(clamp_column_width_px(820), 820);
        assert_eq!(clamp_column_width_px(2500), MAX_COLUMN_WIDTH_PX);

        assert_eq!(clamp_page_margin_px(2), MIN_PAGE_MARGIN_PX);
        assert_eq!(clamp_page_margin_px(48), 48);
        assert_eq!(clamp_page_margin_px(250), MAX_PAGE_MARGIN_PX);

        let dirty = ReaderLayoutExtra {
            column_width_px: 4000,
            page_margin_px: 4,
            paragraph_spacing_em: 5.0,
            letter_spacing_em: -0.5,
            text_align: ReaderTextAlign::Justified,
            drop_caps: true,
            focus_ruler: true,
            reference_mode: true,
            highlight_style: HighlightStyle::Squiggly,
            auto_scroll_speed_px: 999,
            warmth_pct: 80,
            wide_3col_spread: false,
            left_handed_taps: true,
        };
        let clean = dirty.sanitized();
        assert_eq!(clean.warmth_pct, MAX_WARMTH_PCT);
        assert_eq!(clean.column_width_px, MAX_COLUMN_WIDTH_PX);
        assert_eq!(clean.page_margin_px, MIN_PAGE_MARGIN_PX);
        assert!((clean.paragraph_spacing_em - MAX_PARAGRAPH_SPACING_EM).abs() < 0.001);
        assert!((clean.letter_spacing_em - MIN_LETTER_SPACING_EM).abs() < 0.001);
        assert_eq!(clean.text_align, ReaderTextAlign::Justified);
        assert!(clean.drop_caps);
        assert!(clean.focus_ruler);
        assert!(clean.reference_mode);
        assert!(clean.left_handed_taps);
        assert_eq!(clean.highlight_style, HighlightStyle::Squiggly);
        assert_eq!(clean.auto_scroll_speed_px, MAX_AUTO_SCROLL_SPEED);
        let json = serde_json::to_string(&clean).expect("serialize layout extra");
        let parsed: ReaderLayoutExtra =
            serde_json::from_str(&json).expect("deserialize layout extra");
        assert_eq!(parsed, clean);

        // Backward compatibility: older localStorage JSON missing new fields deserializes cleanly.
        let legacy: ReaderLayoutExtra =
            serde_json::from_str(r#"{"column_width_px":820,"page_margin_px":48}"#)
                .expect("legacy layout extra json");
        assert_eq!(legacy.column_width_px, 820);
        assert_eq!(legacy.page_margin_px, 48);
        assert!((legacy.paragraph_spacing_em - DEFAULT_PARAGRAPH_SPACING_EM).abs() < 0.001);
        assert!((legacy.letter_spacing_em - DEFAULT_LETTER_SPACING_EM).abs() < 0.001);
        assert_eq!(legacy.text_align, ReaderTextAlign::Left);
        assert!(!legacy.drop_caps);
        assert!(!legacy.focus_ruler);
        assert!(!legacy.left_handed_taps);
    }

    #[test]
    fn footnote_detection_matching_and_html_decoration() {
        assert_eq!(normalize_footnote_key("[1]"), "1");
        assert_eq!(normalize_footnote_key(" ^12 "), "12");
        assert_eq!(normalize_footnote_key("[note 3]"), "3");
        assert_eq!(normalize_footnote_key("†"), "†");

        assert_eq!(
            extract_note_label_from_block("[1] Original Greek reads logos."),
            Some(("1".to_string(), "1".to_string()))
        );
        assert_eq!(
            extract_note_label_from_block("^2 See also chapter four."),
            Some(("2".to_string(), "2".to_string()))
        );
        assert_eq!(
            extract_note_label_from_block("3. Variant manuscript reading."),
            Some(("3".to_string(), "3".to_string()))
        );
        assert_eq!(
            extract_note_label_from_block("† Translator's remark."),
            Some(("†".to_string(), "†".to_string()))
        );

        let refs = extract_inline_footnote_refs("Alpha [1], beta ^2, gamma ^[3], and note [long phrase].");
        let keys: Vec<&str> = refs.iter().map(|(_, _, k)| k.as_str()).collect();
        assert_eq!(keys, vec!["1", "2", "3"]);

        let intervals = vec![
            ReadAlongIntervalDto {
                ms: 0,
                passage: ReadAlongPassageDto {
                    keys: vec!["ch0:blk0".to_string()],
                    chapter: "Ch 1".to_string(),
                    text: "Main text with ref [1] and ^2.".to_string(),
                    kind: "Paragraph".to_string(),
                    source_start: Some(0),
                    source_end: Some(1),
                },
            },
            ReadAlongIntervalDto {
                ms: 0,
                passage: ReadAlongPassageDto {
                    keys: vec!["ch0:blk1".to_string()],
                    chapter: "Ch 1".to_string(),
                    text: "[1] First endnote explanation.".to_string(),
                    kind: "Note".to_string(),
                    source_start: Some(1),
                    source_end: Some(2),
                },
            },
            ReadAlongIntervalDto {
                ms: 0,
                passage: ReadAlongPassageDto {
                    keys: vec!["ch0:blk2".to_string()],
                    chapter: "Ch 1".to_string(),
                    text: "Second note without explicit marker.".to_string(),
                    kind: "Footnote".to_string(),
                    source_start: Some(2),
                    source_end: Some(3),
                },
            },
        ];

        let map = build_footnote_map(&intervals);
        assert_eq!(map.len(), 2);
        assert_eq!(find_footnote_entry(&map, "1").map(|n| n.passage_idx), Some(1));
        assert_eq!(find_footnote_entry(&map, "2").map(|n| n.passage_idx), Some(2));
        assert!(find_footnote_entry(&map, "99").is_none());

        let html = "Word <mark class=\"hl-yellow\">highlighted [1]</mark> <ruby>漢<rt>かん</rt></ruby> <a role=\"doc-noteref\">2</a> ^9";
        let decorated = decorate_inline_footnote_refs_html(html, &map);
        assert!(decorated.contains("<button type=\"button\" class=\"footnote-ref-btn\" data-fn-ref=\"1\""));
        assert!(decorated.contains("<ruby>漢<rt>かん</rt></ruby>"));
        assert!(decorated.contains("data-fn-ref=\"auto\""));
        assert!(decorated.contains("class=\"footnote-ref-btn is-unresolved\" data-fn-ref=\"9\""));
    }

    #[test]
    fn expanded_typography_and_lightbox_zoom_clamping() {
        assert!((clamp_paragraph_spacing_em(0.1) - MIN_PARAGRAPH_SPACING_EM).abs() < 0.001);
        assert!((clamp_paragraph_spacing_em(1.24) - 1.2).abs() < 0.001);
        assert!((clamp_paragraph_spacing_em(4.0) - MAX_PARAGRAPH_SPACING_EM).abs() < 0.001);
        assert!((clamp_paragraph_spacing_em(f32::NAN) - DEFAULT_PARAGRAPH_SPACING_EM).abs() < 0.001);

        assert!((clamp_letter_spacing_em(-0.5) - MIN_LETTER_SPACING_EM).abs() < 0.001);
        assert!((clamp_letter_spacing_em(0.036) - 0.04).abs() < 0.001);
        assert!((clamp_letter_spacing_em(0.9) - MAX_LETTER_SPACING_EM).abs() < 0.001);
        assert!((clamp_letter_spacing_em(f32::INFINITY) - DEFAULT_LETTER_SPACING_EM).abs() < 0.001);

        assert!((clamp_lightbox_zoom(0.1) - MIN_LIGHTBOX_ZOOM).abs() < 0.001);
        assert!((clamp_lightbox_zoom(1.25) - 1.25).abs() < 0.001);
        assert!((clamp_lightbox_zoom(9.0) - MAX_LIGHTBOX_ZOOM).abs() < 0.001);
        assert!((clamp_lightbox_zoom(f64::NAN) - 1.0).abs() < 0.001);
    }

    #[test]
    fn scrubber_fraction_and_target_index_math() {
        assert!((scrubber_fraction(100.0, 100.0, 400.0) - 0.0).abs() < 0.001);
        assert!((scrubber_fraction(300.0, 100.0, 400.0) - 0.5).abs() < 0.001);
        assert!((scrubber_fraction(500.0, 100.0, 400.0) - 1.0).abs() < 0.001);
        assert!((scrubber_fraction(20.0, 100.0, 400.0) - 0.0).abs() < 0.001);
        assert!((scrubber_fraction(900.0, 100.0, 400.0) - 1.0).abs() < 0.001);
        assert!((scrubber_fraction(200.0, 100.0, 0.0) - 0.0).abs() < 0.001);
        assert!((scrubber_fraction(f64::NAN, 100.0, 400.0) - 0.0).abs() < 0.001);

        assert_eq!(scrubber_target_index(0.0, 0), 0);
        assert_eq!(scrubber_target_index(0.5, 1), 0);
        assert_eq!(scrubber_target_index(0.0, 11), 0);
        assert_eq!(scrubber_target_index(0.5, 11), 5);
        assert_eq!(scrubber_target_index(1.0, 11), 10);
        assert_eq!(scrubber_target_index(1.5, 11), 10);
        assert_eq!(scrubber_target_index(f64::NAN, 11), 0);
    }

    #[test]
    fn local_book_position_json_round_trip_and_key_format() {
        assert_eq!(local_pos_storage_key(42), "calibre_web_local_pos_42");
        let pos = LocalBookPosition {
            chapter_index: 3,
            passage_idx: 17,
            page_index: 2,
        };
        let json = serialize_local_pos(&pos).expect("serialize local position");
        assert_eq!(parse_local_pos(&json), Some(pos));
        assert_eq!(parse_local_pos("not-json"), None);
        assert_eq!(
            parse_local_pos(r#"{"chapter_index":5}"#),
            Some(LocalBookPosition {
                chapter_index: 5,
                passage_idx: 0,
                page_index: 0,
            })
        );
    }

    #[test]
    fn percent_complete_math_handles_edge_cases() {
        assert!((compute_percent_complete(0, 0) - 0.0).abs() < 0.001);
        assert!((compute_percent_complete(50, 0) - 0.0).abs() < 0.001);
        assert!((compute_percent_complete(0, 500) - 0.0).abs() < 0.001);
        assert!((compute_percent_complete(125, 500) - 25.0).abs() < 0.001);
        assert!((compute_percent_complete(500, 500) - 100.0).abs() < 0.001);
        assert!((compute_percent_complete(900, 500) - 100.0).abs() < 0.001);
    }

    #[test]
    fn page_turn_and_editable_target_guards() {
        assert_eq!(page_turn_target(0, 10, PageTurnAction::Prev), 0);
        assert_eq!(page_turn_target(3, 10, PageTurnAction::Prev), 2);
        assert_eq!(page_turn_target(3, 10, PageTurnAction::Next), 4);
        assert_eq!(page_turn_target(9, 10, PageTurnAction::Next), 9);
        assert_eq!(page_turn_target(5, 10, PageTurnAction::First), 0);
        assert_eq!(page_turn_target(5, 10, PageTurnAction::Last), 9);
        assert_eq!(page_turn_target(0, 0, PageTurnAction::Last), 0);

        assert!(is_editable_tag_or_attr("INPUT", None));
        assert!(is_editable_tag_or_attr("textarea", None));
        assert!(is_editable_tag_or_attr("Select", None));
        assert!(is_editable_tag_or_attr("div", Some("")));
        assert!(is_editable_tag_or_attr("div", Some("true")));
        assert!(is_editable_tag_or_attr("div", Some("plaintext-only")));
        assert!(!is_editable_tag_or_attr("div", Some("false")));
        assert!(!is_editable_tag_or_attr("article", None));
    }

    #[test]
    fn selection_text_normalization_handles_whitespace_and_unicode() {
        assert_eq!(normalize_selection_text(""), None);
        assert_eq!(normalize_selection_text("   \t\n\r  "), None);
        assert_eq!(normalize_selection_text("\u{00a0}\u{2003}"), None);
        assert_eq!(
            normalize_selection_text("  In the   beginning\n\twas the\tWord.  "),
            Some("In the beginning was the Word.".to_string())
        );
        assert_eq!(
            normalize_selection_text("  א"),
            Some("א".to_string())
        );
        assert_eq!(
            normalize_selection_text("  日本語\n  テスト  "),
            Some("日本語 テスト".to_string())
        );
    }

    #[test]
    fn quote_citation_formatting_covers_metadata_combinations() {
        assert_eq!(
            format_quote_citation("  Call me\n  Ishmael. ", "Moby-Dick", "Herman Melville"),
            "\"Call me Ishmael.\" — Moby-Dick, Herman Melville"
        );
        assert_eq!(
            format_quote_citation("A quiet passage", "Anonymous Chronicle", "  "),
            "\"A quiet passage\" — Anonymous Chronicle"
        );
        assert_eq!(
            format_quote_citation("A quiet passage", "", "Jane Austen"),
            "\"A quiet passage\" — Jane Austen"
        );
        assert_eq!(
            format_quote_citation("Just a phrase", " ", " "),
            "\"Just a phrase\""
        );
    }

    #[test]
    fn popover_viewport_clamping_centers_clamps_and_flips() {
        // Plenty of room above, centered horizontally
        let centered = clamp_selection_popover(400.0, 300.0, 120.0, 24.0, 1280.0, 800.0, 480.0, 48.0);
        assert!(!centered.placed_below);
        assert!((centered.left_px - 220.0).abs() < 0.01);
        assert!((centered.top_px - 240.0).abs() < 0.01);
        assert!((centered.caret_left_px - 240.0).abs() < 0.01);

        // Near left edge: clamp left to margin, caret tracks selection center
        let left_edge = clamp_selection_popover(10.0, 300.0, 40.0, 20.0, 1280.0, 800.0, 480.0, 48.0);
        assert!(!left_edge.placed_below);
        assert!((left_edge.left_px - POPOVER_MARGIN_PX).abs() < 0.01);
        assert!((left_edge.caret_left_px - 18.0).abs() < 0.01);

        // Near right edge: clamp right so left + width <= viewport - margin
        let right_edge = clamp_selection_popover(1220.0, 300.0, 50.0, 20.0, 1280.0, 800.0, 480.0, 48.0);
        assert!(!right_edge.placed_below);
        assert!((right_edge.left_px - (1280.0 - 480.0 - POPOVER_MARGIN_PX)).abs() < 0.01);
        assert!(right_edge.caret_left_px <= 480.0 - 18.0 + 0.01);
        assert!(right_edge.caret_left_px > 240.0);

        // Near top edge: flip below selection
        let near_top = clamp_selection_popover(400.0, 24.0, 100.0, 22.0, 1280.0, 800.0, 480.0, 48.0);
        assert!(near_top.placed_below);
        assert!((near_top.top_px - (24.0 + 22.0 + POPOVER_GAP_PX)).abs() < 0.01);

        // Narrow mobile viewport & extreme tall selection: never overflows
        let mobile = clamp_selection_popover(40.0, 10.0, 280.0, 500.0, 360.0, 560.0, 520.0, 88.0);
        assert!(mobile.placed_below);
        assert!((mobile.max_width_px - (360.0 - 2.0 * POPOVER_MARGIN_PX)).abs() < 0.01);
        assert!(mobile.left_px >= POPOVER_MARGIN_PX);
        assert!(mobile.left_px + mobile.max_width_px <= 360.0 - POPOVER_MARGIN_PX + 0.01);
        assert!(mobile.top_px >= POPOVER_MARGIN_PX);
        assert!(mobile.top_px + 88.0 <= 560.0 - POPOVER_MARGIN_PX + 0.01);

        // Non-finite inputs stay safely bounded
        let nan_case = clamp_selection_popover(f64::NAN, f64::INFINITY, -5.0, f64::NAN, 0.0, -10.0, 0.0, -1.0);
        assert!(nan_case.left_px.is_finite());
        assert!(nan_case.top_px.is_finite());
        assert!(nan_case.caret_left_px.is_finite());
        assert!(nan_case.left_px >= POPOVER_MARGIN_PX);
        assert!(nan_case.top_px >= POPOVER_MARGIN_PX);

        // Highlight UI labels map cleanly onto canonical annotation colors
        assert_eq!(SELECTION_HIGHLIGHT_COLORS.len(), 4);
        let ui_names: Vec<&str> = SELECTION_HIGHLIGHT_COLORS.iter().map(|(l, _, _)| *l).collect();
        assert_eq!(ui_names, vec!["gold", "mint", "sky", "rose"]);
        for &(_, _, canonical) in SELECTION_HIGHLIGHT_COLORS {
            assert_eq!(normalize_annotation_color(canonical), canonical);
        }
    }

    #[test]
    fn popover_clamps_within_article_sidebar_bounds() {
        // Article starts at x=300 (sidebar occupies left 0..299) and ends at x=1100.
        let clamped_left =
            clamp_selection_popover_in_bounds(310.0, 260.0, 40.0, 20.0, 1280.0, 800.0, 480.0, 48.0, 300.0, 1100.0);
        assert!((clamped_left.left_px - 300.0).abs() < 0.01);
        assert!((clamped_left.caret_left_px - 30.0).abs() < 0.01);

        let clamped_right =
            clamp_selection_popover_in_bounds(1060.0, 260.0, 30.0, 20.0, 1280.0, 800.0, 480.0, 48.0, 300.0, 1100.0);
        assert!((clamped_right.left_px - (1100.0 - 480.0)).abs() < 0.01);
        assert!(clamped_right.caret_left_px > 240.0);
    }

    #[test]
    fn fictionary_query_clamp_and_block_fallback_helpers() {
        assert_eq!(clamp_fictionary_query("  Jean   Valjean  "), "Jean Valjean");
        let long = "The quick brown fox jumps over the lazy dog and then keeps wandering across the distant valley";
        let clamped = clamp_fictionary_query(long);
        assert!(clamped.chars().count() <= MAX_FICTIONARY_QUERY_CHARS);
        assert!(!clamped.ends_with(' '));

        assert!(is_not_found_error("HTTP 404: no read-along bundle"));
        assert!(!is_not_found_error("HTTP 500: boom"));

        assert_eq!(normalize_block_kind("Heading"), "heading");
        assert_eq!(normalize_block_kind("SceneBreak"), "scenebreak");
        assert_eq!(normalize_block_kind("scene_break"), "scenebreak");
        assert_eq!(normalize_block_kind("Equation"), "equation");
        assert_eq!(normalize_block_kind("Unknown"), "paragraph");

        assert!(should_use_two_column_paged(ReaderLayoutMode::Paged, false));
        assert!(!should_use_two_column_paged(ReaderLayoutMode::Paged, true));
        assert!(!should_use_two_column_paged(ReaderLayoutMode::Scroll, false));

        let content = ChapterContentDto {
            book_id: 42,
            index: 2,
            title: "Chapter III".to_string(),
            total_chapters: 9,
            word_count: 100,
            char_count: 600,
            blocks: vec![ChapterBlockDto {
                index: 0,
                kind: "Paragraph".to_string(),
                text: "Hello world.".to_string(),
                html: None,
                href: None,
                mathml: None,
                tex: None,
            }],
        };
        let b = chapter_content_to_bundle(&content);
        assert_eq!(b.edition, "text-only");
        assert_eq!(b.intervals.len(), 1);
        assert_eq!(b.intervals[0].passage.chapter, "Chapter III");
        assert_eq!(b.intervals[0].passage.text, "Hello world.");
    }

    #[test]
    fn inline_mark_substring_highlights_preserve_ruby_tags() {
        let mk_ann = |kind: &str, color: &str, quote: &str| AnnotationDto {
            id: 1,
            user_id: 1,
            book_uuid: "u".to_string(),
            chapter_index: 0,
            start_offset: 0,
            end_offset: 0,
            color: color.to_string(),
            kind: kind.to_string(),
            quote: quote.to_string(),
            note: String::new(),
            created_at: String::new(),
            updated_at: String::new(),
        };

        let anns = vec![mk_ann("highlight", "yellow", "beginning")];
        assert_eq!(
            is_full_passage_highlight("In the beginning was the Word.", &anns),
            None
        );
        let out = apply_inline_highlights_html(
            "In the beginning <ruby>漢<rt>かん</rt></ruby> was the Word.",
            &anns,
        );
        assert!(out.contains("<mark class=\"hl-yellow\">beginning</mark>"));
        assert!(out.contains("<ruby>漢<rt>かん</rt></ruby>"));

        let empty_q = vec![mk_ann("highlight", "green", "")];
        assert_eq!(
            is_full_passage_highlight("Whole paragraph", &empty_q),
            Some("green")
        );
        let full_q = vec![mk_ann("highlight", "pink", "Whole paragraph")];
        assert_eq!(
            is_full_passage_highlight("Whole paragraph", &full_q),
            Some("pink")
        );
    }

    #[test]
    fn user_css_sanitization_and_paper_scoping() {
        assert_eq!(scope_user_css_to_paper("   ").unwrap(), "");
        assert!(scope_user_css_to_paper("@import url(https://evil.test/x.css);").is_err());
        assert!(scope_user_css_to_paper("p { background: url(java script:alert(1)); }").is_err());
        assert!(scope_user_css_to_paper("p { width: expression(alert(1)); }").is_err());
        assert!(scope_user_css_to_paper("p { color: red; } </style><script>x</script>").is_err());
        assert!(scope_user_css_to_paper("/* sneaky */ @IM\nPORT 'foo.css';").is_err());

        let bare = scope_user_css_to_paper("text-indent: 1.5em; color: navy;").unwrap();
        assert_eq!(bare, ".reader-paper { text-indent: 1.5em; color: navy; }");

        let rules = scope_user_css_to_paper("p, blockquote { margin: 1em 0; } body { font-size: 18px; } .reader-paper h2 { color: teal; }").unwrap();
        assert!(rules.contains(".reader-paper p, .reader-paper blockquote { margin: 1em 0; }"));
        assert!(rules.contains(".reader-paper { font-size: 18px; }"));
        assert!(rules.contains(".reader-paper h2 { color: teal; }"));

        let media = scope_user_css_to_paper("@media (min-width: 800px) { p { line-height: 2; } }").unwrap();
        assert!(media.contains("@media (min-width: 800px) { .reader-paper p { line-height: 2; } }"));
    }

    #[test]
    fn header_footer_six_slot_template_expansion() {
        let ctx = HfTemplateContext {
            title: "Dune",
            author: "Frank Herbert",
            chapter: "Arrival",
            page: 4,
            pages: 12,
            percent: 33.6,
            time_left: "14m",
            clock: "21:45",
        };
        assert_eq!(expand_hf_template("", &ctx), "");
        assert_eq!(expand_hf_template("{title} — {author}", &ctx), "Dune — Frank Herbert");
        assert_eq!(
            expand_hf_template("{chapter} | {page}/{pages} | {percent} | {time_left} | {clock}", &ctx),
            "Arrival | 4/12 | 34% | 14m | 21:45"
        );
        let over = HfTemplateContext { percent: 150.0, page: 0, pages: 0, ..ctx };
        assert_eq!(expand_hf_template("{page}/{pages} ({percent})", &over), "1/1 (100%)");

        let defaults = ReaderHeaderFooterTemplates::default();
        assert_eq!(defaults.top_left, "{title}");
        assert_eq!(defaults.top_center, "");
        assert_eq!(defaults.top_right, "{chapter}");
        assert_eq!(defaults.bottom_left, "{page}/{pages}");
        assert_eq!(defaults.bottom_center, "");
        assert_eq!(defaults.bottom_right, "{percent} · {time_left}");
    }

    #[test]
    fn jump_history_push_back_forward_and_truncate() {
        let loc = |c, p| JumpLocation {
            chapter_index: c,
            passage_idx: p,
        };
        let mut h = JumpHistory::new(4);
        assert!(!h.can_go_back());
        assert!(!h.can_go_forward());
        assert_eq!(h.go_back(), None);
        assert_eq!(h.go_forward(), None);

        // Self-jump is ignored.
        h.push_jump(loc(0, 1), loc(0, 1));
        assert!(!h.can_go_back());

        h.push_jump(loc(0, 1), loc(1, 5));
        h.push_jump(loc(1, 5), loc(3, 2));
        assert!(h.can_go_back());
        assert!(!h.can_go_forward());

        assert_eq!(h.go_back(), Some(loc(1, 5)));
        assert!(h.can_go_forward());
        assert_eq!(h.go_back(), Some(loc(0, 1)));
        assert!(!h.can_go_back());
        assert_eq!(h.go_forward(), Some(loc(1, 5)));

        // Pushing from the middle truncates forward branch.
        h.push_jump(loc(1, 5), loc(4, 9));
        assert!(!h.can_go_forward());
        assert_eq!(h.go_back(), Some(loc(1, 5)));
        assert_eq!(h.go_forward(), Some(loc(4, 9)));

        // Max length cap trims oldest entries cleanly.
        h.push_jump(loc(4, 9), loc(5, 0));
        h.push_jump(loc(5, 0), loc(6, 0));
        assert!(h.entries.len() <= 4);
    }

    #[test]
    fn highlight_style_classes_ref_mode_and_lookup_helpers() {
        assert_eq!(HighlightStyle::Solid.css_class(), "hl-style-solid");
        assert_eq!(HighlightStyle::Underline.css_class(), "hl-style-underline");
        assert_eq!(HighlightStyle::Squiggly.css_class(), "hl-style-squiggly");
        assert_eq!(HighlightStyle::Outline.css_class(), "hl-style-outline");
        assert_eq!(HighlightStyle::ALL.len(), 4);

        assert_eq!(format_ref_badge(0, 3), "1.4");
        assert_eq!(format_ref_citation("Dune", 0, 3), "Dune, Ch. 1, §4");
        assert_eq!(format_ref_citation("  ", 2, 0), "Ch. 3, §1");

        assert_eq!(percent_encode_query("hello world & more"), "hello%20world%20%26%20more");
        assert!(is_safe_external_url("https://en.wiktionary.org/wiki/dune"));
        assert!(is_safe_external_url("http://localhost:8080/x"));
        assert!(!is_safe_external_url("javascript:alert(1)"));
        assert!(!is_safe_external_url("data:text/html,hi"));
    }

    #[test]
    fn classify_swipe_delta_handles_direction_angle_and_nan() {
        assert_eq!(classify_swipe_delta(80.0, 10.0), Some(-1));
        assert_eq!(classify_swipe_delta(-80.0, 10.0), Some(1));
        assert_eq!(classify_swipe_delta(48.0, 0.0), Some(-1));
        assert_eq!(classify_swipe_delta(-48.0, 0.0), Some(1));
        assert_eq!(classify_swipe_delta(47.0, 0.0), None);
        assert_eq!(classify_swipe_delta(60.0, 50.0), None); // too diagonal / vertical
        assert_eq!(classify_swipe_delta(10.0, 90.0), None); // vertical scroll
        assert_eq!(classify_swipe_delta(f64::NAN, 0.0), None);
        assert_eq!(classify_swipe_delta(80.0, f64::INFINITY), None);
    }

    #[test]
    fn apply_search_highlights_html_is_tag_safe_and_ci() {
        let html = r#"<p class="term" data-term="term">Find Term and TERM inside <span title="term">text</span>.</p>"#;
        let (out, count) = apply_search_highlights_html(html, "term", 1);
        assert_eq!(count, 2);
        // Attributes must remain untouched
        assert!(out.contains(r#"class="term" data-term="term""#));
        assert!(out.contains(r#"title="term""#));
        // First match inactive, second match active
        assert!(out.contains(r#"<mark class="reader-search-hit">Term</mark>"#));
        assert!(out.contains(r#"<mark class="reader-search-hit reader-search-hit-active">TERM</mark>"#));

        // Empty term leaves HTML unchanged
        let (same, c0) = apply_search_highlights_html(html, "   ", 0);
        assert_eq!(c0, 0);
        assert_eq!(same, html);

        // Regex metacharacters treated literally
        let (lit, cl) = apply_search_highlights_html("Cost is $5.00 (USD).", "$5.00", 0);
        assert_eq!(cl, 1);
        assert!(lit.contains(r#"<mark class="reader-search-hit reader-search-hit-active">$5.00</mark>"#));
    }

    #[test]
    fn scrubber_ticks_bookmarks_and_tooltip_label() {
        let chs = vec![
            ChapterSummaryDto {
                index: 0,
                title: "Prologue".to_string(),
                block_count: 10,
                char_count: 1000,
            },
            ChapterSummaryDto {
                index: 1,
                title: "The Voyage".to_string(),
                block_count: 25,
                char_count: 3000,
            },
        ];
        let ticks = compute_chapter_tick_positions(&chs);
        assert_eq!(ticks.len(), 2);
        assert!((ticks[0].2 - 0.0).abs() < 0.01);
        assert!((ticks[1].2 - 25.0).abs() < 0.01);

        assert_eq!(scrubber_tooltip_label(10.0, &chs), "Ch. 1: Prologue · 10%");
        assert_eq!(scrubber_tooltip_label(50.0, &chs), "Ch. 2: The Voyage · 50%");
        assert_eq!(scrubber_tooltip_label(42.0, &[]), "42%");

        let anns = vec![
            AnnotationDto {
                id: 11,
                user_id: 1,
                book_uuid: "u".to_string(),
                chapter_index: 1,
                start_offset: 0,
                end_offset: 1,
                color: "blue".to_string(),
                kind: "bookmark".to_string(),
                quote: String::new(),
                note: String::new(),
                created_at: String::new(),
                updated_at: String::new(),
            },
            AnnotationDto {
                id: 12,
                user_id: 1,
                book_uuid: "u".to_string(),
                chapter_index: 0,
                start_offset: 0,
                end_offset: 1,
                color: "yellow".to_string(),
                kind: "highlight".to_string(),
                quote: "abc".to_string(),
                note: String::new(),
                created_at: String::new(),
                updated_at: String::new(),
            },
        ];
        let pins = compute_bookmark_pin_positions(&anns, &chs);
        assert_eq!(pins.len(), 1);
        assert_eq!(pins[0].0, 11);
        assert!(pins[0].2 >= 25.0 && pins[0].2 <= 100.0);
    }

    #[test]
    fn reader_presets_apply_and_warmth_clamps() {
        assert_eq!(clamp_warmth_pct(0), 0);
        assert_eq!(clamp_warmth_pct(25), 25);
        assert_eq!(clamp_warmth_pct(50), 50);
        assert_eq!(clamp_warmth_pct(99), 50);
        assert_eq!(ReaderPreset::ALL.len(), 5);

        for preset in ReaderPreset::ALL {
            let mut p = ReaderPrefs::default();
            let mut x = ReaderLayoutExtra::default();
            preset.apply(&mut p, &mut x);
            assert!(!preset.label().is_empty());
            assert!(x.warmth_pct <= 50);
            assert!(p.font_size_px >= MIN_FONT_SIZE_PX && p.font_size_px <= MAX_FONT_SIZE_PX);
        }

        let mut p = ReaderPrefs::default();
        let mut x = ReaderLayoutExtra::default();
        ReaderPreset::MidnightOled.apply(&mut p, &mut x);
        assert_eq!(p.theme, ReaderTheme::AmoledBlack);
        assert!(x.warmth_pct > 0);

        ReaderPreset::DyslexiaComfort.apply(&mut p, &mut x);
        assert_eq!(p.font, ReaderFont::DyslexicFriendly);
        assert!(x.letter_spacing_em > 0.0);

        ReaderPreset::DaylightPaper.apply(&mut p, &mut x);
        assert_eq!(p.theme, ReaderTheme::LightPaper);
        assert_eq!(x.warmth_pct, 0);

        let raw_json = r#"{"column_width_px":780,"warmth_pct":90}"#;
        let parsed: ReaderLayoutExtra = serde_json::from_str(raw_json).unwrap();
        assert_eq!(parsed.sanitized().warmth_pct, 50);

        let legacy_json = r#"{"column_width_px":700}"#;
        let legacy: ReaderLayoutExtra = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(legacy.warmth_pct, 0);
    }

    #[test]
    fn extract_single_lookup_word_trims_and_rejects_invalid() {
        assert_eq!(extract_single_lookup_word("hello"), Some("hello".to_string()));
        assert_eq!(
            extract_single_lookup_word("  “ephemeral,”  "),
            Some("ephemeral".to_string())
        );
        assert_eq!(
            extract_single_lookup_word("(well-known!)"),
            Some("well-known".to_string())
        );
        assert_eq!(
            extract_single_lookup_word("don’t."),
            Some("don’t".to_string())
        );
        assert_eq!(extract_single_lookup_word("   "), None);
        assert_eq!(extract_single_lookup_word("..."), None);
        assert_eq!(extract_single_lookup_word("12345"), None);
        assert_eq!(extract_single_lookup_word("two words"), None);
        assert_eq!(extract_single_lookup_word("word\nnext"), None);
        let too_long = "a".repeat(MAX_SINGLE_LOOKUP_WORD_CHARS + 1);
        assert_eq!(extract_single_lookup_word(&too_long), None);
    }

    #[test]
    fn effective_spread_columns_covers_all_combinations() {
        use crate::state::ViewportTier;
        for vp in [
            ViewportTier::Compact,
            ViewportTier::Standard,
            ViewportTier::Wide,
            ViewportTier::Ultrawide,
        ] {
            for wide_3col in [false, true] {
                assert_eq!(
                    effective_spread_columns(ReaderLayoutMode::Scroll, false, vp, wide_3col),
                    1
                );
                assert_eq!(
                    effective_spread_columns(ReaderLayoutMode::Scroll, true, vp, wide_3col),
                    1
                );
                assert_eq!(
                    effective_spread_columns(ReaderLayoutMode::Paged, true, vp, wide_3col),
                    1
                );
            }
        }
        assert_eq!(
            effective_spread_columns(ReaderLayoutMode::Paged, false, ViewportTier::Compact, false),
            2
        );
        assert_eq!(
            effective_spread_columns(ReaderLayoutMode::Paged, false, ViewportTier::Compact, true),
            2
        );
        assert_eq!(
            effective_spread_columns(ReaderLayoutMode::Paged, false, ViewportTier::Standard, false),
            2
        );
        assert_eq!(
            effective_spread_columns(ReaderLayoutMode::Paged, false, ViewportTier::Standard, true),
            2
        );
        assert_eq!(
            effective_spread_columns(ReaderLayoutMode::Paged, false, ViewportTier::Wide, false),
            2
        );
        assert_eq!(
            effective_spread_columns(ReaderLayoutMode::Paged, false, ViewportTier::Wide, true),
            2
        );
        assert_eq!(
            effective_spread_columns(ReaderLayoutMode::Paged, false, ViewportTier::Ultrawide, false),
            2
        );
        assert_eq!(
            effective_spread_columns(ReaderLayoutMode::Paged, false, ViewportTier::Ultrawide, true),
            3
        );

        let three_col = ReaderLayoutExtra {
            column_width_px: 1680,
            wide_3col_spread: true,
            ..ReaderLayoutExtra::default()
        }
        .sanitized();
        assert_eq!(three_col.column_width_px, MAX_COLUMN_WIDTH_3COL_PX);
        assert!(three_col.wide_3col_spread);

        let three_col_over = ReaderLayoutExtra {
            column_width_px: 2400,
            wide_3col_spread: true,
            ..ReaderLayoutExtra::default()
        }
        .sanitized();
        assert_eq!(three_col_over.column_width_px, MAX_COLUMN_WIDTH_3COL_PX);

        let legacy: ReaderLayoutExtra =
            serde_json::from_str(r#"{"column_width_px":780}"#).expect("legacy json");
        assert!(!legacy.wide_3col_spread);
    }

    #[test]
    fn choose_initial_story_chapter_skips_front_matter() {
        assert_eq!(choose_initial_story_chapter(&[]), 0);

        let alice = vec![
            ChapterSummaryDto {
                index: 0,
                title: "Opening".to_string(),
                block_count: 1,
                char_count: 80,
            },
            ChapterSummaryDto {
                index: 1,
                title: "Alice's Adventures in Wonderland".to_string(),
                block_count: 2,
                char_count: 220,
            },
            ChapterSummaryDto {
                index: 2,
                title: "THE MILLENNIUM FULCRUM EDITION 3.0".to_string(),
                block_count: 1,
                char_count: 35,
            },
            ChapterSummaryDto {
                index: 3,
                title: "Contents".to_string(),
                block_count: 12,
                char_count: 420,
            },
            ChapterSummaryDto {
                index: 4,
                title: "CHAPTER I. Down the Rabbit-Hole".to_string(),
                block_count: 64,
                char_count: 11000,
            },
        ];
        assert_eq!(choose_initial_story_chapter(&alice), 4);

        let fallback = vec![
            ChapterSummaryDto {
                index: 0,
                title: "Cover".to_string(),
                block_count: 1,
                char_count: 20,
            },
            ChapterSummaryDto {
                index: 1,
                title: "Contents".to_string(),
                block_count: 5,
                char_count: 300,
            },
        ];
        assert_eq!(choose_initial_story_chapter(&fallback), 1);

        let all_short = vec![
            ChapterSummaryDto {
                index: 0,
                title: "Cover".to_string(),
                block_count: 1,
                char_count: 20,
            },
            ChapterSummaryDto {
                index: 1,
                title: "Dedication".to_string(),
                block_count: 1,
                char_count: 40,
            },
        ];
        assert_eq!(choose_initial_story_chapter(&all_short), 0);
    }

    #[test]
    fn compute_page_slices_partitions_without_gaps_or_overlaps() {
        let make_iv = |words: usize| ReadAlongIntervalDto {
            ms: 0,
            passage: ReadAlongPassageDto {
                keys: Vec::new(),
                chapter: "Ch 1".to_string(),
                text: std::iter::repeat("word").take(words).collect::<Vec<_>>().join(" "),
                kind: "Paragraph".to_string(),
                source_start: None,
                source_end: None,
            },
        };

        // Empty
        assert!(compute_page_slices(&[], 2, 18).is_empty());

        // Single long passage stays intact on 1 page
        let single = vec![make_iv(1200)];
        let s_single = compute_page_slices(&single, 1, 18);
        assert_eq!(s_single, vec![(0, 1)]);
        assert_eq!(page_index_for_interval(&s_single, 0), 0);

        // Medium & long chapters partition 0..len cleanly
        for (count, words_each, cols, font) in [
            (6, 80, 1, 18),
            (18, 95, 2, 18),
            (30, 110, 3, 18),
            (20, 75, 2, 28),
            (20, 75, 2, 13),
        ] {
            let ivs: Vec<_> = (0..count).map(|_| make_iv(words_each)).collect();
            let slices = compute_page_slices(&ivs, cols, font);
            assert!(!slices.is_empty());
            let mut cursor = 0usize;
            for &(start, end) in &slices {
                assert_eq!(start, cursor, "gap or overlap in slices");
                assert!(end > start, "empty slice emitted");
                cursor = end;
            }
            assert_eq!(cursor, count, "slices must cover entire interval list");
            assert_eq!(page_index_for_interval(&slices, 0), 0);
            assert_eq!(page_index_for_interval(&slices, count - 1), slices.len() - 1);
        }

        // 2-page spread fits more words per page than 1-col, and 3-col fits more than 2-col
        let long_ch: Vec<_> = (0..25).map(|_| make_iv(90)).collect();
        let p1 = compute_page_slices(&long_ch, 1, 18).len();
        let p2 = compute_page_slices(&long_ch, 2, 18).len();
        let p3 = compute_page_slices(&long_ch, 3, 18).len();
        assert!(p1 > p2 && p2 >= p3);
    }

    #[test]
    fn resolve_saved_resume_position_prefers_local_and_falls_back_to_progress() {
        let local = LocalBookPosition {
            chapter_index: 3,
            passage_idx: 12,
            page_index: 2,
        };
        let progress = ReadingProgressRecord {
            book_id: 7,
            chapter_index: 5,
            chapter_title: "Chapter 6".to_string(),
            passage_idx: 24,
            percent: 42.0,
            eta_label: "1h 10m".to_string(),
            updated_at_ms: 1_700_000_000_000,
            finished: false,
        };

        assert_eq!(resolve_saved_resume_position(None, None), None);
        assert_eq!(
            resolve_saved_resume_position(Some(local), None),
            Some(local)
        );
        assert_eq!(
            resolve_saved_resume_position(Some(local), Some(&progress)),
            Some(local)
        );
        assert_eq!(
            resolve_saved_resume_position(None, Some(&progress)),
            Some(LocalBookPosition {
                chapter_index: 5,
                passage_idx: 24,
                page_index: 0,
            })
        );
    }

    #[test]
    fn clamp_chapter_index_handles_empty_and_out_of_bounds() {
        assert_eq!(clamp_chapter_index(0, 0), 0);
        assert_eq!(clamp_chapter_index(7, 0), 0);
        assert_eq!(clamp_chapter_index(0, 1), 0);
        assert_eq!(clamp_chapter_index(4, 1), 0);
        assert_eq!(clamp_chapter_index(2, 5), 2);
        assert_eq!(clamp_chapter_index(5, 5), 4);
        assert_eq!(clamp_chapter_index(99, 5), 4);
    }

    #[test]
    fn should_try_readalong_first_checks_audio_format() {
        let make_book = |formats: &[&str]| BookRecordDto {
            id: 1,
            title: "Sample".to_string(),
            sort: None,
            authors: Vec::new(),
            author_sort: None,
            tags: Vec::new(),
            series: None,
            series_index: 1.0,
            publisher: None,
            comments: None,
            rating: None,
            languages: Vec::new(),
            identifiers: std::collections::BTreeMap::new(),
            custom_columns: std::collections::BTreeMap::new(),
            formats: formats
                .iter()
                .map(|ext| crate::api_types::FormatInfoDto {
                    format: (*ext).to_string(),
                    name: format!("sample.{}", ext.to_ascii_lowercase()),
                    uncompressed_size: 1024,
                    path: String::new(),
                })
                .collect(),
            path: String::new(),
            uuid: None,
            timestamp: None,
            pubdate: None,
            last_modified: String::new(),
            has_cover: false,
        };

        assert!(!should_try_readalong_first(&make_book(&[])));
        assert!(!should_try_readalong_first(&make_book(&["EPUB"])));
        assert!(!should_try_readalong_first(&make_book(&["EPUB", "PDF", "AZW3"])));
        assert!(should_try_readalong_first(&make_book(&["M4B"])));
        assert!(should_try_readalong_first(&make_book(&["EPUB", "mp3"])));
        assert!(should_try_readalong_first(&make_book(&["OPUS"])));
    }
}
